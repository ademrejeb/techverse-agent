//! Local persistence for memory, execution records and resumable sessions.
//! SQLite is the only store; nothing here requires a daemon or a network.

use std::path::Path;
use std::sync::{Arc, Mutex};

use chrono::{DateTime, Utc};
use rusqlite::{params, Connection, OptionalExtension};
use uuid::Uuid;

use tv_core::events::EventEnvelope;
use tv_core::models::{
    AgentState, Checkpoint, FileChange, MemoryRecord, Plan, PlanStatus, PlanTask, RunReport,
    SessionState, TaskStatus,
};
use tv_core::{TvError, TvResult};

/// Local schema version. Increment when a migration is added; migrations are
/// applied in order and recorded with `PRAGMA user_version`.
pub const SCHEMA_VERSION: i64 = 3;

#[derive(Debug, Clone, Default, serde::Serialize, serde::Deserialize)]
pub struct UsageSummary {
    pub runs: u64,
    pub input_tokens: u64,
    pub output_tokens: u64,
    pub cost_usd: f64,
    pub iterations: u64,
    pub tool_calls: u64,
}

#[derive(Debug, Clone, Default, serde::Serialize, serde::Deserialize)]
pub struct ModelUsage {
    pub model: String,
    pub provider: String,
    pub runs: u64,
    pub input_tokens: u64,
    pub output_tokens: u64,
    pub cost_usd: f64,
}

#[derive(Clone)]
pub struct MemoryStore {
    conn: Arc<Mutex<Connection>>,
    ann_clusters: usize,
    ann_probe: usize,
}

impl MemoryStore {
    pub fn open(path: &Path) -> TvResult<Self> {
        if let Some(parent) = path.parent() {
            std::fs::create_dir_all(parent)?;
        }
        let conn = Connection::open(path).map_err(storage)?;
        Self::initialize_with_backup(Some(path), conn)
    }

    pub fn in_memory() -> TvResult<Self> {
        Self::initialize(Connection::open_in_memory().map_err(storage)?)
    }

    pub fn with_ann_config(mut self, clusters: usize, probe: usize) -> Self {
        self.ann_clusters = clusters.max(1);
        self.ann_probe = probe.max(1);
        self
    }

    fn initialize(conn: Connection) -> TvResult<Self> {
        Self::initialize_with_backup(None, conn)
    }

