//! Configuration constants, legacy environment compatibility and path helpers.

use std::collections::HashMap;
use std::path::{Path, PathBuf};

use serde::Serialize;

pub const VERSION: &str = env!("CARGO_PKG_VERSION");

/// Edge TTS default voice used when nothing else is configured.
pub const DEFAULT_VOICE: &str = "zh-CN-XiaoxiaoNeural";
/// Legacy Kokoro default voice that must be forwarded to the Edge default.
pub const LEGACY_KOKORO_DEFAULT_VOICE: &str = "zf_001";
/// Legacy voice aliases that resolve to the configured default voice.
pub const LEGACY_VOICE_ALIASES: &[&str] = &["zh_CN-huayan-medium"];

/// Engine name reported by the service and request/response headers.
pub const ENGINE: &str = "edge";

pub const EDGE_SAMPLE_RATE: u32 = 24000;
pub const EDGE_MIN_RATE_PERCENT: i32 = -50;
pub const EDGE_MAX_RATE_PERCENT: i32 = 100;

pub const MIN_MAX_CHARS: u32 = 20;
pub const MAX_MAX_CHARS: u32 = 2000;
pub const LABEL_MAX_CHARS: usize = 80;
pub const MAX_RAW_INPUT_BYTES: usize = 32 * 1024;
pub const MAX_LABEL_BYTES: usize = 1024;
pub const MIN_SPEED: f64 = 0.5;
pub const MAX_SPEED: f64 = 2.0;
pub const SILENCE_PEAK: f32 = 1e-4;

pub const DEFAULT_MAX_CHARS: u32 = 300;
pub const MIN_SEGMENT_CHARS: u32 = 20;
pub const MAX_SEGMENT_CHARS: u32 = 300;
pub const DEFAULT_SEGMENT_CHARS: u32 = 55;
pub const MIN_FIRST_SEGMENT_CHARS: u32 = 10;
pub const MAX_FIRST_SEGMENT_CHARS: u32 = 300;
pub const DEFAULT_FIRST_SEGMENT_CHARS: u32 = 30;
pub const MIN_EDGE_CONCURRENCY: u32 = 1;
pub const MAX_EDGE_CONCURRENCY: u32 = 8;
pub const DEFAULT_EDGE_CONCURRENCY: u32 = 3;
pub const MIN_CACHE_TTL_S: u64 = 5;
pub const MAX_CACHE_TTL_S: u64 = 3600;
pub const DEFAULT_CACHE_TTL_S: u64 = 120;
pub const MIN_CACHE_MAX_BYTES: u64 = 1024 * 1024;
pub const MAX_CACHE_MAX_BYTES: u64 = 512 * 1024 * 1024;
pub const DEFAULT_CACHE_MAX_BYTES: u64 = 32 * 1024 * 1024;

/// Default LAN listen port.
pub const DEFAULT_PORT: u16 = 5000;
/// Request body limit for the speech endpoint (larger than the 32 KiB input
/// limit so oversized inputs receive the legacy JSON error instead of a bare
/// body-limit response).
pub const MAX_REQUEST_BODY_BYTES: usize = 256 * 1024;

pub const SETTING_DEFAULT_VOICE: &str = "tts.default_voice";
pub const SETTING_DEFAULT_MAX_CHARS: &str = "tts.default_max_chars";
pub const SETTING_FIRST_SEGMENT_CHARS: &str = "tts.first_segment_chars";
pub const SETTING_SEGMENT_CHARS: &str = "tts.segment_chars";
pub const SETTING_EDGE_CONCURRENCY: &str = "tts.edge_concurrency";
pub const SETTING_CACHE_TTL_S: &str = "tts.cache_ttl_s";
pub const SETTING_CACHE_MAX_BYTES: &str = "tts.cache_max_bytes";

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum AudioFormat {
    Mp3,
    Wav,
}

impl AudioFormat {
    pub fn parse(value: &str) -> Option<Self> {
        match value {
            "mp3" => Some(Self::Mp3),
            "wav" => Some(Self::Wav),
            _ => None,
        }
    }

    pub fn as_str(self) -> &'static str {
        match self {
            Self::Mp3 => "mp3",
            Self::Wav => "wav",
        }
    }

    pub fn mime(self) -> &'static str {
        match self {
            Self::Mp3 => "audio/mpeg",
            Self::Wav => "audio/wav",
        }
    }
}

