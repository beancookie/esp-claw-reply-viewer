//! HTTP/API integration tests using an injected fake TTS backend.
//!
//! These port the legacy `tts/test_server.py` behaviors (segmentation, cache,
//! prefetch, retry, TTL, validation) and exercise the axum routes, headers,
//! admin guard, settings persistence and admin preview endpoint
//! without touching the Edge network.

use std::collections::BTreeMap;
use std::net::SocketAddr;
use std::path::PathBuf;
use std::sync::atomic::{AtomicUsize, Ordering};
use std::sync::{Arc, Mutex, RwLock};
use std::time::Duration;

use axum::Router;
use axum::body::{Body, Bytes};
use axum::extract::ConnectInfo;
use axum::http::{HeaderMap, Method, Request, StatusCode};
use axum::response::Response;
use edge_tts_rust::{Voice, VoiceTag};
use futures_util::FutureExt;
use futures_util::future::BoxFuture;
use serde_json::{Value, json};
use tokio::sync::Semaphore;
use tower::ServiceExt;

use esp_claw_tts::config::{self, AudioFormat, RuntimeSettings};
use esp_claw_tts::edge::{SynthError, TtsBackend};
use esp_claw_tts::http;
use esp_claw_tts::state::{AppState, SharedState};
use esp_claw_tts::store::Store;
use esp_claw_tts::text;

const CHINESE_TEXT: &str = "你好，这是一段分段语音播报测试。我们会先合成第一段并尽快开始播放，同时预取后续内容。这样就不需要等待整段文本全部合成完毕，同时仍然完整播报回复的全部内容。";
const DEFAULT_VOICE: &str = "zh-CN-XiaoxiaoNeural";
const ADMIN_HEADER: (&str, &str) = ("x-requested-with", "esp-claw-tts");
const ORIGIN: (&str, &str) = ("origin", "http://127.0.0.1:5000");

#[derive(Debug, Clone)]
struct Call {
    text: String,
    voice: String,
    speed: f64,
    format: AudioFormat,
}

#[derive(Default)]
struct FakeInner {
    calls: Vec<Call>,
    active: usize,
    max_active: usize,
    fail_once: Option<String>,
    empty_text: Option<String>,
    invalid_voice_once: bool,
}

struct FakeEngine {
    inner: Mutex<FakeInner>,
    delay: Duration,
    semaphore: RwLock<Arc<Semaphore>>,
    voices_calls: AtomicUsize,
}

impl FakeEngine {
    fn new(concurrency: u32) -> Arc<Self> {
        Arc::new(Self {
            inner: Mutex::new(FakeInner::default()),
            delay: Duration::ZERO,
            semaphore: RwLock::new(Arc::new(Semaphore::new(concurrency.max(1) as usize))),
            voices_calls: AtomicUsize::new(0),
        })
    }

    fn with_delay(self: &Arc<Self>, delay: Duration) -> Arc<Self> {
        Arc::new(Self {
            inner: Mutex::new(FakeInner::default()),
            delay,
            semaphore: RwLock::new(Arc::new(Semaphore::new(
                self.semaphore.read().unwrap().available_permits().max(1),
            ))),
            voices_calls: AtomicUsize::new(0),
        })
    }

    fn calls(&self) -> Vec<Call> {
        self.inner.lock().unwrap().calls.clone()
    }

    fn max_active(&self) -> usize {
        self.inner.lock().unwrap().max_active
    }

    fn fail_once(&self, text: &str) {
        self.inner.lock().unwrap().fail_once = Some(text.to_string());
    }

    fn empty_for(&self, text: &str) {
        self.inner.lock().unwrap().empty_text = Some(text.to_string());
    }

    fn fail_invalid_voice_once(&self) {
        self.inner.lock().unwrap().invalid_voice_once = true;
    }
}

