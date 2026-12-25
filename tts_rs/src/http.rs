//! axum HTTP service: public device endpoints, LAN-accessible admin API with
//! CSRF/origin checks and embedded admin static assets.

use crate::admin;

use std::time::Instant;

use axum::Json;
use axum::Router;
use axum::body::Body;
use axum::extract::rejection::JsonRejection;
use axum::extract::{DefaultBodyLimit, Request, State};
use axum::http::{HeaderMap, HeaderName, HeaderValue, Method, StatusCode, Uri, header};
use axum::middleware::{self, Next};
use axum::response::{IntoResponse, Response};
use axum::routing::{get, post};
use rust_embed::RustEmbed;
use serde_json::{Value, json};

use crate::config;
use crate::speech::{self, ApiError, PreparedSpeech, SpeechRequest};
use crate::state::SharedState;
use crate::store::{self, NewRecentRequest};

/// Build-time embedded admin frontend (`web/`).
#[derive(RustEmbed)]
#[folder = "web"]
struct Assets;

pub fn has_asset(path: &str) -> bool {
    Assets::get(path).is_some()
}

/// Public router for device traffic: only `GET /health` and
/// `POST /v1/audio/speech`.
pub fn public_router(state: SharedState) -> Router {
    Router::new()
        .route("/health", get(health))
        .route("/v1/audio/speech", post(speech_handler))
        .layer(DefaultBodyLimit::max(config::MAX_REQUEST_BODY_BYTES))
        .with_state(state)
}

/// Admin API + static admin page (reachable from loopback and LAN).
pub fn admin_router(state: SharedState) -> Router {
    Router::new()
        .route("/", get(index_page))
        .route("/api/status", get(admin::status))
        .route(
            "/api/settings",
            get(admin::get_settings).post(admin::post_settings),
        )
        .route("/api/voices", get(admin::voices))
        .route("/api/test", post(admin::test_speech))
        .route("/api/requests", get(admin::requests))
        .route("/api/requests/{id}/audio", get(admin::request_audio))
        .route("/api/cache/reset", post(admin::cache_reset))
        .route(
            "/api/autostart",
            get(admin::autostart_get).post(admin::autostart_post),
        )
        .route("/api/open-data", post(admin::open_data))
        .route("/api/restart", post(admin::restart))
        .route("/api/shutdown", post(admin::shutdown))
        .fallback(static_handler)
        .layer(DefaultBodyLimit::max(config::MAX_REQUEST_BODY_BYTES))
        .layer(middleware::from_fn_with_state(state.clone(), admin_guard))
        .with_state(state)
}

pub fn router(state: SharedState) -> Router {
    public_router(state.clone()).merge(admin_router(state))
}

async fn health(State(state): State<SharedState>) -> Json<Value> {
    Json(speech::health_payload(&state.settings()))
}

/// Convert a JSON extraction rejection into the legacy `{"detail": ...}` shape.
pub(crate) fn json_rejection(rejection: JsonRejection) -> ApiError {
    ApiError::bad_request(format!("invalid request body: {}", rejection.body_text()))
}

async fn speech_handler(
    State(state): State<SharedState>,
    payload: Result<Json<SpeechRequest>, JsonRejection>,
) -> Response {
    let request = match payload {
        Ok(Json(request)) => request,
        Err(rejection) => return json_rejection(rejection).into_response(),
    };
    let settings = state.settings();
    let prepared = match speech::prepare(&request, &settings) {
        Ok(prepared) => prepared,
        Err(error) => return error.into_response(),
    };
    let raw_chars = request
        .input
        .as_deref()
        .map(|value| value.chars().count())
        .unwrap_or(0);
    synthesize_and_respond(&state, &prepared, raw_chars).await
}