/// Effective runtime settings. Defaults come from the legacy environment
/// variables and can be overridden from the admin page (persisted in SQLite).
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct RuntimeSettings {
    pub default_voice: String,
    pub default_max_chars: u32,
    pub first_segment_chars: u32,
    pub segment_chars: u32,
    pub edge_concurrency: u32,
    pub cache_ttl_s: u64,
    pub cache_max_bytes: u64,
}

impl RuntimeSettings {
    pub fn defaults_from_env() -> Self {
        let segment_chars = env_int(
            "TTS_SEGMENT_CHARS",
            i64::from(DEFAULT_SEGMENT_CHARS),
            i64::from(MIN_SEGMENT_CHARS),
            i64::from(MAX_SEGMENT_CHARS),
        ) as u32;
        let first_segment_chars = env_int(
            "TTS_FIRST_SEGMENT_CHARS",
            i64::from(DEFAULT_FIRST_SEGMENT_CHARS),
            i64::from(MIN_FIRST_SEGMENT_CHARS),
            i64::from(MAX_FIRST_SEGMENT_CHARS),
        ) as u32;
        Self {
            default_voice: env_default_voice(),
            default_max_chars: env_int(
                "KOKORO_MAX_CHARS",
                i64::from(DEFAULT_MAX_CHARS),
                i64::from(MIN_MAX_CHARS),
                i64::from(MAX_MAX_CHARS),
            ) as u32,
            first_segment_chars: first_segment_chars.min(segment_chars),
            segment_chars,
            edge_concurrency: env_int(
                "TTS_EDGE_CONCURRENCY",
                i64::from(DEFAULT_EDGE_CONCURRENCY),
                i64::from(MIN_EDGE_CONCURRENCY),
                i64::from(MAX_EDGE_CONCURRENCY),
            ) as u32,
            cache_ttl_s: env_int(
                "TTS_CACHE_TTL_S",
                DEFAULT_CACHE_TTL_S as i64,
                MIN_CACHE_TTL_S as i64,
                MAX_CACHE_TTL_S as i64,
            ) as u64,
            cache_max_bytes: env_int(
                "TTS_CACHE_MAX_BYTES",
                DEFAULT_CACHE_MAX_BYTES as i64,
                MIN_CACHE_MAX_BYTES as i64,
                MAX_CACHE_MAX_BYTES as i64,
            ) as u64,
        }
    }

    /// Clamp every field into its supported range, keeping first segment no
    /// longer than the normal segment size.
    pub fn normalized(mut self) -> Self {
        self.default_max_chars = self.default_max_chars.clamp(MIN_MAX_CHARS, MAX_MAX_CHARS);
        self.segment_chars = self
            .segment_chars
            .clamp(MIN_SEGMENT_CHARS, MAX_SEGMENT_CHARS);
        self.first_segment_chars = self
            .first_segment_chars
            .clamp(MIN_FIRST_SEGMENT_CHARS, MAX_FIRST_SEGMENT_CHARS)
            .min(self.segment_chars);
        self.edge_concurrency = self
            .edge_concurrency
            .clamp(MIN_EDGE_CONCURRENCY, MAX_EDGE_CONCURRENCY);
        self.cache_ttl_s = self.cache_ttl_s.clamp(MIN_CACHE_TTL_S, MAX_CACHE_TTL_S);
        self.cache_max_bytes = self
            .cache_max_bytes
            .clamp(MIN_CACHE_MAX_BYTES, MAX_CACHE_MAX_BYTES);
        if self.default_voice.trim().is_empty() {
            self.default_voice = DEFAULT_VOICE.to_string();
        } else {
            self.default_voice = self.default_voice.trim().to_string();
        }
        self
    }