impl TtsBackend for FakeEngine {
    fn synth<'a>(
        &'a self,
        text: &'a str,
        voice: &'a str,
        speed: f64,
        format: AudioFormat,
    ) -> BoxFuture<'a, Result<Bytes, SynthError>> {
        async move {
            let semaphore = self.semaphore.read().unwrap().clone();
            let _permit = semaphore.acquire_owned().await.unwrap();
            {
                let mut inner = self.inner.lock().unwrap();
                inner.calls.push(Call {
                    text: text.to_string(),
                    voice: voice.to_string(),
                    speed,
                    format,
                });
                inner.active += 1;
                inner.max_active = inner.max_active.max(inner.active);
                if inner.invalid_voice_once {
                    inner.invalid_voice_once = false;
                    inner.active -= 1;
                    return Err(SynthError::InvalidVoice(voice.to_string()));
                }
                if inner.fail_once.as_deref() == Some(text) {
                    inner.fail_once = None;
                    inner.active -= 1;
                    return Err(SynthError::Edge("temporary failure".into()));
                }
                if inner.empty_text.as_deref() == Some(text) {
                    inner.active -= 1;
                    return Ok(Bytes::new());
                }
            }
            if !self.delay.is_zero() {
                tokio::time::sleep(self.delay).await;
            }
            self.inner.lock().unwrap().active -= 1;
            Ok(Bytes::from(format!("audio:{text}")))
        }
        .boxed()
    }

    fn set_concurrency(&self, concurrency: u32) {
        *self.semaphore.write().unwrap() = Arc::new(Semaphore::new(concurrency as usize));
    }

    fn voices<'a>(&'a self) -> BoxFuture<'a, Result<Vec<Voice>, SynthError>> {
        async move {
            self.voices_calls.fetch_add(1, Ordering::SeqCst);
            Ok(vec![
                Voice {
                    name: "Microsoft Server Speech Text to Speech Voice (zh-CN, YunxiNeural)"
                        .into(),
                    short_name: "zh-CN-YunxiNeural".into(),
                    gender: "Male".into(),
                    locale: "zh-CN".into(),
                    suggested_codec: Some("audio-24khz-48kbitrate-mono-mp3".into()),
                    friendly_name: Some("Yunxi".into()),
                    status: Some("GA".into()),
                    voice_tag: VoiceTag::default(),
                    extra: BTreeMap::new(),
                },
                Voice {
                    name: "Microsoft Server Speech Text to Speech Voice (en-US, AriaNeural)".into(),
                    short_name: "en-US-AriaNeural".into(),
                    gender: "Female".into(),
                    locale: "en-US".into(),
                    suggested_codec: None,
                    friendly_name: Some("Aria".into()),
                    status: None,
                    voice_tag: VoiceTag::default(),
                    extra: BTreeMap::new(),
                },
                Voice {
                    name: "Microsoft Server Speech Text to Speech Voice (zh-CN, XiaoxiaoNeural)"
                        .into(),
                    short_name: "zh-CN-XiaoxiaoNeural".into(),
                    gender: "Female".into(),
                    locale: "zh-CN".into(),
                    suggested_codec: None,
                    friendly_name: Some("Xiaoxiao".into()),
                    status: None,
                    voice_tag: VoiceTag::default(),
                    extra: BTreeMap::new(),
                },
            ])
        }
        .boxed()
    }
}

fn test_settings(concurrency: u32) -> RuntimeSettings {
    RuntimeSettings {
        default_voice: DEFAULT_VOICE.into(),
        default_max_chars: 300,
        first_segment_chars: 30,
        segment_chars: 55,
        edge_concurrency: concurrency,
        cache_ttl_s: 120,
        cache_max_bytes: config::DEFAULT_CACHE_MAX_BYTES,
    }
}

fn state_with(fake: Arc<FakeEngine>, settings: RuntimeSettings) -> SharedState {
    let store = Store::open(std::path::Path::new(":memory:"));
    AppState::with_engine(
        PathBuf::from(r"C:\esp-claw-tts-test-data"),
        5000,
        store,
        settings,
        fake,
    )
}

fn state(fake: Arc<FakeEngine>) -> SharedState {
    state_with(fake, test_settings(3))
}

fn app(state: &SharedState) -> Router {
    http::router(state.clone())
}

struct Reply {
    status: StatusCode,
    headers: HeaderMap,
    body: Bytes,
}

impl Reply {
    fn json(&self) -> Value {
        serde_json::from_slice(&self.body).expect("response is JSON")
    }

    fn text(&self) -> String {
        String::from_utf8_lossy(&self.body).into_owned()
    }
}

async fn call(
    router: &Router,
    method: Method,
    uri: &str,
    body: Option<Value>,
    loopback: bool,
    headers: &[(&str, &str)],
) -> Reply {
    let mut builder = Request::builder().method(method).uri(uri);
    let mut has_host = false;
    for (name, value) in headers {
        if name.eq_ignore_ascii_case("host") {
            has_host = true;
        }
        builder = builder.header(*name, *value);
    }
    if !has_host {
        builder = builder.header("host", "127.0.0.1:5000");
    }
    let body = if let Some(value) = body {
        builder = builder.header("content-type", "application/json");
        Body::from(serde_json::to_vec(&value).unwrap())
    } else {
        Body::empty()
    };
    let mut request = builder.body(body).unwrap();
    let ip = if loopback {
        [127, 0, 0, 1]
    } else {
        [192, 168, 1, 50]
    };
    request
        .extensions_mut()
        .insert(ConnectInfo(SocketAddr::from((ip, 40000))));
    let response: Response = router.clone().oneshot(request).await.unwrap();
    let status = response.status();
    let headers = response.headers().clone();
    let body = axum::body::to_bytes(response.into_body(), usize::MAX)
        .await
        .unwrap();
    Reply {
        status,
        headers,
        body,
    }
}

