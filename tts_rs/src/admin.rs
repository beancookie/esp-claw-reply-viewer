//! Loopback-only admin API handlers used by the embedded admin page.
//!
//! Authentication/CSRF checks (custom header and same-origin/loopback Origin) are
//! enforced by the middleware in `http.rs`; these handlers only implement the
//! operations and validate their inputs.

use std::time::{Duration, Instant};

use axum::Json;
use axum::body::Body;
use axum::extract::rejection::JsonRejection;
use axum::extract::{Path, State};
use axum::http::{HeaderName, HeaderValue, header};
use axum::response::Response;
use serde::Deserialize;
use serde_json::{Value, json};

use crate::config::{self, RuntimeSettings};
use crate::speech::{self, ApiError, SpeechRequest};
use crate::state::SharedState;

const VOICE_CACHE_TTL: Duration = Duration::from_secs(600);
const RECENT_LIMIT: usize = 100;

/// `GET /api/status`
pub async fn status(State(state): State<SharedState>) -> Json<Value> {
    let settings = state.settings();
    let cache = state.cache.stats();
    let autostart = crate::autostart::status(&state.data_dir, state.port);
    Json(json!({
        "status": "ok",
        "version": config::VERSION,
        "engine": config::ENGINE,
        "voices_cached": state.voices.lock().await.as_ref().map(|(_, voices)| voices.len()),
        "uptime_s": state.uptime_s(),
        "started_ms": state.started_ms,
        "port": state.port,
        "listen": format!("0.0.0.0:{}", state.port),
        "data_dir": state.data_dir.display().to_string(),
        "db_path": state.store.path().display().to_string(),
        "db_degraded": state.store.degraded(),
        "log_path": crate::logging::log_path().map(|path| path.display().to_string()),
        "console_mode": crate::logging::console_mode(),
        "settings": settings,
        "cache": cache,
        "autostart": autostart,
    }))
}

/// `GET /api/settings`
pub async fn get_settings(State(state): State<SharedState>) -> Json<RuntimeSettings> {
    Json(state.settings())
}

#[derive(Debug, Default, Deserialize)]
#[serde(default)]
pub struct SettingsPayload {
    default_voice: Option<String>,
    default_max_chars: Option<i64>,
    first_segment_chars: Option<i64>,
    segment_chars: Option<i64>,
    edge_concurrency: Option<i64>,
    cache_ttl_s: Option<i64>,
    cache_max_bytes: Option<i64>,
}

fn validate_range(field: &str, value: i64, min: i64, max: i64) -> Result<(), ApiError> {
    if value < min || value > max {
        Err(ApiError::bad_request(format!(
            "{field} 必须在 {min}..{max} 之间"
        )))
    } else {
        Ok(())
    }
}

/// `POST /api/settings`: partial or full update; validates, persists and applies live.
pub async fn post_settings(
    State(state): State<SharedState>,
    payload: Result<Json<SettingsPayload>, JsonRejection>,
) -> Result<Json<RuntimeSettings>, ApiError> {
    let Json(payload) = payload.map_err(crate::http::json_rejection)?;
    let mut settings = state.settings();

    if let Some(voice) = payload.default_voice {
        settings.default_voice =
            config::validate_voice_name(&voice).map_err(ApiError::bad_request)?;
    }
    if let Some(value) = payload.default_max_chars {
        validate_range(
            "default_max_chars",
            value,
            i64::from(config::MIN_MAX_CHARS),
            i64::from(config::MAX_MAX_CHARS),
        )?;
        settings.default_max_chars = value as u32;
    }
    if let Some(value) = payload.segment_chars {
        validate_range(
            "segment_chars",
            value,
            i64::from(config::MIN_SEGMENT_CHARS),
            i64::from(config::MAX_SEGMENT_CHARS),
        )?;
        settings.segment_chars = value as u32;
    }
    if let Some(value) = payload.first_segment_chars {
        validate_range(
            "first_segment_chars",
            value,
            i64::from(config::MIN_FIRST_SEGMENT_CHARS),
            i64::from(config::MAX_FIRST_SEGMENT_CHARS),
        )?;
        settings.first_segment_chars = value as u32;
    }
    if (payload.first_segment_chars.is_some() || payload.segment_chars.is_some())
        && settings.first_segment_chars > settings.segment_chars
    {
        return Err(ApiError::bad_request(format!(
            "first_segment_chars 不能大于 segment_chars（当前 {} > {}）",
            settings.first_segment_chars, settings.segment_chars
        )));
    }
    if let Some(value) = payload.edge_concurrency {
        validate_range(
            "edge_concurrency",
            value,
            i64::from(config::MIN_EDGE_CONCURRENCY),
            i64::from(config::MAX_EDGE_CONCURRENCY),
        )?;
        settings.edge_concurrency = value as u32;
    }
    if let Some(value) = payload.cache_ttl_s {
        validate_range(
            "cache_ttl_s",
            value,
            config::MIN_CACHE_TTL_S as i64,
            config::MAX_CACHE_TTL_S as i64,
        )?;
        settings.cache_ttl_s = value as u64;
    }
    if let Some(value) = payload.cache_max_bytes {
        validate_range(
            "cache_max_bytes",
            value,
            config::MIN_CACHE_MAX_BYTES as i64,
            config::MAX_CACHE_MAX_BYTES as i64,
        )?;
        settings.cache_max_bytes = value as u64;
    }

    state.update_settings(settings);
    crate::logging::log(
        "INFO",
        &format!(
            "设置已更新：{}",
            serde_json::to_string(&state.settings()).unwrap_or_default()
        ),
    );
    Ok(Json(state.settings()))
}