    fn initialize_with_backup(path: Option<&Path>, conn: Connection) -> TvResult<Self> {
        let version: i64 = conn
            .query_row("PRAGMA user_version", [], |row| row.get(0))
            .unwrap_or(0);
        if version > 0 && version < SCHEMA_VERSION {
            if let Some(path) = path {
                let backup = path.with_extension(format!("db.bak-v{version}"));
                if !backup.exists() {
                    std::fs::copy(path, &backup)?;
                }
            }
        }
        conn.execute_batch(
            r#"
            PRAGMA journal_mode = WAL;
            PRAGMA foreign_keys = ON;
            PRAGMA busy_timeout = 5000;
            CREATE TABLE IF NOT EXISTS memories (
                id TEXT PRIMARY KEY,
                project TEXT,
                kind TEXT NOT NULL,
                content TEXT NOT NULL,
                source TEXT NOT NULL,
                confidence REAL NOT NULL,
                created_at TEXT NOT NULL,
                tags TEXT NOT NULL DEFAULT '[]'
            );
            CREATE INDEX IF NOT EXISTS idx_memories_project ON memories(project);
            CREATE VIRTUAL TABLE IF NOT EXISTS memory_fts USING fts5(id UNINDEXED, content, tags);
            CREATE TABLE IF NOT EXISTS memory_embeddings (
                memory_id TEXT PRIMARY KEY REFERENCES memories(id) ON DELETE CASCADE,
                model TEXT NOT NULL,
                dimensions INTEGER NOT NULL,
                vector BLOB NOT NULL
            );
            CREATE INDEX IF NOT EXISTS idx_memory_embeddings_model ON memory_embeddings(model);
            CREATE TABLE IF NOT EXISTS memory_centroids (
                id INTEGER PRIMARY KEY AUTOINCREMENT,
                model TEXT NOT NULL,
                dimensions INTEGER NOT NULL,
                vector BLOB NOT NULL,
                member_count INTEGER NOT NULL
            );
            CREATE INDEX IF NOT EXISTS idx_memory_centroids_model ON memory_centroids(model);
            CREATE TABLE IF NOT EXISTS memory_embedding_clusters (
                memory_id TEXT PRIMARY KEY REFERENCES memories(id) ON DELETE CASCADE,
                centroid_id INTEGER NOT NULL REFERENCES memory_centroids(id) ON DELETE CASCADE
            );
            CREATE TABLE IF NOT EXISTS runs (
                id TEXT PRIMARY KEY,
                session_id TEXT NOT NULL,
                task TEXT NOT NULL,
                status TEXT NOT NULL,
                mode TEXT NOT NULL,
                model TEXT NOT NULL,
                provider TEXT NOT NULL,
                started_at TEXT NOT NULL,
                finished_at TEXT NOT NULL,
                report_json TEXT NOT NULL
            );
            CREATE INDEX IF NOT EXISTS idx_runs_started ON runs(started_at);
            CREATE TABLE IF NOT EXISTS run_events (
                run_id TEXT NOT NULL,
                seq INTEGER NOT NULL,
                timestamp TEXT NOT NULL,
                event_json TEXT NOT NULL,
                PRIMARY KEY (run_id, seq)
            );
            CREATE TABLE IF NOT EXISTS sessions (
                id TEXT PRIMARY KEY,
                workspace TEXT NOT NULL,
                profile TEXT NOT NULL,
                status TEXT NOT NULL,
                created_at TEXT NOT NULL,
                updated_at TEXT NOT NULL,
                state_json TEXT NOT NULL
            );
            CREATE TABLE IF NOT EXISTS plans (
                id TEXT PRIMARY KEY,
                session_id TEXT NOT NULL,
                workspace TEXT NOT NULL,
                goal TEXT NOT NULL,
                status TEXT NOT NULL,
                revision INTEGER NOT NULL,
                plan_json TEXT NOT NULL,
                created_at TEXT NOT NULL,
                updated_at TEXT NOT NULL
            );
            CREATE INDEX IF NOT EXISTS idx_plans_workspace ON plans(workspace, updated_at);
            CREATE TABLE IF NOT EXISTS plan_tasks (
                id TEXT PRIMARY KEY,
                plan_id TEXT NOT NULL REFERENCES plans(id) ON DELETE CASCADE,
                position INTEGER NOT NULL,
                title TEXT NOT NULL,
                status TEXT NOT NULL,
                task_json TEXT NOT NULL,
                updated_at TEXT NOT NULL
            );
            CREATE INDEX IF NOT EXISTS idx_plan_tasks_plan ON plan_tasks(plan_id, position);
            CREATE TABLE IF NOT EXISTS checkpoints (
                id TEXT PRIMARY KEY,
                run_id TEXT NOT NULL,
                session_id TEXT NOT NULL,
                workspace TEXT NOT NULL,
                label TEXT NOT NULL,
                state TEXT NOT NULL,
                plan_id TEXT,
                conversation_json TEXT NOT NULL,
                created_at TEXT NOT NULL
            );
            CREATE INDEX IF NOT EXISTS idx_checkpoints_session ON checkpoints(session_id, created_at);
            CREATE INDEX IF NOT EXISTS idx_checkpoints_run ON checkpoints(run_id);
            CREATE TABLE IF NOT EXISTS run_metrics (
                run_id TEXT PRIMARY KEY,
                session_id TEXT NOT NULL,
                model TEXT NOT NULL,
                provider TEXT NOT NULL,
                status TEXT NOT NULL,
                input_tokens INTEGER NOT NULL,
                output_tokens INTEGER NOT NULL,
                cost_usd REAL NOT NULL,
                iterations INTEGER NOT NULL,
                tool_calls INTEGER NOT NULL,
                started_at TEXT NOT NULL
            );
            CREATE INDEX IF NOT EXISTS idx_run_metrics_model ON run_metrics(model);
            CREATE VIRTUAL TABLE IF NOT EXISTS session_fts USING fts5(id UNINDEXED, workspace, content);
            CREATE TABLE IF NOT EXISTS file_changes (
                id TEXT PRIMARY KEY,
                run_id TEXT NOT NULL,
                session_id TEXT NOT NULL,
                path TEXT NOT NULL,
                kind TEXT NOT NULL,
                before_exists INTEGER NOT NULL,
                before_sha256 TEXT,
                after_sha256 TEXT,
                before_size INTEGER NOT NULL,
                before_content BLOB,
                created_at TEXT NOT NULL
            );
            CREATE INDEX IF NOT EXISTS idx_file_changes_run ON file_changes(run_id, created_at);
            CREATE INDEX IF NOT EXISTS idx_file_changes_path ON file_changes(path, created_at);
            "#,
        )
        .map_err(storage)?;
        conn.pragma_update(None, "user_version", SCHEMA_VERSION)
            .map_err(storage)?;
        Ok(Self {
            conn: Arc::new(Mutex::new(conn)),
            ann_clusters: 32,
            ann_probe: 4,
        })
    }

