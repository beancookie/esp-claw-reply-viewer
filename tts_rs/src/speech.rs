//! `/v1/audio/speech` validation, preparation and synthesis orchestration.

use std::sync::Arc;

use axum::http::StatusCode;
use axum::response::{IntoResponse, Response};
use bytes::Bytes;
use futures_util::FutureExt;
use serde::Deserialize;
use serde_json::{Value, json};

use crate::config::{
    self, AudioFormat, ENGINE, LEGACY_KOKORO_DEFAULT_VOICE, LEGACY_VOICE_ALIASES, RuntimeSettings,
};
use crate::edge::SynthError;
use crate::segment_cache::{SegmentSynth, segment_cache_key};
use crate::state::AppState;
use crate::text;

#[derive(Debug, Clone, Deserialize, Default)]
#[serde(default)]
pub struct SpeechRequest {
    #[allow(dead_code)]
    pub model: Option<String>,
    pub input: Option<String>,
    pub voice: Option<String>,
    pub engine: Option<String>,
    pub response_format: Option<String>,
    pub speed: Option<f64>,
    pub label: Option<String>,
    pub max_chars: Option<i64>,
    pub segment: Option<i64>,
}

#[derive(Debug, Clone)]
pub struct PreparedSpeech {
    pub engine: String,
    pub voice: String,
    pub audio_format: AudioFormat,
    pub speed: f64,
    pub raw_input: String,
    pub raw_label: String,
    pub spoken_text: String,
    pub synth_text: String,
    pub segments: Option<Vec<String>>,
    pub segment_index: Option<usize>,
}

#[derive(Debug, Clone)]
pub struct ApiError {
    pub status: u16,
    pub detail: String,
}

impl ApiError {
    pub fn new(status: u16, detail: impl Into<String>) -> Self {
        Self {
            status,
            detail: detail.into(),
        }
    }

    pub fn bad_request(detail: impl Into<String>) -> Self {
        Self::new(400, detail)
    }
}

impl From<SynthError> for ApiError {
    fn from(error: SynthError) -> Self {
        Self::new(error.status(), error.detail())
    }
}

impl IntoResponse for ApiError {
    fn into_response(self) -> Response {
        let status = StatusCode::from_u16(self.status).unwrap_or(StatusCode::INTERNAL_SERVER_ERROR);
        (status, axum::Json(json!({ "detail": self.detail }))).into_response()
    }
}

fn resolve_engine(requested: Option<&str>) -> Result<String, ApiError> {
    let raw = requested.unwrap_or("").trim().to_lowercase();
    let engine = if raw.is_empty() { ENGINE } else { raw.as_str() };
    if engine == ENGINE {
        Ok(ENGINE.to_string())
    } else {
        Err(ApiError::bad_request("engine must be one of: edge"))
    }
}

fn resolve_voice(requested: Option<&str>, default_voice: &str) -> String {
    let raw_voice = requested.unwrap_or("").trim();
    let mut voice_name = if raw_voice.is_empty() {
        default_voice.to_string()
    } else {
        raw_voice.to_string()
    };
    if LEGACY_VOICE_ALIASES.contains(&voice_name.as_str()) {
        voice_name = default_voice.to_string();
    } else if voice_name == LEGACY_KOKORO_DEFAULT_VOICE {
        crate::logging::log(
            "INFO",
            &format!(
                "replacing Kokoro default voice {voice_name} with Edge default {default_voice}"
            ),
        );
        voice_name = default_voice.to_string();
    }
    voice_name
}

