//! Edge TTS synthesis wrapper.
//!
//! Always requests Edge's native 48 kbps mono MP3 (`DEFAULT_OUTPUT_FORMAT_MP3`)
//! and only accumulates `SynthesisEvent::Audio` chunks. MP3 output is returned
//! as-is; WAV output is decoded in memory via [`crate::audio::mp3_to_wav`].
//! Concurrency is bounded by a swappable semaphore matching the configured
//! `edge_concurrency` setting.

use std::sync::{Arc, RwLock};
use std::time::Duration;

use anyhow::Context;
use bytes::Bytes;
use edge_tts_rust::{
    DEFAULT_OUTPUT_FORMAT_MP3, EdgeTtsClient, Error as EdgeError, SpeakOptions, SynthesisEvent,
    Voice,
};
use futures_util::future::BoxFuture;
use futures_util::{FutureExt, StreamExt};
use tokio::sync::Semaphore;

use crate::audio;
use crate::config::{self, AudioFormat};

/// Synthesis failure mapped to the legacy HTTP status/detail contract.
#[derive(Debug, Clone)]
pub enum SynthError {
    /// Malformed voice name (`edge_tts_rust::Error::InvalidVoice`).
    InvalidVoice(String),
    /// Any other Edge/network/audio failure.
    Edge(String),
}

impl SynthError {
    pub fn status(&self) -> u16 {
        match self {
            Self::InvalidVoice(_) => 400,
            Self::Edge(_) => 502,
        }
    }

    /// Legacy `detail` string returned to clients.
    pub fn detail(&self) -> &'static str {
        match self {
            Self::InvalidVoice(_) => "invalid voice id",
            Self::Edge(_) => "Edge TTS synthesis failed",
        }
    }

    /// Detailed diagnostic (for logs / admin only).
    pub fn message(&self) -> &str {
        match self {
            Self::InvalidVoice(message) | Self::Edge(message) => message,
        }
    }
}

fn map_edge_error(error: EdgeError) -> SynthError {
    match error {
        EdgeError::InvalidVoice(value) => SynthError::InvalidVoice(value),
        other => SynthError::Edge(other.to_string()),
    }
}

async fn collect_mp3(
    client: &EdgeTtsClient,
    text: &str,
    options: &SpeakOptions,
) -> Result<Vec<u8>, EdgeError> {
    let mut stream = client.stream(text.to_owned(), options.clone()).await?;
    let mut mp3 = Vec::new();
    while let Some(item) = stream.next().await {
        match item? {
            SynthesisEvent::Audio(chunk) => mp3.extend_from_slice(&chunk),
            SynthesisEvent::Boundary(_) => {}
        }
    }
    if mp3.is_empty() {
        return Err(EdgeError::NoAudioReceived);
    }
    Ok(mp3)
}

pub struct Edge {
    client: EdgeTtsClient,
    semaphore: RwLock<Arc<Semaphore>>,
}

/// Edge sometimes resets a fresh websocket mid-request (`os error 10054`).
/// Retrying the whole synthesis on a new connection turns those transient
/// failures into occasional extra latency instead of HTTP 502s.
const SYNTH_ATTEMPTS: u32 = 3;

/// Abstraction over the speech engine so HTTP handlers can be exercised with
/// a deterministic fake in tests without touching the Edge network service.
pub trait TtsBackend: Send + Sync {
    fn synth<'a>(
        &'a self,
        text: &'a str,
        voice: &'a str,
        speed: f64,
        format: AudioFormat,
    ) -> BoxFuture<'a, Result<Bytes, SynthError>>;
    fn set_concurrency(&self, concurrency: u32);
    fn voices<'a>(&'a self) -> BoxFuture<'a, Result<Vec<Voice>, SynthError>>;
}

impl TtsBackend for Edge {
    fn synth<'a>(
        &'a self,
        text: &'a str,
        voice: &'a str,
        speed: f64,
        format: AudioFormat,
    ) -> BoxFuture<'a, Result<Bytes, SynthError>> {
        async move { self.synthesize(text, voice, speed, format).await }.boxed()
    }

    fn set_concurrency(&self, concurrency: u32) {
        Edge::set_concurrency(self, concurrency);
    }

    fn voices<'a>(&'a self) -> BoxFuture<'a, Result<Vec<Voice>, SynthError>> {
        async move { self.list_voices().await }.boxed()
    }
}

impl Edge {
    pub fn new(concurrency: u32) -> anyhow::Result<Self> {
        let concurrency =
            concurrency.clamp(config::MIN_EDGE_CONCURRENCY, config::MAX_EDGE_CONCURRENCY);
        // edge-tts-rust 0.1.7 的 WebSocket 预热池会复用已被 Edge 服务端重置的
        // 空闲连接，表现为间歇性 `os error 10054` / 502。这里关闭预热和跨请求
        // 复用：每个请求使用全新连接（与 Python edge-tts 行为一致），但仍开启
        // `request_chunk_reuse`，让同一请求的多个文本分片复用同一连接。
        let client = EdgeTtsClient::builder()
            .connect_timeout(Duration::from_secs(10))
            .receive_timeout(Duration::from_secs(60))
            .ws_pool_size(0)
            .ws_idle_ttl(Duration::from_secs(15))
            .ws_warmup(false)
            .request_chunk_reuse(true)
            .default_output_format(DEFAULT_OUTPUT_FORMAT_MP3)
            .build()
            .context("creating Edge TTS client failed")?;
        Ok(Self {
            client,
            semaphore: RwLock::new(Arc::new(Semaphore::new(concurrency as usize))),
        })
    }