    pub fn add_memory(
        &self,
        project: Option<&str>,
        kind: &str,
        content: &str,
        source: &str,
        confidence: f64,
        tags: &[String],
    ) -> TvResult<MemoryRecord> {
        self.add_memory_with_embedding(project, kind, content, source, confidence, tags, None)
    }

    #[allow(clippy::too_many_arguments)] // Storage boundary; callers stay explicit.
    pub fn add_memory_with_embedding(
        &self,
        project: Option<&str>,
        kind: &str,
        content: &str,
        source: &str,
        confidence: f64,
        tags: &[String],
        embedding: Option<(&str, &[f32])>,
    ) -> TvResult<MemoryRecord> {
        let record = MemoryRecord {
            id: Uuid::new_v4().to_string(),
            project: project.map(str::to_string),
            kind: kind.to_string(),
            content: content.to_string(),
            source: source.to_string(),
            confidence: confidence.clamp(0.0, 1.0),
            created_at: Utc::now(),
            tags: tags.to_vec(),
        };
        let conn = self.conn.lock().map_err(lock_error)?;
        conn.execute(
            "INSERT INTO memories (id, project, kind, content, source, confidence, created_at, tags) VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8)",
            params![
                record.id,
                record.project,
                record.kind,
                record.content,
                record.source,
                record.confidence,
                record.created_at.to_rfc3339(),
                serde_json::to_string(&record.tags)?,
            ],
        )
        .map_err(storage)?;
        conn.execute(
            "INSERT INTO memory_fts (id, content, tags) VALUES (?1, ?2, ?3)",
            params![record.id, record.content, record.tags.join(" ")],
        )
        .map_err(storage)?;
        if let Some((model, vector)) = embedding {
            insert_embedding(&conn, &record.id, model, vector, self.ann_clusters)?;
        }
        Ok(record)
    }

    pub fn list_memories(&self, limit: usize) -> TvResult<Vec<MemoryRecord>> {
        let conn = self.conn.lock().map_err(lock_error)?;
        let mut statement = conn
            .prepare(
                "SELECT id, project, kind, content, source, confidence, created_at, tags
                 FROM memories ORDER BY created_at DESC LIMIT ?1",
            )
            .map_err(storage)?;
        let rows = statement
            .query_map(params![limit.max(1) as i64], memory_from_row)
            .map_err(storage)?;
        rows.collect::<Result<Vec<_>, _>>().map_err(storage)
    }

    pub fn search_memories(
        &self,
        project: Option<&str>,
        query: &str,
        limit: usize,
    ) -> TvResult<Vec<MemoryRecord>> {
        let conn = self.conn.lock().map_err(lock_error)?;
        let limit = limit.max(1) as i64;
        if query.trim().is_empty() {
            let mut statement = conn
                .prepare(
                    "SELECT id, project, kind, content, source, confidence, created_at, tags FROM memories
                     WHERE (?1 IS NULL OR project = ?1) ORDER BY created_at DESC LIMIT ?2",
                )
                .map_err(storage)?;
            let rows = statement
                .query_map(params![project, limit], memory_from_row)
                .map_err(storage)?;
            return rows.collect::<Result<Vec<_>, _>>().map_err(storage);
        }
        let fts = fts_query(query);
        let result = {
            let mut statement = conn
                .prepare(
                    "SELECT m.id, m.project, m.kind, m.content, m.source, m.confidence, m.created_at, m.tags
                     FROM memory_fts f JOIN memories m ON m.id = f.id
                     WHERE memory_fts MATCH ?1 AND (?2 IS NULL OR m.project = ?2)
                     ORDER BY rank LIMIT ?3",
                )
                .map_err(storage)?;
            let mapped = match statement.query_map(params![fts, project, limit], memory_from_row) {
                Ok(rows) => Some(rows.collect::<Result<Vec<_>, _>>().map_err(storage)?),
                Err(_) => None,
            };
            mapped
        };
        match result {
            Some(records) if !records.is_empty() => Ok(records),
            _ => self.search_like(&conn, project, query, limit),
        }
    }