/// `GET /api/voices`
pub async fn voices(State(state): State<SharedState>) -> Result<Json<Value>, ApiError> {
    let mut guard = state.voices.lock().await;
    let fresh = guard
        .as_ref()
        .map(|(fetched, _)| fetched.elapsed() < VOICE_CACHE_TTL)
        .unwrap_or(false);
    if !fresh {
        let mut list = state.engine.voices().await.map_err(|error| {
            crate::logging::log("WARN", &format!("获取音色列表失败：{}", error.message()));
            ApiError::new(502, "获取音色列表失败，请检查网络或稍后重试")
        })?;
        list.sort_by(|a, b| {
            a.locale
                .cmp(&b.locale)
                .then_with(|| a.short_name.cmp(&b.short_name))
        });
        *guard = Some((Instant::now(), list));
    }
    let list = guard
        .as_ref()
        .map(|(_, voices)| voices.clone())
        .unwrap_or_default();
    let default_voice = state.settings().default_voice;
    Ok(Json(json!({
        "voices": list,
        "default_voice": default_voice,
    })))
}

#[derive(Debug, Default, Deserialize)]
#[serde(default)]
pub struct TestPayload {
    text: Option<String>,
    input: Option<String>,
    voice: Option<String>,
    engine: Option<String>,
    speed: Option<f64>,
    format: Option<String>,
    response_format: Option<String>,
    label: Option<String>,
    max_chars: Option<i64>,
}

/// `POST /api/test`: synthesize a preview through the same validation and
/// synthesis pipeline as `/v1/audio/speech`, returning audio bytes directly.
pub async fn test_speech(
    State(state): State<SharedState>,
    payload: Result<Json<TestPayload>, JsonRejection>,
) -> Result<Response, ApiError> {
    let Json(payload) = payload.map_err(crate::http::json_rejection)?;
    let raw_input = payload
        .input
        .or(payload.text)
        .filter(|value| !value.is_empty())
        .ok_or_else(|| ApiError::bad_request("测试文本不能为空"))?;
    let request = SpeechRequest {
        model: None,
        input: Some(raw_input.clone()),
        voice: payload.voice,
        engine: payload.engine,
        response_format: payload.format.or(payload.response_format),
        speed: payload.speed,
        label: payload.label,
        max_chars: payload.max_chars,
        segment: None,
    };
    let settings = state.settings();
    let prepared = speech::prepare(&request, &settings)?;
    let raw_chars = raw_input.chars().count();
    Ok(crate::http::synthesize_and_respond(&state, &prepared, raw_chars).await)
}

/// `GET /api/requests`
pub async fn requests(State(state): State<SharedState>) -> Json<Value> {
    let requests = state.store.recent_requests(RECENT_LIMIT);
    Json(json!({ "requests": requests }))
}