    /// Update the in-flight synthesis limit. In-flight requests keep their old
    /// permit; new requests use the new semaphore.
    pub fn set_concurrency(&self, concurrency: u32) {
        let concurrency =
            concurrency.clamp(config::MIN_EDGE_CONCURRENCY, config::MAX_EDGE_CONCURRENCY);
        if let Ok(mut guard) = self.semaphore.write() {
            *guard = Arc::new(Semaphore::new(concurrency as usize));
        }
    }

    fn current_semaphore(&self) -> Arc<Semaphore> {
        self.semaphore
            .read()
            .unwrap_or_else(|poisoned| poisoned.into_inner())
            .clone()
    }

    /// Synthesize `text` with Edge and return MP3 or WAV bytes in memory.
    pub async fn synthesize(
        &self,
        text: &str,
        voice: &str,
        speed: f64,
        format: AudioFormat,
    ) -> Result<Bytes, SynthError> {
        let semaphore = self.current_semaphore();
        let _permit = semaphore
            .acquire_owned()
            .await
            .map_err(|error| SynthError::Edge(format!("synthesis semaphore closed: {error}")))?;

        let rate = edge_rate(speed);
        let options = SpeakOptions {
            voice: voice.to_owned(),
            rate: rate.clone(),
            output_format: DEFAULT_OUTPUT_FORMAT_MP3.to_owned(),
            ..SpeakOptions::default()
        };

        crate::logging::log(
            "INFO",
            &format!(
                "edge synth request voice={voice} rate={rate} proxy={} chars={}",
                if crate::config::edge_proxy_from_env().is_some() {
                    "on"
                } else {
                    "off"
                },
                text.chars().count()
            ),
        );

        let mut last_error: Option<SynthError> = None;
        let mut mp3: Vec<u8> = Vec::new();
        for attempt in 1..=SYNTH_ATTEMPTS {
            if attempt > 1 {
                crate::logging::log(
                    "WARN",
                    &format!(
                        "edge synth retry attempt={attempt}/{SYNTH_ATTEMPTS} voice={voice} chars={}",
                        text.chars().count()
                    ),
                );
                tokio::time::sleep(Duration::from_millis(150 * u64::from(attempt - 1))).await;
            }
            match collect_mp3(&self.client, text, &options).await {
                Ok(bytes) => {
                    mp3 = bytes;
                    last_error = None;
                    break;
                }
                Err(error) => {
                    let mapped = map_edge_error(error);
                    let retryable = matches!(mapped, SynthError::Edge(_));
                    if !retryable || attempt == SYNTH_ATTEMPTS {
                        return Err(mapped);
                    }
                    crate::logging::log(
                        "WARN",
                        &format!(
                            "edge synth attempt={attempt}/{SYNTH_ATTEMPTS} failed: {}",
                            mapped.message()
                        ),
                    );
                    last_error = Some(mapped);
                }
            }
        }
        if let Some(error) = last_error {
            return Err(error);
        }
        if mp3.is_empty() {
            return Err(SynthError::Edge("Edge TTS produced no audio".into()));
        }

        match format {
            AudioFormat::Mp3 => Ok(Bytes::from(mp3)),
            AudioFormat::Wav => {
                let wav = tokio::task::spawn_blocking(move || audio::mp3_to_wav(&mp3))
                    .await
                    .map_err(|error| {
                        SynthError::Edge(format!("audio conversion task failed: {error}"))
                    })?
                    .map_err(|error| {
                        SynthError::Edge(format!("MP3 to WAV conversion failed: {error:#}"))
                    })?;
                Ok(Bytes::from(wav))
            }
        }
    }

    /// Fetch the Edge voice catalog (used by the admin page).
    pub async fn list_voices(&self) -> Result<Vec<Voice>, SynthError> {
        for attempt in 1..=SYNTH_ATTEMPTS {
            if attempt > 1 {
                crate::logging::log(
                    "WARN",
                    &format!("edge voices retry attempt={attempt}/{SYNTH_ATTEMPTS}"),
                );
                tokio::time::sleep(Duration::from_millis(150 * u64::from(attempt - 1))).await;
            }
            match self.client.list_voices().await {
                Ok(voices) => return Ok(voices),
                Err(error) => {
                    let mapped = map_edge_error(error);
                    if attempt == SYNTH_ATTEMPTS {
                        return Err(mapped);
                    }
                    crate::logging::log(
                        "WARN",
                        &format!(
                            "edge voices attempt={attempt}/{SYNTH_ATTEMPTS} failed: {}",
                            mapped.message()
                        ),
                    );
                }
            }
        }
        Err(SynthError::Edge("failed to fetch Edge voices".into()))
    }
}

/// Convert the legacy multiplier speed into an Edge rate string, e.g.
/// `1.25 -> "+25%"`.
pub fn edge_rate(speed: f64) -> String {
    let raw = ((speed - 1.0) * 100.0).round();
    let percent = if raw.is_finite() {
        (raw as i32).clamp(config::EDGE_MIN_RATE_PERCENT, config::EDGE_MAX_RATE_PERCENT)
    } else {
        0
    };
    format!("{percent:+}%")
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn rate_formatting_matches_legacy() {
        assert_eq!(edge_rate(1.0), "+0%");
        assert_eq!(edge_rate(1.25), "+25%");
        assert_eq!(edge_rate(0.5), "-50%");
        assert_eq!(edge_rate(2.0), "+100%");
        assert_eq!(edge_rate(3.0), "+100%");
        assert_eq!(edge_rate(0.1), "-50%");
    }
}