    fn search_like(
        &self,
        conn: &Connection,
        project: Option<&str>,
        query: &str,
        limit: i64,
    ) -> TvResult<Vec<MemoryRecord>> {
        let pattern = format!("%{}%", query.replace('%', "\\%").replace('_', "\\_"));
        let mut statement = conn
            .prepare(
                "SELECT id, project, kind, content, source, confidence, created_at, tags FROM memories
                 WHERE content LIKE ?1 ESCAPE '\\' AND (?2 IS NULL OR project = ?2)
                 ORDER BY confidence DESC, created_at DESC LIMIT ?3",
            )
            .map_err(storage)?;
        let rows = statement
            .query_map(params![pattern, project, limit], memory_from_row)
            .map_err(storage)?;
        rows.collect::<Result<Vec<_>, _>>().map_err(storage)
    }

    pub fn upsert_embedding(&self, memory_id: &str, model: &str, vector: &[f32]) -> TvResult<()> {
        let conn = self.conn.lock().map_err(lock_error)?;
        insert_embedding(&conn, memory_id, model, vector, self.ann_clusters)
    }

    pub fn embedding_count(&self) -> TvResult<u64> {
        let conn = self.conn.lock().map_err(lock_error)?;
        conn.query_row("SELECT COUNT(*) FROM memory_embeddings", [], |row| {
            row.get::<_, i64>(0)
        })
        .map(|count| count as u64)
        .map_err(storage)
    }

    /// Cosine similarity over locally stored vectors. There is deliberately no
    /// vector extension: local memory is small enough for an explicit bounded
    /// scan, and the model/dimension filter prevents cross-model comparison.
    pub fn semantic_search(
        &self,
        project: Option<&str>,
        query: &[f32],
        model: &str,
        limit: usize,
        min_score: f32,
    ) -> TvResult<Vec<MemoryRecord>> {
        if query.is_empty() {
            return Ok(Vec::new());
        }
        let conn = self.conn.lock().map_err(lock_error)?;
        let centroid_count: i64 = conn
            .query_row(
                "SELECT COUNT(*) FROM memory_centroids WHERE model = ?1 AND dimensions = ?2",
                params![model, query.len() as i64],
                |row| row.get(0),
            )
            .map_err(storage)?;
        let embedding_count: i64 = conn
            .query_row(
                "SELECT COUNT(*) FROM memory_embeddings WHERE model = ?1 AND dimensions = ?2",
                params![model, query.len() as i64],
                |row| row.get(0),
            )
            .map_err(storage)?;
        if centroid_count == 0 || embedding_count <= (self.ann_probe as i64 * 4) {
            return self.semantic_search_exact(&conn, project, query, model, limit, min_score);
        }

        let mut centroids = Vec::new();
        {
            let mut statement = conn
                .prepare(
                    "SELECT id, vector FROM memory_centroids
                     WHERE model = ?1 AND dimensions = ?2",
                )
                .map_err(storage)?;
            let rows = statement
                .query_map(params![model, query.len() as i64], |row| {
                    let id: i64 = row.get(0)?;
                    let bytes: Vec<u8> = row.get(1)?;
                    Ok((id, decode_vector(&bytes)))
                })
                .map_err(storage)?;
            for row in rows {
                let (id, vector) = row.map_err(storage)?;
                if vector.len() == query.len() {
                    centroids.push((id, cosine(query, &vector)));
                }
            }
        }
        centroids.sort_by(|a, b| b.1.total_cmp(&a.1));
        let selected: Vec<i64> = centroids
            .into_iter()
            .take(self.ann_probe.min(centroid_count as usize))
            .map(|(id, _)| id)
            .collect();
        if selected.is_empty() {
            return self.semantic_search_exact(&conn, project, query, model, limit, min_score);
        }
        let placeholders = std::iter::repeat_n("?", selected.len())
            .collect::<Vec<_>>()
            .join(",");
        let sql = format!(
            "SELECT m.id, m.project, m.kind, m.content, m.source, m.confidence, m.created_at, m.tags, e.vector
             FROM memory_embeddings e
             JOIN memory_embedding_clusters c ON c.memory_id = e.memory_id
             JOIN memories m ON m.id = e.memory_id
             WHERE e.model = ?1 AND (?2 IS NULL OR m.project = ?2) AND c.centroid_id IN ({placeholders})"
        );
        let mut statement = conn.prepare(&sql).map_err(storage)?;
        let mut values: Vec<rusqlite::types::Value> = vec![
            rusqlite::types::Value::Text(model.to_string()),
            project
                .map(|value| rusqlite::types::Value::Text(value.to_string()))
                .unwrap_or(rusqlite::types::Value::Null),
        ];
        values.extend(selected.into_iter().map(rusqlite::types::Value::Integer));
        let rows = statement
            .query_map(rusqlite::params_from_iter(values.iter()), |row| {
                let record = memory_from_row(row)?;
                let bytes: Vec<u8> = row.get(8)?;
                Ok((record, bytes))
            })
            .map_err(storage)?;
        let mut hits = Vec::new();
        for row in rows {
            let (record, bytes) = row.map_err(storage)?;
            let vector = decode_vector(&bytes);
            if vector.len() != query.len() {
                continue;
            }
            let score = cosine(query, &vector);
            if score >= min_score {
                hits.push((score, record));
            }
        }
        hits.sort_by(|a, b| b.0.total_cmp(&a.0));
        Ok(hits
            .into_iter()
            .take(limit.max(1))
            .map(|(_, record)| record)
            .collect())
    }