    /// Overlay persisted settings (SQLite `settings` table keys). Invalid
    /// values are ignored so a corrupted row cannot break startup.
    pub fn apply_stored(&mut self, values: &HashMap<String, String>) {
        if let Some(value) = values.get(SETTING_DEFAULT_VOICE)
            && let Ok(voice) = validate_voice_name(value)
        {
            self.default_voice = voice;
        }
        if let Some(value) = values
            .get(SETTING_DEFAULT_MAX_CHARS)
            .and_then(|value| value.trim().parse::<u32>().ok())
        {
            self.default_max_chars = value.clamp(MIN_MAX_CHARS, MAX_MAX_CHARS);
        }
        if let Some(value) = values
            .get(SETTING_SEGMENT_CHARS)
            .and_then(|value| value.trim().parse::<u32>().ok())
        {
            self.segment_chars = value.clamp(MIN_SEGMENT_CHARS, MAX_SEGMENT_CHARS);
        }
        if let Some(value) = values
            .get(SETTING_FIRST_SEGMENT_CHARS)
            .and_then(|value| value.trim().parse::<u32>().ok())
        {
            self.first_segment_chars = value
                .clamp(MIN_FIRST_SEGMENT_CHARS, MAX_FIRST_SEGMENT_CHARS)
                .min(self.segment_chars);
        } else {
            self.first_segment_chars = self.first_segment_chars.min(self.segment_chars);
        }
        if let Some(value) = values
            .get(SETTING_EDGE_CONCURRENCY)
            .and_then(|value| value.trim().parse::<u32>().ok())
        {
            self.edge_concurrency = value.clamp(MIN_EDGE_CONCURRENCY, MAX_EDGE_CONCURRENCY);
        }
        if let Some(value) = values
            .get(SETTING_CACHE_TTL_S)
            .and_then(|value| value.trim().parse::<u64>().ok())
        {
            self.cache_ttl_s = value.clamp(MIN_CACHE_TTL_S, MAX_CACHE_TTL_S);
        }
        if let Some(value) = values
            .get(SETTING_CACHE_MAX_BYTES)
            .and_then(|value| value.trim().parse::<u64>().ok())
        {
            self.cache_max_bytes = value.clamp(MIN_CACHE_MAX_BYTES, MAX_CACHE_MAX_BYTES);
        }
        *self = self.clone().normalized();
    }
}

fn env_default_voice() -> String {
    std::env::var("EDGE_DEFAULT_VOICE")
        .ok()
        .map(|value| value.trim().to_string())
        .filter(|value| !value.is_empty())
        .unwrap_or_else(|| DEFAULT_VOICE.to_string())
}

/// Legacy `EDGE_PROXY`: honored by mapping it onto reqwest's proxy environment
/// before the async runtime starts.
pub fn edge_proxy_from_env() -> Option<String> {
    std::env::var("EDGE_PROXY")
        .ok()
        .map(|value| value.trim().to_string())
        .filter(|value| !value.is_empty())
}

fn env_int(name: &str, default: i64, low: i64, high: i64) -> i64 {
    std::env::var(name)
        .ok()
        .and_then(|value| value.trim().parse::<i64>().ok())
        .map(|value| value.clamp(low, high))
        .unwrap_or(default)
}

/// Default data directory: `%LOCALAPPDATA%\esp-claw-tts\` on Windows.
pub fn default_data_dir() -> PathBuf {
    if let Some(local) = std::env::var_os("LOCALAPPDATA")
        && !local.is_empty()
    {
        return PathBuf::from(local).join("esp-claw-tts");
    }
    if let Some(profile) = std::env::var_os("USERPROFILE")
        && !profile.is_empty()
    {
        return PathBuf::from(profile)
            .join("AppData")
            .join("Local")
            .join("esp-claw-tts");
    }
    std::env::current_dir()
        .unwrap_or_else(|_| PathBuf::from("."))
        .join("esp-claw-tts-data")
}

pub fn db_path(data_dir: &Path) -> PathBuf {
    data_dir.join("tts.db")
}

pub fn log_dir(data_dir: &Path) -> PathBuf {
    data_dir.join("logs")
}

/// Validate a voice name for the admin default-voice setting.
pub fn validate_voice_name(value: &str) -> Result<String, String> {
    let trimmed = value.trim();
    if trimmed.is_empty() {
        return Err("默认音色不能为空".to_string());
    }
    if trimmed.chars().count() > 128
        || trimmed
            .chars()
            .any(|ch| ch.is_control() || ch.is_whitespace())
    {
        return Err("默认音色格式无效，例如：zh-CN-XiaoxiaoNeural".to_string());
    }
    if edge_tts_rust::normalize_voice(trimmed).is_err() {
        return Err("默认音色格式无效，例如：zh-CN-XiaoxiaoNeural".to_string());
    }
    Ok(trimmed.to_string())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn formats_round_trip() {
        assert_eq!(AudioFormat::parse("wav"), Some(AudioFormat::Wav));
        assert_eq!(AudioFormat::parse("MP3"), None);
        assert_eq!(AudioFormat::Wav.mime(), "audio/wav");
        assert_eq!(AudioFormat::Mp3.as_str(), "mp3");
    }

    #[test]
    fn voice_validation_accepts_short_and_full_names() {
        assert_eq!(
            validate_voice_name(" zh-CN-XiaoxiaoNeural ").as_deref(),
            Ok("zh-CN-XiaoxiaoNeural")
        );
        assert!(validate_voice_name("not-a-voice").is_err());
        assert!(validate_voice_name("").is_err());
    }
}