fn speech_body(segment: Option<i64>, response_format: &str, voice: &str) -> Value {
    let mut body = json!({
        "input": CHINESE_TEXT,
        "label": "测试",
        "max_chars": 300,
        "engine": "edge",
        "voice": voice,
        "response_format": response_format,
    });
    if let Some(segment) = segment {
        body["segment"] = json!(segment);
    }
    body
}

fn header<'a>(reply: &'a Reply, name: &str) -> &'a str {
    reply
        .headers
        .get(name)
        .unwrap_or_else(|| panic!("missing header {name}"))
        .to_str()
        .unwrap()
}

fn spoken() -> String {
    text::build_spoken_text(CHINESE_TEXT, Some("测试"), 300)
}

#[tokio::test]
async fn health_and_unsegmented_speech_keep_legacy_contract() {
    let fake = FakeEngine::new(3);
    let state = state(fake.clone());
    let router = app(&state);

    let health = call(&router, Method::GET, "/health", None, false, &[]).await;
    assert_eq!(health.status, StatusCode::OK);
    let payload = health.json();
    assert_eq!(payload["status"], "ok");
    assert_eq!(payload["engine"], "edge");
    assert_eq!(payload["model"], "edge-tts");
    assert_eq!(payload["default_voice"], DEFAULT_VOICE);
    assert_eq!(payload["voices"], json!([DEFAULT_VOICE]));
    assert_eq!(payload["formats"], json!(["mp3", "wav"]));
    assert_eq!(payload["default_max_chars"], 300);
    assert_eq!(payload["available_engines"], json!(["edge"]));

    let response = call(
        &router,
        Method::POST,
        "/v1/audio/speech",
        Some(speech_body(None, "wav", "zf_001")),
        false,
        &[],
    )
    .await;
    assert_eq!(response.status, StatusCode::OK);
    let expected = spoken();
    assert_eq!(response.body, Bytes::from(format!("audio:{expected}")));
    assert_eq!(header(&response, "content-type"), "audio/wav");
    assert_eq!(header(&response, "cache-control"), "no-store");
    assert_eq!(header(&response, "x-tts-engine"), "edge");
    assert_eq!(header(&response, "x-tts-voice"), DEFAULT_VOICE);
    assert_eq!(header(&response, "x-audio-format"), "wav");
    assert_eq!(
        header(&response, "x-spoken-chars"),
        expected.chars().count().to_string()
    );
    assert!(response.headers.get("x-tts-segment-index").is_none());
    assert!(response.headers.get("x-tts-segment-count").is_none());
    assert!(response.headers.get("x-tts-total-chars").is_none());

    let calls = fake.calls();
    assert_eq!(calls.len(), 1);
    assert_eq!(calls[0].text, expected);
    assert_eq!(calls[0].voice, DEFAULT_VOICE);
    assert_eq!(calls[0].speed, 1.0);
    assert_eq!(calls[0].format, AudioFormat::Wav);

    // Explicit MP3 output and the other legacy voice alias.
    let mp3 = call(
        &router,
        Method::POST,
        "/v1/audio/speech",
        Some(json!({
            "input": "你好世界",
            "response_format": "mp3",
            "voice": "zh_CN-huayan-medium",
            "speed": 1.25,
        })),
        true,
        &[],
    )
    .await;
    assert_eq!(mp3.status, StatusCode::OK);
    assert_eq!(header(&mp3, "content-type"), "audio/mpeg");
    assert_eq!(header(&mp3, "x-audio-format"), "mp3");
    assert_eq!(header(&mp3, "x-tts-voice"), DEFAULT_VOICE);
    let calls = fake.calls();
    let last = calls.last().unwrap();
    assert_eq!(last.format, AudioFormat::Mp3);
    assert_eq!(last.speed, 1.25);
    assert_eq!(last.voice, DEFAULT_VOICE);
}