/// Validate and prepare a speech request, matching the legacy Python order of
/// checks and error messages.
pub fn prepare(
    request: &SpeechRequest,
    settings: &RuntimeSettings,
) -> Result<PreparedSpeech, ApiError> {
    let raw_input = match request.input.as_deref() {
        Some(value) if !value.is_empty() => value,
        _ => return Err(ApiError::bad_request("input must be a non-empty string")),
    };
    if raw_input.len() > config::MAX_RAW_INPUT_BYTES {
        return Err(ApiError::bad_request(format!(
            "input exceeds {} UTF-8 bytes",
            config::MAX_RAW_INPUT_BYTES
        )));
    }
    let raw_label = request.label.as_deref().unwrap_or("");
    if raw_label.len() > config::MAX_LABEL_BYTES {
        return Err(ApiError::bad_request(format!(
            "label exceeds {} UTF-8 bytes",
            config::MAX_LABEL_BYTES
        )));
    }

    let engine = resolve_engine(request.engine.as_deref())?;
    let voice = resolve_voice(request.voice.as_deref(), &settings.default_voice);

    let raw_format = request.response_format.as_deref().unwrap_or("");
    let format_name = if raw_format.is_empty() {
        "wav".to_string()
    } else {
        raw_format.trim().to_lowercase()
    };
    let audio_format = AudioFormat::parse(&format_name)
        .ok_or_else(|| ApiError::bad_request("response_format must be mp3 or wav"))?;

    let speed = request.speed.unwrap_or(1.0);
    if !speed.is_finite() || !(config::MIN_SPEED..=config::MAX_SPEED).contains(&speed) {
        return Err(ApiError::bad_request(format!(
            "speed must be {:.1}..{:.1}",
            config::MIN_SPEED,
            config::MAX_SPEED
        )));
    }

    let max_chars = match request.max_chars {
        None => i64::from(settings.default_max_chars),
        Some(value) => value,
    };
    if max_chars < i64::from(config::MIN_MAX_CHARS) || max_chars > i64::from(config::MAX_MAX_CHARS)
    {
        return Err(ApiError::bad_request(format!(
            "max_chars must be {}..{}",
            config::MIN_MAX_CHARS,
            config::MAX_MAX_CHARS
        )));
    }
    let max_chars = max_chars as u32;

    let spoken_text = text::build_spoken_text(raw_input, Some(raw_label), max_chars);
    if spoken_text.is_empty() {
        return Err(ApiError::bad_request("input has no speakable text"));
    }

    let mut segments = None;
    let mut segment_index = None;
    let mut synth_text = spoken_text.clone();
    if let Some(index) = request.segment {
        if index < 0 {
            return Err(ApiError::bad_request(
                "segment must be a non-negative integer",
            ));
        }
        let split = text::split_spoken_segments_with(
            &spoken_text,
            settings.first_segment_chars as usize,
            settings.segment_chars as usize,
        );
        if index as usize >= split.len() {
            return Err(ApiError::bad_request(format!(
                "segment must be 0..{}",
                split.len().saturating_sub(1)
            )));
        }
        let index = index as usize;
        synth_text = split[index].clone();
        segments = Some(split);
        segment_index = Some(index);
    }

    Ok(PreparedSpeech {
        engine,
        voice,
        audio_format,
        speed,
        raw_input: raw_input.to_string(),
        raw_label: raw_label.to_string(),
        spoken_text,
        synth_text,
        segments,
        segment_index,
    })
}

/// Synthesize a prepared request: unsegmented calls Edge directly; segmented
/// requests go through the cache/prefetch scheduler.
pub async fn synthesize(state: &AppState, prepared: &PreparedSpeech) -> Result<Bytes, SynthError> {
    if let Some(segments) = &prepared.segments {
        let index = prepared.segment_index.ok_or_else(|| {
            SynthError::Edge("segmented synthesis requires a segment index".into())
        })?;
        let key = segment_cache_key(
            segments,
            &prepared.engine,
            &prepared.voice,
            prepared.speed,
            prepared.audio_format.as_str(),
        );
        let segment_count = segments.len();
        let owned_segments = segments.clone();
        let engine = Arc::clone(&state.engine);
        let voice = prepared.voice.clone();
        let speed = prepared.speed;
        let format = prepared.audio_format;
        let synth: SegmentSynth = Arc::new(move |segment_index: usize| {
            let text = owned_segments[segment_index].clone();
            let engine = Arc::clone(&engine);
            let voice = voice.clone();
            async move { engine.synth(&text, &voice, speed, format).await }.boxed()
        });
        state.cache.get(&key, segment_count, index, synth).await
    } else {
        state
            .engine
            .synth(
                &prepared.synth_text,
                &prepared.voice,
                prepared.speed,
                prepared.audio_format,
            )
            .await
    }
}

/// `/health` payload, preserving the legacy keys and values.
pub fn health_payload(settings: &RuntimeSettings) -> Value {
    json!({
        "status": "ok",
        "engine": ENGINE,
        "model": "edge-tts",
        "default_voice": settings.default_voice,
        "voices": [settings.default_voice],
        "sample_rate": config::EDGE_SAMPLE_RATE,
        "formats": ["mp3", "wav"],
        "default_max_chars": settings.default_max_chars,
        "default_engine": ENGINE,
        "available_engines": [ENGINE],
        "engine_defaults": { ENGINE: settings.default_voice },
    })
}