/// Shared synthesis + response + recent-request recording path used by both
/// the public speech endpoint and the admin preview button.
pub(crate) async fn synthesize_and_respond(
    state: &SharedState,
    prepared: &PreparedSpeech,
    raw_chars: usize,
) -> Response {
    let started = Instant::now();
    let segment_count = prepared.segments.as_ref().map(|segments| segments.len());
    let total_chars = prepared
        .segments
        .as_ref()
        .map(|_| prepared.spoken_text.chars().count());
    let spoken_chars = prepared.synth_text.chars().count();
    let format_name = prepared.audio_format.as_str();

    let record = |bytes: usize, status: u16, error: String, audio: Vec<u8>| NewRecentRequest {
        created_at: store::now_ms(),
        voice: prepared.voice.clone(),
        format: format_name.to_string(),
        engine: prepared.engine.clone(),
        speed: prepared.speed,
        input_chars: raw_chars,
        spoken_chars,
        bytes,
        status,
        elapsed_ms: started.elapsed().as_millis() as u64,
        segment_index: prepared.segment_index,
        segment_count,
        total_chars,
        error,
        input_text: prepared.raw_input.clone(),
        input_label: prepared.raw_label.clone(),
        spoken_text: prepared.spoken_text.clone(),
        audio,
    };

    match speech::synthesize(state, prepared).await {
        Ok(bytes) if !bytes.is_empty() => {
            let len = bytes.len();
            state
                .store
                .record_request(&record(len, 200, String::new(), bytes.to_vec()));
            log_synthesis(prepared, raw_chars, len);
            audio_response(prepared, bytes)
        }
        Ok(_) => {
            let detail = "synthesis produced no audio";
            crate::logging::log("WARN", detail);
            state
                .store
                .record_request(&record(0, 500, detail.to_string(), Vec::new()));
            ApiError::new(500, detail).into_response()
        }
        Err(error) => {
            let status = error.status();
            let detail = error.detail();
            crate::logging::log(
                "WARN",
                &format!(
                    "synthesis failed engine={} voice={} format={} status={} error={}",
                    prepared.engine,
                    prepared.voice,
                    format_name,
                    status,
                    error.message()
                ),
            );
            state
                .store
                .record_request(&record(0, status, error.message().to_string(), Vec::new()));
            ApiError::new(status, detail).into_response()
        }
    }
}

fn log_synthesis(prepared: &PreparedSpeech, raw_chars: usize, bytes: usize) {
    let chars = prepared.synth_text.chars().count();
    let total = prepared.spoken_text.chars().count();
    if let (Some(segments), Some(index)) = (&prepared.segments, prepared.segment_index) {
        crate::logging::log(
            "INFO",
            &format!(
                "synth done segment={}/{} chars={} total_chars={} raw_chars={} speed={:.2} bytes={} engine={} voice={} format={}",
                index + 1,
                segments.len(),
                chars,
                total,
                raw_chars,
                prepared.speed,
                bytes,
                prepared.engine,
                prepared.voice,
                prepared.audio_format.as_str()
            ),
        );
    } else {
        crate::logging::log(
            "INFO",
            &format!(
                "synth done chars={} raw_chars={} speed={:.2} bytes={} engine={} voice={} format={}",
                chars,
                raw_chars,
                prepared.speed,
                bytes,
                prepared.engine,
                prepared.voice,
                prepared.audio_format.as_str()
            ),
        );
    }
}

fn set_header(headers: &mut HeaderMap, name: &'static str, value: impl AsRef<str>) {
    if let Ok(value) = HeaderValue::from_str(value.as_ref()) {
        headers.insert(HeaderName::from_static(name), value);
    }
}