#[tokio::test]
async fn segment_requests_cover_full_text_and_reuse_cache() {
    let fake = FakeEngine::new(3);
    let state = state(fake.clone());
    let router = app(&state);
    let spoken = spoken();
    let expected_segments = text::split_spoken_segments_with(&spoken, 30, 55);
    assert!(expected_segments.len() > 1);

    let first = call(
        &router,
        Method::POST,
        "/v1/audio/speech",
        Some(speech_body(Some(0), "wav", "zf_001")),
        true,
        &[],
    )
    .await;
    assert_eq!(first.status, StatusCode::OK);
    let count: usize = header(&first, "x-tts-segment-count").parse().unwrap();
    assert_eq!(count, expected_segments.len());
    assert_eq!(header(&first, "x-tts-segment-index"), "0");
    assert_eq!(
        header(&first, "x-tts-total-chars"),
        spoken.chars().count().to_string()
    );

    let mut responses = vec![first];
    for index in 1..count {
        let response = call(
            &router,
            Method::POST,
            "/v1/audio/speech",
            Some(speech_body(Some(index as i64), "wav", "zf_001")),
            true,
            &[],
        )
        .await;
        assert_eq!(response.status, StatusCode::OK);
        assert_eq!(header(&response, "x-tts-segment-index"), index.to_string());
        assert_eq!(header(&response, "x-tts-segment-count"), count.to_string());
        assert_eq!(
            header(&response, "x-tts-total-chars"),
            spoken.chars().count().to_string()
        );
        responses.push(response);
    }

    let calls = fake.calls();
    let mut synthesized: Vec<String> = calls.iter().map(|call| call.text.clone()).collect();
    synthesized.sort();
    let mut expected_sorted = expected_segments.clone();
    expected_sorted.sort();
    assert_eq!(synthesized, expected_sorted);
    assert!(expected_segments[0].chars().count() <= 30);
    for segment in &expected_segments[1..] {
        assert!(segment.chars().count() <= 55);
    }
    for (index, response) in responses.iter().enumerate() {
        assert_eq!(
            header(response, "x-spoken-chars"),
            expected_segments[index].chars().count().to_string()
        );
        assert_eq!(
            response.body,
            Bytes::from(format!("audio:{}", expected_segments[index]))
        );
    }

    // A second pass over every segment is served from cache.
    let calls_before = fake.calls().len();
    for (index, expected) in expected_segments.iter().enumerate() {
        let response = call(
            &router,
            Method::POST,
            "/v1/audio/speech",
            Some(speech_body(Some(index as i64), "wav", "zf_001")),
            true,
            &[],
        )
        .await;
        assert_eq!(response.status, StatusCode::OK);
        assert_eq!(response.body, Bytes::from(format!("audio:{expected}")));
    }
    assert_eq!(fake.calls().len(), calls_before);
}

#[tokio::test]
async fn segment_synthesis_is_concurrent_and_bounded() {
    let fake = FakeEngine::new(3).with_delay(Duration::from_millis(50));
    let state = state(fake.clone());
    let router = app(&state);
    let response = call(
        &router,
        Method::POST,
        "/v1/audio/speech",
        Some(speech_body(Some(0), "wav", "zf_001")),
        true,
        &[],
    )
    .await;
    assert_eq!(response.status, StatusCode::OK);
    let count: usize = header(&response, "x-tts-segment-count").parse().unwrap();
    for index in 1..count {
        let response = call(
            &router,
            Method::POST,
            "/v1/audio/speech",
            Some(speech_body(Some(index as i64), "wav", "zf_001")),
            true,
            &[],
        )
        .await;
        assert_eq!(response.status, StatusCode::OK);
    }
    assert!(fake.max_active() <= 3, "max active {}", fake.max_active());
    if count > 1 {
        assert!(fake.max_active() >= 2, "max active {}", fake.max_active());
    }
}

#[tokio::test]
async fn failed_segment_is_not_cached_and_can_retry() {
    let fake = FakeEngine::new(3);
    let state = state(fake.clone());
    let router = app(&state);
    let spoken = spoken();
    let segments = text::split_spoken_segments_with(&spoken, 30, 55);
    let first_segment = segments[0].clone();
    fake.fail_once(&first_segment);

    let failed = call(
        &router,
        Method::POST,
        "/v1/audio/speech",
        Some(speech_body(Some(0), "wav", "zf_001")),
        true,
        &[],
    )
    .await;
    assert_eq!(failed.status, StatusCode::BAD_GATEWAY);
    assert_eq!(
        failed.json(),
        json!({ "detail": "Edge TTS synthesis failed" })
    );

    let retried = call(
        &router,
        Method::POST,
        "/v1/audio/speech",
        Some(speech_body(Some(0), "wav", "zf_001")),
        true,
        &[],
    )
    .await;
    assert_eq!(retried.status, StatusCode::OK);
    assert_eq!(retried.body, Bytes::from(format!("audio:{first_segment}")));
    for (index, segment) in segments.iter().enumerate().skip(1) {
        let response = call(
            &router,
            Method::POST,
            "/v1/audio/speech",
            Some(speech_body(Some(index as i64), "wav", "zf_001")),
            true,
            &[],
        )
        .await;
        assert_eq!(response.status, StatusCode::OK);
        assert_eq!(response.body, Bytes::from(format!("audio:{segment}")));
    }
    let first_calls = fake
        .calls()
        .into_iter()
        .filter(|call| call.text == first_segment)
        .count();
    assert_eq!(first_calls, 2);
}

#[tokio::test]
async fn segment_cache_expires_by_ttl() {
    let fake = FakeEngine::new(3);
    let state = state(fake.clone());
    let router = app(&state);
    let spoken = spoken();
    let count = text::split_spoken_segments_with(&spoken, 30, 55).len();

    for index in 0..count {
        let response = call(
            &router,
            Method::POST,
            "/v1/audio/speech",
            Some(speech_body(Some(index as i64), "wav", "zf_001")),
            true,
            &[],
        )
        .await;
        assert_eq!(response.status, StatusCode::OK);
    }
    let calls_before = fake.calls().len();
    tokio::time::sleep(Duration::from_millis(10)).await;
    state.cache.set_limits(0, config::DEFAULT_CACHE_MAX_BYTES);
    for index in 0..count {
        let response = call(
            &router,
            Method::POST,
            "/v1/audio/speech",
            Some(speech_body(Some(index as i64), "wav", "zf_001")),
            true,
            &[],
        )
        .await;
        assert_eq!(response.status, StatusCode::OK);
    }
    assert!(fake.calls().len() > calls_before);
}