    fn semantic_search_exact(
        &self,
        conn: &Connection,
        project: Option<&str>,
        query: &[f32],
        model: &str,
        limit: usize,
        min_score: f32,
    ) -> TvResult<Vec<MemoryRecord>> {
        let mut statement = conn
            .prepare(
                "SELECT m.id, m.project, m.kind, m.content, m.source, m.confidence, m.created_at, m.tags, e.vector
                 FROM memory_embeddings e JOIN memories m ON m.id = e.memory_id
                 WHERE e.model = ?1 AND (?2 IS NULL OR m.project = ?2)",
            )
            .map_err(storage)?;
        let rows = statement
            .query_map(params![model, project], |row| {
                let record = memory_from_row(row)?;
                let bytes: Vec<u8> = row.get(8)?;
                Ok((record, bytes))
            })
            .map_err(storage)?;
        let mut hits = Vec::new();
        for row in rows {
            let (record, bytes) = row.map_err(storage)?;
            let vector = decode_vector(&bytes);
            if vector.len() != query.len() {
                continue;
            }
            let score = cosine(query, &vector);
            if score >= min_score {
                hits.push((score, record));
            }
        }
        hits.sort_by(|a, b| b.0.total_cmp(&a.0));
        Ok(hits
            .into_iter()
            .take(limit.max(1))
            .map(|(_, record)| record)
            .collect())
    }

    pub fn delete_memory(&self, id: &str) -> TvResult<bool> {
        let conn = self.conn.lock().map_err(lock_error)?;
        let removed = conn
            .execute("DELETE FROM memories WHERE id = ?1", params![id])
            .map_err(storage)?
            > 0;
        conn.execute("DELETE FROM memory_fts WHERE id = ?1", params![id])
            .map_err(storage)?;
        conn.execute(
            "DELETE FROM memory_embeddings WHERE memory_id = ?1",
            params![id],
        )
        .map_err(storage)?;
        conn.execute(
            "DELETE FROM memory_embedding_clusters WHERE memory_id = ?1",
            params![id],
        )
        .map_err(storage)?;
        Ok(removed)
    }

    pub fn count_memories(&self) -> TvResult<u64> {
        let conn = self.conn.lock().map_err(lock_error)?;
        conn.query_row("SELECT COUNT(*) FROM memories", [], |row| {
            row.get::<_, i64>(0)
        })
        .map(|count| count as u64)
        .map_err(storage)
    }

