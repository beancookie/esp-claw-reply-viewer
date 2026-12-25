//! SQLite persistence for settings and recent request records.
//!
//! Runtime settings are stored under `tts.*`, and the latest 100 request
//! records keep request metadata, the raw input text and the synthesized audio
//! bytes returned to the caller. If the database cannot be opened, the service
//! degrades to an in-memory database and logs a warning.

use std::collections::HashMap;
use std::path::{Path, PathBuf};
use std::sync::{Mutex, MutexGuard};
use std::time::{Duration, SystemTime, UNIX_EPOCH};

use rusqlite::{Connection, params};
use serde::Serialize;

use crate::config::{self, RuntimeSettings};

const SCHEMA_VERSION: i64 = 3;
const KEEP_REQUESTS: i64 = 100;

const SCHEMA: &str = r#"
CREATE TABLE IF NOT EXISTS settings (
  key   TEXT PRIMARY KEY,
  value TEXT NOT NULL
);

CREATE TABLE IF NOT EXISTS recent_requests (
  id            INTEGER PRIMARY KEY AUTOINCREMENT,
  created_at    INTEGER NOT NULL,
  voice         TEXT NOT NULL,
  format        TEXT NOT NULL,
  engine        TEXT NOT NULL,
  speed         REAL NOT NULL,
  input_chars   INTEGER NOT NULL,
  spoken_chars  INTEGER NOT NULL,
  bytes         INTEGER NOT NULL,
  status        INTEGER NOT NULL,
  elapsed_ms    INTEGER NOT NULL,
  segment_index INTEGER,
  segment_count INTEGER,
  total_chars   INTEGER,
  error         TEXT NOT NULL DEFAULT '',
  input_text    TEXT NOT NULL DEFAULT '',
  input_label   TEXT NOT NULL DEFAULT '',
  spoken_text   TEXT NOT NULL DEFAULT '',
  audio         BLOB NOT NULL DEFAULT X''
);
"#;

const RECORD_COLUMNS: &[(&str, &str)] = &[
    ("input_text", "TEXT NOT NULL DEFAULT ''"),
    ("input_label", "TEXT NOT NULL DEFAULT ''"),
    ("spoken_text", "TEXT NOT NULL DEFAULT ''"),
    ("audio", "BLOB NOT NULL DEFAULT X''"),
];

pub fn now_ms() -> u64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map(|duration| duration.as_millis() as u64)
        .unwrap_or(0)
}

#[derive(Debug, Clone)]
pub struct NewRecentRequest {
    pub created_at: u64,
    pub voice: String,
    pub format: String,
    pub engine: String,
    pub speed: f64,
    pub input_chars: usize,
    pub spoken_chars: usize,
    pub bytes: usize,
    pub status: u16,
    pub elapsed_ms: u64,
    pub segment_index: Option<usize>,
    pub segment_count: Option<usize>,
    pub total_chars: Option<usize>,
    pub error: String,
    pub input_text: String,
    pub input_label: String,
    pub spoken_text: String,
    pub audio: Vec<u8>,
}

#[derive(Debug, Clone, Serialize)]
pub struct RecentRequest {
    pub id: i64,
    pub created_at: u64,
    pub voice: String,
    pub format: String,
    pub engine: String,
    pub speed: f64,
    pub input_chars: usize,
    pub spoken_chars: usize,
    pub bytes: usize,
    pub status: u16,
    pub elapsed_ms: u64,
    pub segment_index: Option<usize>,
    pub segment_count: Option<usize>,
    pub total_chars: Option<usize>,
    pub error: String,
    pub input_text: String,
    pub input_label: String,
    pub spoken_text: String,
    pub has_audio: bool,
}

#[derive(Debug, Clone)]
pub struct RequestAudio {
    pub format: String,
    pub data: Vec<u8>,
}

pub struct Store {
    conn: Mutex<Connection>,
    degraded: bool,
    path: PathBuf,
}

impl Store {
    /// Open (or create) the database. On failure rename the file to `.bak`
    /// and retry, falling back to an in-memory database if that also fails.
    pub fn open(path: &Path) -> Self {
        if let Some(parent) = path.parent()
            && !parent.as_os_str().is_empty()
        {
            let _ = std::fs::create_dir_all(parent);
        }

        let mut degraded = false;
        let conn = match open_conn(path) {
            Ok(conn) => conn,
            Err(_) => {
                let backup = PathBuf::from(format!("{}.bak", path.display()));
                let _ = std::fs::remove_file(&backup);
                let _ = std::fs::rename(path, &backup);
                match open_conn(path) {
                    Ok(conn) => conn,
                    Err(error) => {
                        degraded = true;
                        crate::logging::log(
                            "WARN",
                            &format!(
                                "数据库不可用（{error}），本次使用内存存储，设置与最近请求不会保留: {}",
                                path.display()
                            ),
                        );
                        open_memory().expect("in-memory SQLite should always open")
                    }
                }
            }
        };

        Self {
            conn: Mutex::new(conn),
            degraded,
            path: path.to_path_buf(),
        }
    }