#[tokio::test]
async fn validation_errors_happen_before_synthesis() {
    let fake = FakeEngine::new(3);
    let state = state(fake.clone());
    let router = app(&state);

    let cases = [
        (json!({}), 400),
        (json!({"input": ""}), 400),
        (json!({"input": "hello", "engine": "unknown"}), 400),
        (json!({"input": "hello", "response_format": "ogg"}), 400),
        (json!({"input": "hello", "speed": 0.4}), 400),
        (json!({"input": "hello", "speed": 2.5}), 400),
        (json!({"input": "hello", "max_chars": 19}), 400),
        (json!({"input": "hello", "max_chars": 2001}), 400),
        (json!({"input": "   ", "label": "测试"}), 400),
        (json!({"input": "hello", "segment": -1}), 400),
        (json!({"input": CHINESE_TEXT, "segment": 99}), 400),
    ];
    for (body, status) in cases {
        let response = call(
            &router,
            Method::POST,
            "/v1/audio/speech",
            Some(body.clone()),
            true,
            &[],
        )
        .await;
        assert_eq!(response.status, status, "body: {body}");
        assert!(response.json().get("detail").is_some(), "body: {body}");
    }
    assert!(fake.calls().is_empty());

    // Malformed JSON is mapped to the legacy JSON 400 detail shape.
    let request = Request::builder()
        .method(Method::POST)
        .uri("/v1/audio/speech")
        .header("content-type", "application/json")
        .body(Body::from("{not json"))
        .unwrap();
    let response = router.clone().oneshot(request).await.unwrap();
    assert_eq!(response.status(), StatusCode::BAD_REQUEST);
    let bytes = axum::body::to_bytes(response.into_body(), usize::MAX)
        .await
        .unwrap();
    let payload: Value = serde_json::from_slice(&bytes).unwrap();
    assert!(
        payload["detail"]
            .as_str()
            .unwrap()
            .starts_with("invalid request body:")
    );
}

#[tokio::test]
async fn invalid_voice_and_empty_audio_map_to_legacy_errors() {
    let fake = FakeEngine::new(3);
    let state = state(fake.clone());
    let router = app(&state);

    fake.fail_invalid_voice_once();
    let invalid = call(
        &router,
        Method::POST,
        "/v1/audio/speech",
        Some(json!({"input": "你好", "voice": "bad-voice"})),
        true,
        &[],
    )
    .await;
    assert_eq!(invalid.status, StatusCode::BAD_REQUEST);
    assert_eq!(invalid.json(), json!({ "detail": "invalid voice id" }));

    // Unsegmented empty audio -> 500 synthesis produced no audio.
    fake.empty_for("你好");
    let empty = call(
        &router,
        Method::POST,
        "/v1/audio/speech",
        Some(json!({"input": "你好"})),
        true,
        &[],
    )
    .await;
    assert_eq!(empty.status, StatusCode::INTERNAL_SERVER_ERROR);
    assert_eq!(
        empty.json(),
        json!({ "detail": "synthesis produced no audio" })
    );

    // Segmented empty audio is an engine failure in the cache path -> 502 and
    // remains uncached so a retry can succeed.
    let spoken = spoken();
    let segments = text::split_spoken_segments_with(&spoken, 30, 55);
    fake.empty_for(&segments[0]);
    let failed = call(
        &router,
        Method::POST,
        "/v1/audio/speech",
        Some(speech_body(Some(0), "wav", "zf_001")),
        true,
        &[],
    )
    .await;
    assert_eq!(failed.status, StatusCode::BAD_GATEWAY);

    // Clear the empty condition only for segment 0 by replacing the fake field.
    fake.inner.lock().unwrap().empty_text = None;
    let retry = call(
        &router,
        Method::POST,
        "/v1/audio/speech",
        Some(speech_body(Some(0), "wav", "zf_001")),
        true,
        &[],
    )
    .await;
    assert_eq!(retry.status, StatusCode::OK);
    assert_eq!(retry.body, Bytes::from(format!("audio:{}", segments[0])));

    let requests = call(&router, Method::GET, "/api/requests", None, true, &[]).await;
    let payload = requests.json();
    let items = payload["requests"].as_array().unwrap();
    let failed_item = items
        .iter()
        .find(|item| item["status"] == 502)
        .expect("failed segment request is recorded");
    assert_eq!(failed_item["has_audio"], false);
    assert_eq!(failed_item["input_text"], CHINESE_TEXT);
    let failed_id = failed_item["id"].as_i64().unwrap();
    let failed_audio = call(
        &router,
        Method::GET,
        &format!("/api/requests/{failed_id}/audio"),
        None,
        true,
        &[],
    )
    .await;
    assert_eq!(failed_audio.status, StatusCode::NOT_FOUND);
    assert_eq!(failed_audio.json(), json!({ "detail": "audio not found" }));
}

