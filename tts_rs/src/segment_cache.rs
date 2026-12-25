//! In-memory segment cache and bounded prefetch scheduler.
//!
//! Faithful async port of the legacy `SegmentCache`: entries are keyed by the
//! sha256 of the full segmented spoken text plus synthesis parameters; the
//! requested segment is synthesized first and all remaining segments are
//! prefetched concurrently (deduplicated per `(key, index)`). Only successful
//! non-empty audio is cached; failures remain uncached so a later request
//! retries. Expired/over-budget entries are evicted in LRU order.

use std::collections::HashMap;
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::{Arc, Mutex, MutexGuard};
use std::time::Instant;

use bytes::Bytes;
use futures_util::future::{BoxFuture, FutureExt, Shared};
use serde::Serialize;
use sha2::{Digest, Sha256};

use crate::config;
use crate::edge::SynthError;

pub type SegmentResult = Result<Bytes, SynthError>;
pub type SharedSynth = Shared<BoxFuture<'static, SegmentResult>>;
pub type SegmentSynth = Arc<dyn Fn(usize) -> BoxFuture<'static, SegmentResult> + Send + Sync>;

/// Stable cache key matching the legacy Python implementation:
/// sha256 of `engine\0voice\0speed:.6f\0format\0count\0` followed by every
/// segment UTF-8 plus `\0`.
pub fn segment_cache_key(
    segments: &[String],
    engine: &str,
    voice: &str,
    speed: f64,
    audio_format: &str,
) -> String {
    let mut digest = Sha256::new();
    digest.update(
        format!(
            "{engine}\0{voice}\0{speed:.6}\0{audio_format}\0{}\0",
            segments.len()
        )
        .as_bytes(),
    );
    for segment in segments {
        digest.update(segment.as_bytes());
        digest.update([0u8]);
    }
    let output = digest.finalize();
    let mut hex = String::with_capacity(output.len() * 2);
    for byte in output {
        use std::fmt::Write as _;
        let _ = write!(hex, "{byte:02x}");
    }
    hex
}

#[derive(Debug, Clone, Serialize)]
pub struct CacheStats {
    pub entries: usize,
    pub segments: usize,
    pub bytes: usize,
    pub inflight: usize,
    pub ttl_s: u64,
    pub max_bytes: u64,
}

struct Entry {
    segments: HashMap<usize, Bytes>,
    last_used: Instant,
    bytes: usize,
    tick: u64,
}

struct Inner {
    entries: HashMap<String, Entry>,
    total_bytes: usize,
    inflight: HashMap<(String, usize), SharedSynth>,
    tick: u64,
    generation: u64,
}

pub struct SegmentCache {
    inner: Mutex<Inner>,
    ttl_s: AtomicU64,
    max_bytes: AtomicU64,
}

impl SegmentCache {
    pub fn new(ttl_s: u64, max_bytes: u64) -> Arc<Self> {
        Arc::new(Self {
            inner: Mutex::new(Inner {
                entries: HashMap::new(),
                total_bytes: 0,
                inflight: HashMap::new(),
                tick: 0,
                generation: 0,
            }),
            ttl_s: AtomicU64::new(ttl_s),
            max_bytes: AtomicU64::new(max_bytes),
        })
    }

    pub fn ttl_s(&self) -> u64 {
        self.ttl_s.load(Ordering::Relaxed)
    }

    pub fn max_bytes(&self) -> u64 {
        self.max_bytes.load(Ordering::Relaxed)
    }

    pub fn set_limits(&self, ttl_s: u64, max_bytes: u64) {
        self.ttl_s.store(ttl_s, Ordering::Relaxed);
        self.max_bytes.store(max_bytes, Ordering::Relaxed);
        let now = Instant::now();
        let mut inner = self.lock();
        Self::trim_locked(&mut inner, now, ttl_s, max_bytes, None);
    }

    pub fn stats(&self) -> CacheStats {
        let inner = self.lock();
        let segments: usize = inner
            .entries
            .values()
            .map(|entry| entry.segments.len())
            .sum();
        CacheStats {
            entries: inner.entries.len(),
            segments,
            bytes: inner.total_bytes,
            inflight: inner.inflight.len(),
            ttl_s: self.ttl_s(),
            max_bytes: self.max_bytes(),
        }
    }