fn audio_response(prepared: &PreparedSpeech, bytes: bytes::Bytes) -> Response {
    let mut response = Response::new(Body::from(bytes));
    *response.status_mut() = StatusCode::OK;
    let headers = response.headers_mut();
    headers.insert(
        header::CONTENT_TYPE,
        HeaderValue::from_static(prepared.audio_format.mime()),
    );
    set_header(headers, "cache-control", "no-store");
    set_header(headers, "x-tts-engine", &prepared.engine);
    set_header(headers, "x-tts-voice", &prepared.voice);
    set_header(headers, "x-audio-format", prepared.audio_format.as_str());
    set_header(
        headers,
        "x-spoken-chars",
        prepared.synth_text.chars().count().to_string(),
    );
    if let (Some(segments), Some(index)) = (&prepared.segments, prepared.segment_index) {
        set_header(headers, "x-tts-segment-index", index.to_string());
        set_header(headers, "x-tts-segment-count", segments.len().to_string());
        set_header(
            headers,
            "x-tts-total-chars",
            prepared.spoken_text.chars().count().to_string(),
        );
    }
    response
}

fn forbidden(detail: &str) -> Response {
    (StatusCode::FORBIDDEN, Json(json!({ "detail": detail }))).into_response()
}

/// Guard all admin/static routes: mutating requests require
/// `X-Requested-With: esp-claw-tts` plus (when present) a same-origin `Origin`
/// matching the request host or a loopback origin.
async fn admin_guard(State(state): State<SharedState>, request: Request, next: Next) -> Response {
    let method = request.method();
    if !matches!(*method, Method::GET | Method::HEAD | Method::OPTIONS) {
        let custom_header_ok = request
            .headers()
            .get("x-requested-with")
            .and_then(|value| value.to_str().ok())
            .map(|value| value.trim().eq_ignore_ascii_case("esp-claw-tts"))
            .unwrap_or(false);
        if !custom_header_ok {
            return forbidden("missing X-Requested-With header");
        }
        if let Some(origin) = request.headers().get(header::ORIGIN) {
            let origin = origin.to_str().unwrap_or("");
            let host = request
                .headers()
                .get(header::HOST)
                .and_then(|value| value.to_str().ok());
            if !allowed_origin(origin, host, state.port) {
                return forbidden("invalid origin");
            }
        }
    }

    next.run(request).await
}

fn allowed_origin(origin: &str, host: Option<&str>, port: u16) -> bool {
    let origin = origin.trim();
    let allowed = [
        format!("http://127.0.0.1:{port}"),
        format!("http://localhost:{port}"),
        format!("http://[::1]:{port}"),
    ];
    if allowed.iter().any(|candidate| candidate == origin) {
        return true;
    }
    let Some(host) = host.map(str::trim).filter(|host| !host.is_empty()) else {
        return false;
    };
    let Some((scheme, authority)) = origin.split_once("://") else {
        return false;
    };
    matches!(scheme.to_ascii_lowercase().as_str(), "http" | "https")
        && authority.eq_ignore_ascii_case(host)
}

async fn index_page() -> Response {
    served("index.html").unwrap_or_else(not_found)
}

async fn static_handler(uri: Uri) -> Response {
    let path = uri.path().trim_start_matches('/');
    let path = if path.is_empty() { "index.html" } else { path };
    if path == "api" || path.starts_with("api/") {
        return (
            StatusCode::NOT_FOUND,
            Json(json!({ "detail": "not found" })),
        )
            .into_response();
    }
    if let Some(response) = served(path) {
        return response;
    }
    if path == "index.html" || !path.rsplit('/').next().unwrap_or(path).contains('.') {
        return served("index.html").unwrap_or_else(not_found);
    }
    not_found()
}

fn served(path: &str) -> Option<Response> {
    let file = Assets::get(path)?;
    let mime = mime_guess::from_path(path).first_or_octet_stream();
    let mut response = Response::new(Body::from(file.data.into_owned()));
    response.headers_mut().insert(
        header::CONTENT_TYPE,
        HeaderValue::from_str(mime.as_ref())
            .unwrap_or_else(|_| HeaderValue::from_static("application/octet-stream")),
    );
    response
        .headers_mut()
        .insert(header::CACHE_CONTROL, HeaderValue::from_static("no-cache"));
    Some(response)
}

fn not_found() -> Response {
    (StatusCode::NOT_FOUND, "Not Found").into_response()
}