#[tokio::test]
async fn admin_api_is_lan_accessible_and_csrf_protected() {
    let fake = FakeEngine::new(3);
    let state = state(fake.clone());
    let router = app(&state);

    // LAN clients can reach admin/static routes for read-only GETs.
    let lan_status = call(&router, Method::GET, "/api/status", None, false, &[]).await;
    assert_eq!(lan_status.status, StatusCode::OK);

    let lan_static = call(&router, Method::GET, "/", None, false, &[]).await;
    assert_eq!(lan_static.status, StatusCode::OK);

    // Mutating LAN requests still require the custom header and same-origin
    // Origin matching the request Host (or a loopback Origin).
    let lan_denied = call(
        &router,
        Method::POST,
        "/api/cache/reset",
        Some(json!({})),
        false,
        &[("host", "192.168.1.14:5000")],
    )
    .await;
    assert_eq!(lan_denied.status, StatusCode::FORBIDDEN);

    let lan_allowed = call(
        &router,
        Method::POST,
        "/api/cache/reset",
        Some(json!({})),
        false,
        &[
            ADMIN_HEADER,
            ("host", "192.168.1.14:5000"),
            ("origin", "http://192.168.1.14:5000"),
        ],
    )
    .await;
    assert_eq!(lan_allowed.status, StatusCode::OK);

    let lan_bad_origin = call(
        &router,
        Method::POST,
        "/api/settings",
        Some(json!({"default_max_chars": 500})),
        false,
        &[
            ADMIN_HEADER,
            ("host", "192.168.1.14:5000"),
            ("origin", "http://evil.example:5000"),
        ],
    )
    .await;
    assert_eq!(lan_bad_origin.status, StatusCode::FORBIDDEN);

    let lan_hostname_origin = call(
        &router,
        Method::POST,
        "/api/cache/reset",
        Some(json!({})),
        false,
        &[
            ADMIN_HEADER,
            ("host", "tts.local:5000"),
            ("origin", "http://tts.local:5000"),
        ],
    )
    .await;
    assert_eq!(lan_hostname_origin.status, StatusCode::OK);

    // Mutation without the custom header is rejected.
    let no_header = call(
        &router,
        Method::POST,
        "/api/settings",
        Some(json!({"default_max_chars": 500})),
        true,
        &[],
    )
    .await;
    assert_eq!(no_header.status, StatusCode::FORBIDDEN);

    let wrong_header = call(
        &router,
        Method::POST,
        "/api/settings",
        Some(json!({"default_max_chars": 500})),
        true,
        &[("x-requested-with", "something-else")],
    )
    .await;
    assert_eq!(wrong_header.status, StatusCode::FORBIDDEN);

    let bad_origin = call(
        &router,
        Method::POST,
        "/api/settings",
        Some(json!({"default_max_chars": 500})),
        true,
        &[ADMIN_HEADER, ("origin", "http://evil.example:5000")],
    )
    .await;
    assert_eq!(bad_origin.status, StatusCode::FORBIDDEN);

    // Loopback GET works without CSRF headers.
    let status = call(&router, Method::GET, "/api/status", None, true, &[]).await;
    assert_eq!(status.status, StatusCode::OK);
    let payload = status.json();
    assert_eq!(payload["status"], "ok");
    assert_eq!(payload["engine"], "edge");
    assert_eq!(payload["port"], 5000);
    assert_eq!(payload["settings"]["default_voice"], DEFAULT_VOICE);
    assert!(payload["autostart"]["supported"].is_boolean());

    // Static assets and unknown API 404.
    let index = call(&router, Method::GET, "/", None, true, &[]).await;
    assert_eq!(index.status, StatusCode::OK);
    assert!(header(&index, "content-type").starts_with("text/html"));
    assert!(index.text().contains("ESP-Claw TTS 管理台"));
    let css = call(&router, Method::GET, "/styles.css", None, true, &[]).await;
    assert_eq!(css.status, StatusCode::OK);
    assert!(header(&css, "content-type").starts_with("text/css"));
    assert!(!css.body.is_empty());
    let js = call(&router, Method::GET, "/app.js", None, true, &[]).await;
    assert_eq!(js.status, StatusCode::OK);
    assert!(header(&js, "content-type").contains("javascript"));
    let icon = call(&router, Method::GET, "/favicon.ico", None, true, &[]).await;
    assert_eq!(icon.status, StatusCode::OK);
    let unknown = call(&router, Method::GET, "/api/does-not-exist", None, true, &[]).await;
    assert_eq!(unknown.status, StatusCode::NOT_FOUND);
    assert_eq!(unknown.json(), json!({ "detail": "not found" }));

    // Loopback mutation with header + allowed Origin succeeds, validates and
    // persists settings.
    let updated = call(
        &router,
        Method::POST,
        "/api/settings",
        Some(json!({
            "default_voice": "en-US-AriaNeural",
            "default_max_chars": 420,
            "first_segment_chars": 25,
            "segment_chars": 60,
            "edge_concurrency": 2,
            "cache_ttl_s": 30,
            "cache_max_bytes": 2 * 1024 * 1024,
        })),
        true,
        &[ADMIN_HEADER, ORIGIN],
    )
    .await;
    assert_eq!(updated.status, StatusCode::OK);
    let payload = updated.json();
    assert_eq!(payload["default_voice"], "en-US-AriaNeural");
    assert_eq!(payload["default_max_chars"], 420);
    assert_eq!(payload["first_segment_chars"], 25);
    assert_eq!(payload["segment_chars"], 60);
    assert_eq!(payload["edge_concurrency"], 2);
    assert_eq!(payload["cache_ttl_s"], 30);
    assert_eq!(payload["cache_max_bytes"], 2 * 1024 * 1024);

    // The in-memory SQLite store persisted the overrides.
    let stored = state.store.load_runtime_settings(test_settings(3));
    assert_eq!(stored.default_voice, "en-US-AriaNeural");
    assert_eq!(stored.default_max_chars, 420);
    assert_eq!(stored.segment_chars, 60);
    assert_eq!(stored.cache_max_bytes, 2 * 1024 * 1024);
    assert_eq!(state.cache.max_bytes(), 2 * 1024 * 1024);
    assert_eq!(state.cache.ttl_s(), 30);

    // first_segment_chars > segment_chars is rejected and does not mutate state.
    let invalid = call(
        &router,
        Method::POST,
        "/api/settings",
        Some(json!({"first_segment_chars": 100})),
        true,
        &[ADMIN_HEADER, ORIGIN],
    )
    .await;
    assert_eq!(invalid.status, StatusCode::BAD_REQUEST);
    assert!(
        invalid.json()["detail"]
            .as_str()
            .unwrap()
            .contains("first_segment_chars")
    );
    assert_eq!(state.settings().first_segment_chars, 25);

    let invalid_voice = call(
        &router,
        Method::POST,
        "/api/settings",
        Some(json!({"default_voice": "not-a-voice"})),
        true,
        &[ADMIN_HEADER, ORIGIN],
    )
    .await;
    assert_eq!(invalid_voice.status, StatusCode::BAD_REQUEST);
    assert_eq!(state.settings().default_voice, "en-US-AriaNeural");

    // New default voice applies to new speech requests.
    let speech = call(
        &router,
        Method::POST,
        "/v1/audio/speech",
        Some(json!({"input": "hello there", "voice": "zf_001"})),
        false,
        &[],
    )
    .await;
    assert_eq!(speech.status, StatusCode::OK);
    assert_eq!(header(&speech, "x-tts-voice"), "en-US-AriaNeural");
}