    pub fn reset(&self) {
        let mut inner = self.lock();
        inner.entries.clear();
        inner.total_bytes = 0;
        inner.inflight.clear();
        inner.generation = inner.generation.wrapping_add(1);
    }

    fn lock(&self) -> MutexGuard<'_, Inner> {
        self.inner
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner())
    }

    /// Return the requested segment, prefetching the remaining segments.
    pub async fn get(
        self: &Arc<Self>,
        key: &str,
        segment_count: usize,
        requested: usize,
        synth: SegmentSynth,
    ) -> SegmentResult {
        if segment_count == 0 || requested >= segment_count {
            return Err(SynthError::Edge(format!(
                "invalid segment index {requested} for {segment_count} segments"
            )));
        }

        let now = Instant::now();
        let ttl_s = self.ttl_s();
        let max_bytes = self.max_bytes();

        let mut new_futures: Vec<SharedSynth> = Vec::new();
        let mut scheduled: Vec<usize> = Vec::new();
        let requested_future: SharedSynth;

        {
            let mut inner = self.lock();
            Self::trim_locked(&mut inner, now, ttl_s, max_bytes, None);

            if !inner.entries.contains_key(key) {
                inner.tick = inner.tick.wrapping_add(1);
                let tick = inner.tick;
                inner.entries.insert(
                    key.to_owned(),
                    Entry {
                        segments: HashMap::new(),
                        last_used: now,
                        bytes: 0,
                        tick,
                    },
                );
            }

            let cached = inner
                .entries
                .get(key)
                .and_then(|entry| entry.segments.get(&requested))
                .cloned();
            if let Some(cached) = cached {
                inner.tick = inner.tick.wrapping_add(1);
                let tick = inner.tick;
                if let Some(entry) = inner.entries.get_mut(key) {
                    entry.last_used = now;
                    entry.tick = tick;
                }
                let len = cached.len();
                crate::logging::log(
                    "INFO",
                    &format!(
                        "segment cache hit key={} segment={}/{} bytes={}",
                        short_key(key),
                        requested + 1,
                        segment_count,
                        len
                    ),
                );
                return Ok(cached);
            }

            let generation = inner.generation;
            let full_key = key.to_owned();
            let mut found_requested: Option<SharedSynth> = None;
            let order = std::iter::once(requested)
                .chain((0..segment_count).filter(|&index| index != requested));
            for index in order {
                let has_segment = inner
                    .entries
                    .get(key)
                    .map(|entry| entry.segments.contains_key(&index))
                    .unwrap_or(false);
                if has_segment {
                    continue;
                }
                let map_key = (full_key.clone(), index);
                let shared = if let Some(existing) = inner.inflight.get(&map_key) {
                    existing.clone()
                } else {
                    let shared = self.make_future(key, index, generation, Arc::clone(&synth));
                    inner.inflight.insert(map_key, shared.clone());
                    new_futures.push(shared.clone());
                    scheduled.push(index);
                    shared
                };
                if index == requested {
                    found_requested = Some(shared);
                }
            }
            let Some(found_requested) = found_requested else {
                return Err(SynthError::Edge(
                    "segment synthesis was not scheduled".into(),
                ));
            };
            requested_future = found_requested;

            if !scheduled.is_empty() {
                let list = scheduled
                    .iter()
                    .map(|index| (index + 1).to_string())
                    .collect::<Vec<_>>()
                    .join(",");
                crate::logging::log(
                    "INFO",
                    &format!(
                        "segment cache miss key={} segment={}/{} scheduled={}",
                        short_key(key),
                        requested + 1,
                        segment_count,
                        list
                    ),
                );
            }
        }

        // Spawn every newly scheduled job so prefetches run to completion even
        // if the caller disconnects; the requested segment is awaited below.
        for shared in new_futures {
            tokio::spawn(async move {
                let _ = shared.await;
            });
        }

        requested_future.await
    }

    fn make_future(
        self: &Arc<Self>,
        key: &str,
        index: usize,
        generation: u64,
        synth: SegmentSynth,
    ) -> SharedSynth {
        let cache = Arc::clone(self);
        let future_key = key.to_owned();
        async move {
            let result = synth(index).await;
            let result = match result {
                Ok(bytes) if bytes.is_empty() => {
                    Err(SynthError::Edge("synthesis produced no audio".into()))
                }
                other => other,
            };
            cache.finish_job(&future_key, index, generation, result)
        }
        .boxed()
        .shared()
    }

    fn finish_job(
        &self,
        key: &str,
        index: usize,
        generation: u64,
        result: SegmentResult,
    ) -> SegmentResult {
        let now = Instant::now();
        let ttl_s = self.ttl_s();
        let max_bytes = self.max_bytes();
        let mut inner = self.lock();

        if inner.generation == generation {
            inner.inflight.remove(&(key.to_owned(), index));
            if let Ok(bytes) = &result
                && !bytes.is_empty()
            {
                inner.tick = inner.tick.wrapping_add(1);
                let tick = inner.tick;
                let mut added = 0usize;
                let mut cache_bytes = 0usize;
                {
                    if let Some(entry) = inner.entries.get_mut(key) {
                        if let std::collections::hash_map::Entry::Vacant(slot) =
                            entry.segments.entry(index)
                        {
                            slot.insert(bytes.clone());
                            entry.bytes += bytes.len();
                            added = bytes.len();
                        }
                        entry.last_used = now;
                        entry.tick = tick;
                        cache_bytes = entry.bytes;
                    }
                }
                inner.total_bytes += added;
                Self::trim_locked(&mut inner, now, ttl_s, max_bytes, Some(key));
                let total = inner.total_bytes;
                crate::logging::log(
                    "INFO",
                    &format!(
                        "segment cached key={} segment={} bytes={} cache_bytes={} total_bytes={}",
                        short_key(key),
                        index + 1,
                        added,
                        cache_bytes,
                        total
                    ),
                );
            }
        }
        result
    }

    fn trim_locked(
        inner: &mut Inner,
        now: Instant,
        ttl_s: u64,
        max_bytes: u64,
        keep_key: Option<&str>,
    ) {
        let expired: Vec<String> = inner
            .entries
            .iter()
            .filter(|(entry_key, entry)| {
                keep_key != Some(entry_key.as_str())
                    && now.saturating_duration_since(entry.last_used).as_secs_f64() > ttl_s as f64
            })
            .map(|(entry_key, _)| entry_key.clone())
            .collect();
        for entry_key in expired {
            if let Some(entry) = inner.entries.remove(&entry_key) {
                inner.total_bytes = inner.total_bytes.saturating_sub(entry.bytes);
            }
        }

        while inner.total_bytes as u64 > max_bytes {
            let victim = inner
                .entries
                .iter()
                .filter(|(entry_key, _)| keep_key != Some(entry_key.as_str()))
                .min_by_key(|(_, entry)| entry.tick)
                .map(|(entry_key, _)| entry_key.clone());
            let Some(victim) = victim else {
                break;
            };
            if let Some(entry) = inner.entries.remove(&victim) {
                inner.total_bytes = inner.total_bytes.saturating_sub(entry.bytes);
                crate::logging::log(
                    "INFO",
                    &format!(
                        "segment cache evicted key={} bytes={} total_bytes={}",
                        short_key(&victim),
                        entry.bytes,
                        inner.total_bytes
                    ),
                );
            }
        }
    }
}

fn short_key(key: &str) -> String {
    key.chars().take(8).collect()
}

/// Validate/clamp limits coming from environment/settings.
pub fn clamp_limits(ttl_s: u64, max_bytes: u64) -> (u64, u64) {
    (
        ttl_s.clamp(config::MIN_CACHE_TTL_S, config::MAX_CACHE_TTL_S),
        max_bytes.clamp(config::MIN_CACHE_MAX_BYTES, config::MAX_CACHE_MAX_BYTES),
    )
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn key_matches_python_reference() {
        // sha256("edge\0voice\01.000000\0wav\02\0a\0b\0")
        let segments = vec!["a".to_string(), "b".to_string()];
        let key = segment_cache_key(&segments, "edge", "voice", 1.0, "wav");
        assert_eq!(
            key,
            "5f91ed26415c607ed13f86696d7e56508045ecd16e3c945bd188970f53f84e4e"
        );
        let key2 = segment_cache_key(&segments, "edge", "voice", 1.0, "mp3");
        assert_ne!(key, key2);
    }
}