    pub fn save_run(&self, report: &RunReport) -> TvResult<()> {
        let conn = self.conn.lock().map_err(lock_error)?;
        conn.execute(
            "INSERT OR REPLACE INTO runs (id, session_id, task, status, mode, model, provider, started_at, finished_at, report_json)
             VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8, ?9, ?10)",
            params![
                report.run_id,
                report.session_id,
                report.task,
                report.status,
                format!("{:?}", report.mode).to_lowercase(),
                report.model,
                report.provider,
                report.started_at.to_rfc3339(),
                report.finished_at.to_rfc3339(),
                serde_json::to_string(report)?,
            ],
        )
        .map_err(storage)?;
        conn.execute(
            "INSERT OR REPLACE INTO run_metrics
             (run_id, session_id, model, provider, status, input_tokens, output_tokens, cost_usd, iterations, tool_calls, started_at)
             VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8, ?9, ?10, ?11)",
            params![
                report.run_id,
                report.session_id,
                report.model,
                report.provider,
                report.status,
                report.usage.input_tokens as i64,
                report.usage.output_tokens as i64,
                report.usage.cost_usd.unwrap_or(0.0),
                report.iterations as i64,
                report.tool_calls as i64,
                report.started_at.to_rfc3339(),
            ],
        )
        .map_err(storage)?;
        Ok(())
    }

    pub fn save_event(&self, run_id: &str, event: &EventEnvelope) -> TvResult<()> {
        let conn = self.conn.lock().map_err(lock_error)?;
        conn.execute(
            "INSERT OR REPLACE INTO run_events (run_id, seq, timestamp, event_json) VALUES (?1, ?2, ?3, ?4)",
            params![run_id, event.seq as i64, event.timestamp.to_rfc3339(), serde_json::to_string(event)?],
        )
        .map_err(storage)?;
        Ok(())
    }

    pub fn list_runs(&self, limit: usize) -> TvResult<Vec<RunReport>> {
        let conn = self.conn.lock().map_err(lock_error)?;
        let mut statement = conn
            .prepare("SELECT report_json FROM runs ORDER BY started_at DESC LIMIT ?1")
            .map_err(storage)?;
        let rows = statement
            .query_map(params![limit.max(1) as i64], |row| row.get::<_, String>(0))
            .map_err(storage)?;
        let mut reports = Vec::new();
        for row in rows {
            let text = row.map_err(storage)?;
            reports.push(serde_json::from_str(&text)?);
        }
        Ok(reports)
    }

    pub fn get_run(&self, id: &str) -> TvResult<Option<RunReport>> {
        let conn = self.conn.lock().map_err(lock_error)?;
        let text: Option<String> = conn
            .query_row(
                "SELECT report_json FROM runs WHERE id = ?1",
                params![id],
                |row| row.get(0),
            )
            .optional()
            .map_err(storage)?;
        text.map(|text| serde_json::from_str(&text).map_err(TvError::from))
            .transpose()
    }

    pub fn save_session(&self, session: &SessionState) -> TvResult<()> {
        let conn = self.conn.lock().map_err(lock_error)?;
        conn.execute(
            "INSERT OR REPLACE INTO sessions (id, workspace, profile, status, created_at, updated_at, state_json)
             VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7)",
            params![
                session.id,
                session.workspace,
                session.profile,
                session.status,
                session.created_at.to_rfc3339(),
                session.updated_at.to_rfc3339(),
                serde_json::to_string(session)?,
            ],
        )
        .map_err(storage)?;
        let content = session
            .messages
            .iter()
            .filter(|message| {
                matches!(
                    message.role,
                    tv_core::models::Role::User | tv_core::models::Role::Assistant
                )
            })
            .map(|message| message.content.as_str())
            .collect::<Vec<_>>()
            .join("\n");
        conn.execute("DELETE FROM session_fts WHERE id = ?1", params![session.id])
            .map_err(storage)?;
        conn.execute(
            "INSERT INTO session_fts (id, workspace, content) VALUES (?1, ?2, ?3)",
            params![
                session.id,
                session.workspace,
                tv_core::util::truncate_chars(&content, 400_000)
            ],
        )
        .map_err(storage)?;
        Ok(())
    }

    pub fn get_session(&self, id: &str) -> TvResult<Option<SessionState>> {
        let conn = self.conn.lock().map_err(lock_error)?;
        let text: Option<String> = conn
            .query_row(
                "SELECT state_json FROM sessions WHERE id = ?1",
                params![id],
                |row| row.get(0),
            )
            .optional()
            .map_err(storage)?;
        text.map(|text| serde_json::from_str(&text).map_err(TvError::from))
            .transpose()
    }

    pub fn list_sessions(&self, limit: usize) -> TvResult<Vec<SessionState>> {
        let conn = self.conn.lock().map_err(lock_error)?;
        let mut statement = conn
            .prepare("SELECT state_json, status FROM sessions ORDER BY updated_at DESC LIMIT ?1")
            .map_err(storage)?;
        let rows = statement
            .query_map(params![limit.max(1) as i64], |row| {
                Ok((row.get::<_, String>(0)?, row.get::<_, String>(1)?))
            })
            .map_err(storage)?;
        let mut sessions = Vec::new();
        for row in rows {
            let (text, status) = row.map_err(storage)?;
            let mut session: SessionState = serde_json::from_str(&text)?;
            session.status = status;
            sessions.push(session);
        }
        Ok(sessions)
    }
}

fn parse_state(value: &str) -> AgentState {
    serde_json::from_value(serde_json::Value::String(value.to_string())).unwrap_or(AgentState::Idle)
}