/// Default max chars used by the admin test form (kept here for reuse).
pub fn default_test_max_chars(settings: &RuntimeSettings) -> u32 {
    settings.default_max_chars
}

#[cfg(test)]
mod tests {
    use super::*;

    fn settings() -> RuntimeSettings {
        let mut settings = RuntimeSettings::defaults_from_env().normalized();
        settings.default_voice = "zh-CN-XiaoxiaoNeural".into();
        settings.default_max_chars = 300;
        settings.first_segment_chars = 30;
        settings.segment_chars = 55;
        settings
    }

    fn request(input: &str) -> SpeechRequest {
        SpeechRequest {
            input: Some(input.to_string()),
            ..SpeechRequest::default()
        }
    }

    #[test]
    fn validates_input_and_limits_in_legacy_order() {
        let settings = settings();
        let err = prepare(&SpeechRequest::default(), &settings).unwrap_err();
        assert_eq!(err.status, 400);
        assert!(err.detail.contains("input"));

        let too_long = "a".repeat(config::MAX_RAW_INPUT_BYTES + 1);
        let err = prepare(&request(&too_long), &settings).unwrap_err();
        assert_eq!(err.detail, "input exceeds 32768 UTF-8 bytes");

        let mut req = request("hello");
        req.label = Some("x".repeat(config::MAX_LABEL_BYTES + 1));
        assert_eq!(
            prepare(&req, &settings).unwrap_err().detail,
            "label exceeds 1024 UTF-8 bytes"
        );

        let mut req = request("hello");
        req.engine = Some("kokoro".into());
        assert_eq!(
            prepare(&req, &settings).unwrap_err().detail,
            "engine must be one of: edge"
        );

        let mut req = request("hello");
        req.response_format = Some("ogg".into());
        assert_eq!(
            prepare(&req, &settings).unwrap_err().detail,
            "response_format must be mp3 or wav"
        );

        let mut req = request("hello");
        req.speed = Some(2.5);
        assert_eq!(
            prepare(&req, &settings).unwrap_err().detail,
            "speed must be 0.5..2.0"
        );

        let mut req = request("hello");
        req.max_chars = Some(10);
        assert_eq!(
            prepare(&req, &settings).unwrap_err().detail,
            "max_chars must be 20..2000"
        );
    }

    #[test]
    fn defaults_and_voice_aliases() {
        let settings = settings();
        let mut req = request("**你好**，世界");
        req.voice = Some("zf_001".into());
        let prepared = prepare(&req, &settings).unwrap();
        assert_eq!(prepared.engine, "edge");
        assert_eq!(prepared.voice, "zh-CN-XiaoxiaoNeural");
        assert_eq!(prepared.audio_format, AudioFormat::Wav);
        assert_eq!(prepared.speed, 1.0);
        assert_eq!(prepared.spoken_text, "你好，世界");
        assert!(prepared.segments.is_none());

        let mut req = request("你好");
        req.voice = Some("zh_CN-huayan-medium".into());
        let prepared = prepare(&req, &settings).unwrap();
        assert_eq!(prepared.voice, "zh-CN-XiaoxiaoNeural");

        let mut req = request("你好");
        req.response_format = Some(" MP3 ".into());
        let prepared = prepare(&req, &settings).unwrap();
        assert_eq!(prepared.audio_format, AudioFormat::Mp3);
    }

    #[test]
    fn segment_validation_and_split() {
        let settings = settings();
        let long_text = "市场早报：今天的重点新闻包括多个板块的变化，投资者需要关注成交量与政策消息。科技板块表现活跃，消费板块走势平稳，能源板块小幅调整。分析师建议保持关注，并根据自身情况谨慎决策。";
        let mut req = request(long_text);
        req.segment = Some(0);
        let first = prepare(&req, &settings).unwrap();
        let segments = first.segments.clone().unwrap();
        assert!(segments.len() > 1);
        assert_eq!(first.synth_text, segments[0]);
        assert_eq!(first.segment_index, Some(0));

        let mut req = request(long_text);
        req.segment = Some(segments.len() as i64);
        assert_eq!(
            prepare(&req, &settings).unwrap_err().detail,
            format!("segment must be 0..{}", segments.len() - 1)
        );

        let mut req = request(long_text);
        req.segment = Some(-1);
        assert_eq!(
            prepare(&req, &settings).unwrap_err().detail,
            "segment must be a non-negative integer"
        );
    }
}