#[tokio::test]
async fn admin_preview_voices_requests_and_cache_reset() {
    let fake = FakeEngine::new(3);
    let state = state(fake.clone());
    let router = app(&state);

    // Voices are fetched once (cached) and sorted by locale, then short name.
    let voices = call(&router, Method::GET, "/api/voices", None, true, &[]).await;
    assert_eq!(voices.status, StatusCode::OK);
    let payload = voices.json();
    assert_eq!(payload["default_voice"], DEFAULT_VOICE);
    let list = payload["voices"].as_array().unwrap();
    assert_eq!(list.len(), 3);
    assert_eq!(list[0]["ShortName"], "en-US-AriaNeural");
    assert_eq!(list[1]["ShortName"], "zh-CN-XiaoxiaoNeural");
    assert_eq!(list[2]["ShortName"], "zh-CN-YunxiNeural");
    assert_eq!(fake.voices_calls.load(Ordering::SeqCst), 1);
    let again = call(&router, Method::GET, "/api/voices", None, true, &[]).await;
    assert_eq!(again.status, StatusCode::OK);
    assert_eq!(fake.voices_calls.load(Ordering::SeqCst), 1);

    // Preview goes through the same pipeline and records a recent request.
    let preview = call(
        &router,
        Method::POST,
        "/api/test",
        Some(json!({
            "text": "试听一段文字",
            "voice": "zh-CN-YunxiNeural",
            "format": "mp3",
            "speed": 1.1,
            "label": "试听",
        })),
        true,
        &[ADMIN_HEADER, ORIGIN],
    )
    .await;
    assert_eq!(preview.status, StatusCode::OK);
    assert_eq!(header(&preview, "content-type"), "audio/mpeg");
    assert_eq!(header(&preview, "x-tts-voice"), "zh-CN-YunxiNeural");
    assert_eq!(header(&preview, "x-audio-format"), "mp3");
    assert_eq!(header(&preview, "x-spoken-chars"), "9");
    assert_eq!(preview.body, Bytes::from("audio:试听。试听一段文字"));

    let requests = call(&router, Method::GET, "/api/requests", None, true, &[]).await;
    assert_eq!(requests.status, StatusCode::OK);
    let payload = requests.json();
    let items = payload["requests"].as_array().unwrap();
    assert_eq!(items.len(), 1);
    assert_eq!(items[0]["voice"], "zh-CN-YunxiNeural");
    assert_eq!(items[0]["format"], "mp3");
    assert_eq!(items[0]["status"], 200);
    assert_eq!(items[0]["input_chars"], 6);
    assert_eq!(items[0]["spoken_chars"], 9);
    assert_eq!(items[0]["bytes"], "audio:试听。试听一段文字".len());
    assert_eq!(items[0]["error"], "");
    assert_eq!(items[0]["input_text"], "试听一段文字");
    assert_eq!(items[0]["input_label"], "试听");
    assert_eq!(items[0]["spoken_text"], "试听。试听一段文字");
    assert_eq!(items[0]["has_audio"], true);
    assert!(items[0].get("synth_text").is_none());
    let audio_id = items[0]["id"].as_i64().unwrap();
    let audio = call(
        &router,
        Method::GET,
        &format!("/api/requests/{audio_id}/audio"),
        None,
        true,
        &[],
    )
    .await;
    assert_eq!(audio.status, StatusCode::OK);
    assert_eq!(header(&audio, "content-type"), "audio/mpeg");
    assert_eq!(header(&audio, "cache-control"), "no-store");
    assert_eq!(
        header(&audio, "content-disposition"),
        format!("inline; filename=\"tts-{audio_id}.mp3\"")
    );
    assert_eq!(audio.body, Bytes::from("audio:试听。试听一段文字"));
    let missing_audio = call(
        &router,
        Method::GET,
        "/api/requests/99999/audio",
        None,
        true,
        &[],
    )
    .await;
    assert_eq!(missing_audio.status, StatusCode::NOT_FOUND);
    assert_eq!(missing_audio.json(), json!({ "detail": "audio not found" }));

    // Missing body for preview is a JSON 400.
    let bad = call(
        &router,
        Method::POST,
        "/api/test",
        Some(json!({})),
        true,
        &[ADMIN_HEADER, ORIGIN],
    )
    .await;
    assert_eq!(bad.status, StatusCode::BAD_REQUEST);

    // Cache reset clears segment data and returns updated stats.
    let spoken = spoken();
    let segments = text::split_spoken_segments_with(&spoken, 30, 55);
    let segment = call(
        &router,
        Method::POST,
        "/v1/audio/speech",
        Some(speech_body(Some(0), "wav", "zf_001")),
        true,
        &[],
    )
    .await;
    assert_eq!(segment.status, StatusCode::OK);
    let requests = call(&router, Method::GET, "/api/requests", None, true, &[]).await;
    let payload = requests.json();
    let item = &payload["requests"][0];
    assert_eq!(item["input_text"], CHINESE_TEXT);
    assert_eq!(item["input_label"], "测试");
    assert_eq!(item["spoken_text"].as_str(), Some(spoken.as_str()));
    assert_eq!(item["has_audio"], true);
    let audio_id = item["id"].as_i64().unwrap();
    let audio = call(
        &router,
        Method::GET,
        &format!("/api/requests/{audio_id}/audio"),
        None,
        true,
        &[],
    )
    .await;
    assert_eq!(audio.status, StatusCode::OK);
    assert_eq!(header(&audio, "content-type"), "audio/wav");
    assert_eq!(
        header(&audio, "content-disposition"),
        format!("inline; filename=\"tts-{audio_id}.wav\"")
    );
    assert_eq!(audio.body, Bytes::from(format!("audio:{}", segments[0])));
    // Wait for all prefetched segments to finish before resetting.
    for index in 1..segments.len() {
        let response = call(
            &router,
            Method::POST,
            "/v1/audio/speech",
            Some(speech_body(Some(index as i64), "wav", "zf_001")),
            true,
            &[],
        )
        .await;
        assert_eq!(response.status, StatusCode::OK);
    }
    let status = call(&router, Method::GET, "/api/status", None, true, &[]).await;
    assert!(status.json()["cache"]["bytes"].as_u64().unwrap() > 0);
    let reset = call(
        &router,
        Method::POST,
        "/api/cache/reset",
        Some(json!({})),
        true,
        &[ADMIN_HEADER, ORIGIN],
    )
    .await;
    assert_eq!(reset.status, StatusCode::OK);
    assert_eq!(reset.json()["ok"], true);
    assert_eq!(reset.json()["cache"]["bytes"], 0);
    assert_eq!(reset.json()["cache"]["entries"], 0);
}