fn session_status(conn: &Connection, id: &str) -> Option<String> {
    conn.query_row(
        "SELECT status FROM sessions WHERE id = ?1",
        params![id],
        |row| row.get(0),
    )
    .optional()
    .ok()
    .flatten()
}

fn insert_embedding(
    conn: &Connection,
    memory_id: &str,
    model: &str,
    vector: &[f32],
    ann_clusters: usize,
) -> TvResult<()> {
    if model.trim().is_empty() {
        return Err(TvError::Config("embedding model cannot be empty".into()));
    }
    if vector.is_empty() {
        return Err(TvError::Config("embedding vector cannot be empty".into()));
    }
    let bytes: Vec<u8> = vector
        .iter()
        .flat_map(|value| value.to_le_bytes())
        .collect();
    conn.execute(
        "INSERT OR REPLACE INTO memory_embeddings (memory_id, model, dimensions, vector)
         VALUES (?1, ?2, ?3, ?4)",
        params![memory_id, model, vector.len() as i64, bytes],
    )
    .map_err(storage)?;
    let centroid_id = assign_centroid(conn, model, vector, ann_clusters)?;
    conn.execute(
        "INSERT OR REPLACE INTO memory_embedding_clusters (memory_id, centroid_id)
         VALUES (?1, ?2)",
        params![memory_id, centroid_id],
    )
    .map_err(storage)?;
    Ok(())
}

fn assign_centroid(
    conn: &Connection,
    model: &str,
    vector: &[f32],
    ann_clusters: usize,
) -> TvResult<i64> {
    let mut centroids = Vec::new();
    {
        let mut statement = conn
            .prepare(
                "SELECT id, vector, member_count FROM memory_centroids
                 WHERE model = ?1 AND dimensions = ?2",
            )
            .map_err(storage)?;
        let rows = statement
            .query_map(params![model, vector.len() as i64], |row| {
                let id: i64 = row.get(0)?;
                let bytes: Vec<u8> = row.get(1)?;
                let count: i64 = row.get(2)?;
                Ok((id, decode_vector(&bytes), count))
            })
            .map_err(storage)?;
        for row in rows {
            centroids.push(row.map_err(storage)?);
        }
    }
    if centroids.len() < ann_clusters.max(1) {
        conn.execute(
            "INSERT INTO memory_centroids (model, dimensions, vector, member_count)
             VALUES (?1, ?2, ?3, 1)",
            params![
                model,
                vector.len() as i64,
                vector
                    .iter()
                    .flat_map(|value| value.to_le_bytes())
                    .collect::<Vec<u8>>()
            ],
        )
        .map_err(storage)?;
        return Ok(conn.last_insert_rowid());
    }
    let (id, centroid, count) = centroids
        .into_iter()
        .max_by(|a, b| cosine(vector, &a.1).total_cmp(&cosine(vector, &b.1)))
        .ok_or_else(|| TvError::Tool("no embedding centroid available".into()))?;
    let next_count = count + 1;
    let updated: Vec<f32> = centroid
        .iter()
        .zip(vector)
        .map(|(old, new)| (old * count as f32 + new) / next_count as f32)
        .collect();
    conn.execute(
        "UPDATE memory_centroids SET vector = ?1, member_count = ?2 WHERE id = ?3",
        params![
            updated
                .iter()
                .flat_map(|value| value.to_le_bytes())
                .collect::<Vec<u8>>(),
            next_count,
            id
        ],
    )
    .map_err(storage)?;
    Ok(id)
}

fn decode_vector(bytes: &[u8]) -> Vec<f32> {
    bytes
        .chunks_exact(4)
        .map(|chunk| f32::from_le_bytes([chunk[0], chunk[1], chunk[2], chunk[3]]))
        .collect()
}

fn cosine(a: &[f32], b: &[f32]) -> f32 {
    let dot = a.iter().zip(b).map(|(x, y)| x * y).sum::<f32>();
    let norm_a = a.iter().map(|value| value * value).sum::<f32>().sqrt();
    let norm_b = b.iter().map(|value| value * value).sum::<f32>().sqrt();
    if norm_a == 0.0 || norm_b == 0.0 {
        0.0
    } else {
        dot / (norm_a * norm_b)
    }
}

fn memory_from_row(row: &rusqlite::Row<'_>) -> rusqlite::Result<MemoryRecord> {
    let created_at: String = row.get(6)?;
    let tags: String = row.get(7)?;
    Ok(MemoryRecord {
        id: row.get(0)?,
        project: row.get(1)?,
        kind: row.get(2)?,
        content: row.get(3)?,
        source: row.get(4)?,
        confidence: row.get(5)?,
        created_at: DateTime::parse_from_rfc3339(&created_at)
            .map(|date| date.with_timezone(&Utc))
            .unwrap_or_else(|_| Utc::now()),
        tags: serde_json::from_str(&tags).unwrap_or_default(),
    })
}