/// `GET /api/requests/{id}/audio`: return the synthesized audio file stored
/// with a recent request.
pub async fn request_audio(
    State(state): State<SharedState>,
    Path(id): Path<i64>,
) -> Result<Response, ApiError> {
    let audio = state
        .store
        .request_audio(id)
        .ok_or_else(|| ApiError::new(404, "audio not found"))?;
    let format = config::AudioFormat::parse(&audio.format);
    let (mime, extension) = match format {
        Some(format) => (format.mime(), format.as_str()),
        None => ("application/octet-stream", "bin"),
    };
    let mut response = Response::new(Body::from(audio.data));
    let headers = response.headers_mut();
    headers.insert(header::CONTENT_TYPE, HeaderValue::from_static(mime));
    headers.insert(header::CACHE_CONTROL, HeaderValue::from_static("no-store"));
    headers.insert(
        HeaderName::from_static("x-content-type-options"),
        HeaderValue::from_static("nosniff"),
    );
    if let Ok(disposition) =
        HeaderValue::from_str(&format!("inline; filename=\"tts-{id}.{extension}\""))
    {
        headers.insert(header::CONTENT_DISPOSITION, disposition);
    }
    Ok(response)
}

/// `POST /api/cache/reset`
pub async fn cache_reset(State(state): State<SharedState>) -> Json<Value> {
    state.cache.reset();
    crate::logging::log("INFO", "分段缓存已手动清空");
    Json(json!({ "ok": true, "cache": state.cache.stats() }))
}

/// `GET /api/autostart`
pub async fn autostart_get(
    State(state): State<SharedState>,
) -> Json<crate::autostart::AutostartStatus> {
    Json(crate::autostart::status(&state.data_dir, state.port))
}

#[derive(Debug, Deserialize)]
pub struct AutostartPayload {
    enabled: bool,
}

/// `POST /api/autostart`
pub async fn autostart_post(
    State(state): State<SharedState>,
    payload: Result<Json<AutostartPayload>, JsonRejection>,
) -> Result<Json<crate::autostart::AutostartStatus>, ApiError> {
    let Json(payload) = payload.map_err(crate::http::json_rejection)?;
    let status = crate::autostart::set_enabled(payload.enabled, &state.data_dir, state.port)
        .map_err(|error| ApiError::new(500, error))?;
    crate::logging::log(
        "INFO",
        &format!("开机自启已{}", if status.enabled { "开启" } else { "关闭" }),
    );
    Ok(Json(status))
}

/// `POST /api/open-data`
pub async fn open_data(State(state): State<SharedState>) -> Result<Json<Value>, ApiError> {
    if crate::browser::open_folder(&state.data_dir) {
        Ok(Json(
            json!({ "ok": true, "path": state.data_dir.display().to_string() }),
        ))
    } else {
        Err(ApiError::new(500, "打开数据目录失败"))
    }
}

/// `POST /api/restart`: start a replacement process that waits for this
/// instance to release the single-instance mutex, then shut down.
pub async fn restart(State(state): State<SharedState>) -> Result<Json<Value>, ApiError> {
    let exe = std::env::current_exe()
        .map_err(|error| ApiError::new(500, format!("无法确定当前可执行文件路径：{error}")))?;
    let mut command = std::process::Command::new(&exe);
    command
        .arg("--restart")
        .arg("--no-open")
        .arg("--port")
        .arg(state.port.to_string())
        .arg("--data-dir")
        .arg(&state.data_dir);
    let child = command.spawn().map_err(|error| {
        crate::logging::log("WARN", &format!("重启：启动新进程失败：{error}"));
        ApiError::new(500, format!("启动新进程失败：{error}"))
    })?;
    crate::logging::log(
        "INFO",
        &format!("管理页请求重启：新进程 pid {}", child.id()),
    );
    let quit = state.quit.clone();
    tokio::spawn(async move {
        tokio::time::sleep(Duration::from_millis(250)).await;
        quit.notify_one();
    });
    Ok(Json(json!({ "ok": true, "pid": child.id() })))
}

/// `POST /api/shutdown`
pub async fn shutdown(State(state): State<SharedState>) -> Json<Value> {
    crate::logging::log("INFO", "管理页请求退出服务");
    let quit = state.quit.clone();
    tokio::spawn(async move {
        tokio::time::sleep(Duration::from_millis(150)).await;
        quit.notify_one();
    });
    Json(json!({ "ok": true }))
}
