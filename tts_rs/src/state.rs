//! Shared application state for the HTTP server, tray and admin page.

use std::path::PathBuf;
use std::sync::{Arc, RwLock};
use std::time::Instant;

use anyhow::Context;
use edge_tts_rust::Voice;
use tokio::sync::Notify;

use crate::config::RuntimeSettings;
use crate::edge::{Edge, TtsBackend};
use crate::segment_cache::SegmentCache;
use crate::store::{self, Store};

pub struct AppState {
    settings: RwLock<RuntimeSettings>,
    pub store: Store,
    pub engine: Arc<dyn TtsBackend>,
    pub cache: Arc<SegmentCache>,
    pub quit: Arc<Notify>,
    pub data_dir: PathBuf,
    pub port: u16,
    pub started: Instant,
    pub started_ms: u64,
    pub voices: tokio::sync::Mutex<Option<(Instant, Vec<Voice>)>>,
}

pub type SharedState = Arc<AppState>;

impl AppState {
    pub fn new(data_dir: PathBuf, port: u16, store: Store) -> anyhow::Result<SharedState> {
        let defaults = RuntimeSettings::defaults_from_env().normalized();
        let settings = store.load_runtime_settings(defaults).normalized();
        let edge = Arc::new(
            Edge::new(settings.edge_concurrency).context("initializing Edge TTS client failed")?,
        );
        Ok(Self::with_engine(data_dir, port, store, settings, edge))
    }

    /// Build state around an injected engine. `settings` is normalized before
    /// use and persisted overrides are intentionally not loaded again.
    pub fn with_engine(
        data_dir: PathBuf,
        port: u16,
        store: Store,
        settings: RuntimeSettings,
        engine: Arc<dyn TtsBackend>,
    ) -> SharedState {
        let settings = settings.normalized();
        let cache = SegmentCache::new(settings.cache_ttl_s, settings.cache_max_bytes);
        Arc::new(Self {
            settings: RwLock::new(settings),
            store,
            engine,
            cache,
            quit: Arc::new(Notify::new()),
            data_dir,
            port,
            started: Instant::now(),
            started_ms: store::now_ms(),
            voices: tokio::sync::Mutex::new(None),
        })
    }

    pub fn settings(&self) -> RuntimeSettings {
        self.settings
            .read()
            .unwrap_or_else(|poisoned| poisoned.into_inner())
            .clone()
    }

    /// Persist and apply new runtime settings live.
    pub fn update_settings(&self, settings: RuntimeSettings) {
        let settings = settings.normalized();
        self.store.save_runtime_settings(&settings);
        self.engine.set_concurrency(settings.edge_concurrency);
        self.cache
            .set_limits(settings.cache_ttl_s, settings.cache_max_bytes);
        *self
            .settings
            .write()
            .unwrap_or_else(|poisoned| poisoned.into_inner()) = settings;
    }

    pub fn uptime_s(&self) -> u64 {
        self.started.elapsed().as_secs()
    }
}