    pub fn degraded(&self) -> bool {
        self.degraded
    }

    pub fn path(&self) -> &Path {
        &self.path
    }

    fn lock(&self) -> MutexGuard<'_, Connection> {
        self.conn
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner())
    }

    pub fn get_setting(&self, key: &str) -> Option<String> {
        let conn = self.lock();
        conn.query_row(
            "SELECT value FROM settings WHERE key = ?1",
            params![key],
            |row| row.get::<_, String>(0),
        )
        .ok()
    }

    pub fn set_setting(&self, key: &str, value: &str) {
        let conn = self.lock();
        let _ = conn.execute(
            "INSERT INTO settings(key, value) VALUES(?1, ?2)
             ON CONFLICT(key) DO UPDATE SET value = excluded.value",
            params![key, value],
        );
    }

    pub fn settings_with_prefix(&self, prefix: &str) -> HashMap<String, String> {
        let conn = self.lock();
        let pattern = format!("{prefix}%");
        let mut values = HashMap::new();
        if let Ok(mut statement) = conn.prepare("SELECT key, value FROM settings WHERE key LIKE ?1")
            && let Ok(rows) = statement.query_map(params![pattern], |row| {
                Ok((row.get::<_, String>(0)?, row.get::<_, String>(1)?))
            })
        {
            for row in rows.flatten() {
                values.insert(row.0, row.1);
            }
        }
        values
    }

    /// Load runtime settings from environment defaults overlaid with stored
    /// `tts.*` overrides.
    pub fn load_runtime_settings(&self, defaults: RuntimeSettings) -> RuntimeSettings {
        let mut settings = defaults;
        let stored = self.settings_with_prefix("tts.");
        settings.apply_stored(&stored);
        settings
    }

    /// Persist the complete runtime settings set.
    pub fn save_runtime_settings(&self, settings: &RuntimeSettings) {
        self.set_setting(config::SETTING_DEFAULT_VOICE, &settings.default_voice);
        self.set_setting(
            config::SETTING_DEFAULT_MAX_CHARS,
            &settings.default_max_chars.to_string(),
        );
        self.set_setting(
            config::SETTING_FIRST_SEGMENT_CHARS,
            &settings.first_segment_chars.to_string(),
        );
        self.set_setting(
            config::SETTING_SEGMENT_CHARS,
            &settings.segment_chars.to_string(),
        );
        self.set_setting(
            config::SETTING_EDGE_CONCURRENCY,
            &settings.edge_concurrency.to_string(),
        );
        self.set_setting(
            config::SETTING_CACHE_TTL_S,
            &settings.cache_ttl_s.to_string(),
        );
        self.set_setting(
            config::SETTING_CACHE_MAX_BYTES,
            &settings.cache_max_bytes.to_string(),
        );
    }

    pub fn record_request(&self, record: &NewRecentRequest) {
        let conn = self.lock();
        let inserted = conn.execute(
            "INSERT INTO recent_requests(
                created_at, voice, format, engine, speed, input_chars, spoken_chars,
                bytes, status, elapsed_ms, segment_index, segment_count, total_chars, error,
                input_text, input_label, spoken_text, audio
             ) VALUES(?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8, ?9, ?10, ?11, ?12, ?13, ?14,
                      ?15, ?16, ?17, ?18)",
            params![
                record.created_at as i64,
                record.voice,
                record.format,
                record.engine,
                record.speed,
                record.input_chars as i64,
                record.spoken_chars as i64,
                record.bytes as i64,
                record.status as i64,
                record.elapsed_ms as i64,
                record.segment_index.map(|value| value as i64),
                record.segment_count.map(|value| value as i64),
                record.total_chars.map(|value| value as i64),
                record.error,
                record.input_text,
                record.input_label,
                record.spoken_text,
                record.audio,
            ],
        );
        if inserted.is_ok() {
            let _ = conn.execute(
                "DELETE FROM recent_requests WHERE id NOT IN (
                    SELECT id FROM recent_requests ORDER BY id DESC LIMIT ?1
                 )",
                params![KEEP_REQUESTS],
            );
        }
    }

    pub fn recent_requests(&self, limit: usize) -> Vec<RecentRequest> {
        let conn = self.lock();
        let limit = limit.clamp(1, 500) as i64;
        let mut results = Vec::new();
        let Ok(mut statement) = conn.prepare(
            "SELECT id, created_at, voice, format, engine, speed, input_chars, spoken_chars,
                    bytes, status, elapsed_ms, segment_index, segment_count, total_chars, error,
                    input_text, input_label, spoken_text, length(audio) > 0
             FROM recent_requests ORDER BY id DESC LIMIT ?1",
        ) else {
            return results;
        };
        let Ok(rows) = statement.query_map(params![limit], |row| {
            Ok(RecentRequest {
                id: row.get(0)?,
                created_at: row.get::<_, i64>(1)? as u64,
                voice: row.get(2)?,
                format: row.get(3)?,
                engine: row.get(4)?,
                speed: row.get(5)?,
                input_chars: row.get::<_, i64>(6)? as usize,
                spoken_chars: row.get::<_, i64>(7)? as usize,
                bytes: row.get::<_, i64>(8)? as usize,
                status: row.get::<_, i64>(9)? as u16,
                elapsed_ms: row.get::<_, i64>(10)? as u64,
                segment_index: row.get::<_, Option<i64>>(11)?.map(|value| value as usize),
                segment_count: row.get::<_, Option<i64>>(12)?.map(|value| value as usize),
                total_chars: row.get::<_, Option<i64>>(13)?.map(|value| value as usize),
                error: row.get(14)?,
                input_text: row.get(15)?,
                input_label: row.get(16)?,
                spoken_text: row.get(17)?,
                has_audio: row.get::<_, i64>(18)? != 0,
            })
        }) else {
            return results;
        };
        for row in rows.flatten() {
            results.push(row);
        }
        results
    }

    pub fn request_audio(&self, id: i64) -> Option<RequestAudio> {
        let conn = self.lock();
        let audio = conn
            .query_row(
                "SELECT format, audio FROM recent_requests WHERE id = ?1",
                params![id],
                |row| {
                    Ok(RequestAudio {
                        format: row.get(0)?,
                        data: row.get(1)?,
                    })
                },
            )
            .ok()?;
        (!audio.data.is_empty()).then_some(audio)
    }
}