fn fts_query(query: &str) -> String {
    query
        .split_whitespace()
        .filter(|token| !token.is_empty())
        .map(|token| format!("\"{}\"", token.replace('"', "")))
        .collect::<Vec<_>>()
        .join(" OR ")
}

fn storage(error: rusqlite::Error) -> TvError {
    TvError::Tool(format!("local storage: {error}"))
}

fn lock_error<T>(_: T) -> TvError {
    TvError::Tool("local storage lock poisoned".into())
}

#[cfg(test)]
mod tests {
    use super::*;
    use tv_core::models::{AgentMode, ContextReport, Usage};

    #[test]
    fn memories_are_searchable_and_deletable() {
        let store = MemoryStore::in_memory().unwrap();
        let record = store
            .add_memory(
                Some("proj"),
                "decision",
                "Use SQLite WAL for local state",
                "test",
                0.9,
                &["storage".into()],
            )
            .unwrap();
        let found = store.search_memories(Some("proj"), "SQLite", 5).unwrap();
        assert_eq!(found.len(), 1);
        assert_eq!(found[0].id, record.id);
        assert!(store.delete_memory(&record.id).unwrap());
        assert!(store
            .search_memories(Some("proj"), "SQLite", 5)
            .unwrap()
            .is_empty());
    }

    #[test]
    fn embeddings_round_trip_and_semantic_search_filters_model() {
        let store = MemoryStore::in_memory().unwrap();
        let record = store
            .add_memory_with_embedding(
                Some("proj"),
                "decision",
                "Use WAL for durable local state",
                "test",
                0.9,
                &[],
                Some(("embed-small", &[1.0, 0.0, 0.0])),
            )
            .unwrap();
        assert_eq!(store.embedding_count().unwrap(), 1);
        assert_eq!(
            store
                .semantic_search(Some("proj"), &[0.9, 0.1, 0.0], "embed-small", 5, 0.2)
                .unwrap()
                .len(),
            1
        );
        assert!(store
            .semantic_search(Some("proj"), &[0.9, 0.1, 0.0], "other-model", 5, 0.2)
            .unwrap()
            .is_empty());
        assert_eq!(store.list_memories(10).unwrap()[0].id, record.id);
        assert!(store.delete_memory(&record.id).unwrap());
        assert_eq!(store.embedding_count().unwrap(), 0);
    }

    #[test]
    fn ann_index_returns_semantic_neighbours() {
        let store = MemoryStore::in_memory().unwrap().with_ann_config(4, 2);
        let mut expected = String::new();
        for index in 0..40 {
            let angle = index as f32 / 40.0 * std::f32::consts::TAU;
            let vector = [angle.cos(), angle.sin()];
            let content = format!("memory-{index}");
            if index == 17 {
                expected = content.clone();
            }
            store
                .add_memory_with_embedding(
                    Some("ann"),
                    "note",
                    &content,
                    "test",
                    0.9,
                    &[],
                    Some(("embed-small", &vector)),
                )
                .unwrap();
        }
        let angle = 17.0 / 40.0 * std::f32::consts::TAU;
        let results = store
            .semantic_search(
                Some("ann"),
                &[angle.cos(), angle.sin()],
                "embed-small",
                5,
                -1.0,
            )
            .unwrap();
        assert_eq!(results[0].content, expected);
        assert!(!results.is_empty());
    }

    #[test]
    fn runs_round_trip() {
        let store = MemoryStore::in_memory().unwrap();
        let report = RunReport {
            run_id: "run-1".into(),
            session_id: "session-1".into(),
            status: "completed".into(),
            mode: AgentMode::Autonomous,
            task: "task".into(),
            answer: "done".into(),
            model: "m".into(),
            provider: "p".into(),
            usage: Usage::default(),
            iterations: 1,
            tool_calls: 0,
            tool_names: vec![],
            states: vec![],
            plan_id: None,
            warnings: vec![],
            verification: vec![],
            context: ContextReport::default(),
            started_at: Utc::now(),
            finished_at: Utc::now(),
            error: None,
        };
        store.save_run(&report).unwrap();
        assert_eq!(store.get_run("run-1").unwrap().unwrap().answer, "done");
        assert_eq!(store.list_runs(5).unwrap().len(), 1);
    }
}