fn open_conn(path: &Path) -> rusqlite::Result<Connection> {
    let conn = Connection::open(path)?;
    init_conn(&conn)?;
    Ok(conn)
}

fn open_memory() -> rusqlite::Result<Connection> {
    let conn = Connection::open_in_memory()?;
    init_conn(&conn)?;
    Ok(conn)
}

fn init_conn(conn: &Connection) -> rusqlite::Result<()> {
    conn.busy_timeout(Duration::from_secs(5))?;
    let _: String = conn.query_row("PRAGMA journal_mode = WAL", [], |row| row.get(0))?;
    conn.execute_batch("PRAGMA synchronous = NORMAL;")?;
    let version: i64 = conn.query_row("PRAGMA user_version", [], |row| row.get(0))?;
    if version < SCHEMA_VERSION {
        conn.execute_batch(SCHEMA)?;
        for (name, definition) in RECORD_COLUMNS {
            ensure_column(conn, "recent_requests", name, definition)?;
        }
        conn.execute_batch(&format!("PRAGMA user_version = {SCHEMA_VERSION};"))?;
    }
    Ok(())
}

fn ensure_column(
    conn: &Connection,
    table: &str,
    column: &str,
    definition: &str,
) -> rusqlite::Result<()> {
    let mut statement = conn.prepare(&format!("PRAGMA table_info({table})"))?;
    let mut exists = false;
    let rows = statement.query_map([], |row| row.get::<_, String>(1))?;
    for row in rows {
        if row? == column {
            exists = true;
            break;
        }
    }
    drop(statement);
    if !exists {
        conn.execute_batch(&format!(
            "ALTER TABLE {table} ADD COLUMN {column} {definition}"
        ))?;
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn settings_round_trip_and_recent_cap() {
        let store = Store::open(Path::new(":memory:"));
        assert!(!store.degraded());

        let mut settings = RuntimeSettings::defaults_from_env().normalized();
        settings.default_voice = "en-US-EmmaMultilingualNeural".into();
        settings.default_max_chars = 500;
        store.save_runtime_settings(&settings);
        let loaded = store.load_runtime_settings(RuntimeSettings::defaults_from_env());
        assert_eq!(loaded.default_voice, "en-US-EmmaMultilingualNeural");
        assert_eq!(loaded.default_max_chars, 500);

        for index in 0..120 {
            store.record_request(&NewRecentRequest {
                created_at: index,
                voice: "v".into(),
                format: "wav".into(),
                engine: "edge".into(),
                speed: 1.0,
                input_chars: 1,
                spoken_chars: 1,
                bytes: 10,
                status: 200,
                elapsed_ms: 5,
                segment_index: None,
                segment_count: None,
                total_chars: None,
                error: String::new(),
                input_text: format!("原文 {index}"),
                input_label: "标签".into(),
                spoken_text: format!("播报 {index}"),
                audio: format!("音频 {index}").into_bytes(),
            });
        }
        let recent = store.recent_requests(200);
        assert_eq!(recent.len(), 100);
        assert_eq!(recent[0].created_at, 119);
        assert_eq!(recent[0].input_text, "原文 119");
        assert_eq!(recent[0].input_label, "标签");
        assert_eq!(recent[0].spoken_text, "播报 119");
        assert!(recent[0].has_audio);
        let audio = store.request_audio(recent[0].id).unwrap();
        assert_eq!(audio.format, "wav");
        assert_eq!(audio.data, "音频 119".as_bytes());
        assert_eq!(recent[99].created_at, 20);
    }

    #[test]
    fn migrates_v2_recent_requests_and_keeps_existing_rows() {
        let path = std::env::temp_dir().join(format!(
            "esp-claw-tts-store-test-{}-{}.db",
            std::process::id(),
            now_ms()
        ));
        {
            let conn = Connection::open(&path).unwrap();
            conn.execute_batch(
                r#"
                CREATE TABLE settings (key TEXT PRIMARY KEY, value TEXT NOT NULL);
                CREATE TABLE recent_requests (
                  id INTEGER PRIMARY KEY AUTOINCREMENT,
                  created_at INTEGER NOT NULL,
                  voice TEXT NOT NULL,
                  format TEXT NOT NULL,
                  engine TEXT NOT NULL,
                  speed REAL NOT NULL,
                  input_chars INTEGER NOT NULL,
                  spoken_chars INTEGER NOT NULL,
                  bytes INTEGER NOT NULL,
                  status INTEGER NOT NULL,
                  elapsed_ms INTEGER NOT NULL,
                  segment_index INTEGER,
                  segment_count INTEGER,
                  total_chars INTEGER,
                  error TEXT NOT NULL DEFAULT '',
                  input_text TEXT NOT NULL DEFAULT '',
                  input_label TEXT NOT NULL DEFAULT '',
                  spoken_text TEXT NOT NULL DEFAULT '',
                  synth_text TEXT NOT NULL DEFAULT ''
                );
                INSERT INTO recent_requests(
                  created_at, voice, format, engine, speed, input_chars, spoken_chars,
                  bytes, status, elapsed_ms, error, input_text, spoken_text, synth_text
                ) VALUES (7, 'v', 'wav', 'edge', 1.0, 2, 2, 8, 200, 3, '',
                  '旧原文', '旧播报', '旧合成');
                PRAGMA user_version = 2;
                "#,
            )
            .unwrap();
        }

        let store = Store::open(&path);
        assert!(!store.degraded());
        let recent = store.recent_requests(10);
        assert_eq!(recent.len(), 1);
        assert_eq!(recent[0].created_at, 7);
        assert_eq!(recent[0].input_text, "旧原文");
        assert_eq!(recent[0].input_label, "");
        assert_eq!(recent[0].spoken_text, "旧播报");
        assert!(!recent[0].has_audio);
        assert!(store.request_audio(recent[0].id).is_none());

        store.record_request(&NewRecentRequest {
            created_at: 8,
            voice: "v".into(),
            format: "wav".into(),
            engine: "edge".into(),
            speed: 1.0,
            input_chars: 4,
            spoken_chars: 6,
            bytes: 12,
            status: 200,
            elapsed_ms: 4,
            segment_index: None,
            segment_count: None,
            total_chars: None,
            error: String::new(),
            input_text: "**原文**".into(),
            input_label: "提问".into(),
            spoken_text: "提问，原文".into(),
            audio: b"RIFF-audio".to_vec(),
        });
        let recent = store.recent_requests(10);
        assert_eq!(recent.len(), 2);
        assert_eq!(recent[0].input_text, "**原文**");
        assert_eq!(recent[0].input_label, "提问");
        assert_eq!(recent[0].spoken_text, "提问，原文");
        assert!(recent[0].has_audio);
        assert_eq!(
            store.request_audio(recent[0].id).unwrap().data,
            b"RIFF-audio"
        );

        drop(store);
        let _ = std::fs::remove_file(&path);
        let _ = std::fs::remove_file(format!("{}-wal", path.display()));
        let _ = std::fs::remove_file(format!("{}-shm", path.display()));
    }
}
