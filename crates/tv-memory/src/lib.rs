//! Local persistence for memory, execution records and resumable sessions.
//! SQLite is the only store; nothing here requires a daemon or a network.

use std::path::Path;
use std::sync::{Arc, Mutex};

use chrono::{DateTime, Utc};
use rusqlite::{params, Connection, OptionalExtension};
use uuid::Uuid;

use tv_core::events::EventEnvelope;
use tv_core::models::{MemoryRecord, RunReport, SessionState};
use tv_core::{TvError, TvResult};

#[derive(Clone)]
pub struct MemoryStore {
    conn: Arc<Mutex<Connection>>,
}

impl MemoryStore {
    pub fn open(path: &Path) -> TvResult<Self> {
        if let Some(parent) = path.parent() {
            std::fs::create_dir_all(parent)?;
        }
        let conn = Connection::open(path).map_err(storage)?;
        Self::initialize(conn)
    }

    pub fn in_memory() -> TvResult<Self> {
        Self::initialize(Connection::open_in_memory().map_err(storage)?)
    }

    fn initialize(conn: Connection) -> TvResult<Self> {
        conn.execute_batch(
            r#"
            PRAGMA journal_mode = WAL;
            PRAGMA foreign_keys = ON;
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
            "#,
        )
        .map_err(storage)?;
        Ok(Self {
            conn: Arc::new(Mutex::new(conn)),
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
        Ok(record)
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

    pub fn delete_memory(&self, id: &str) -> TvResult<bool> {
        let conn = self.conn.lock().map_err(lock_error)?;
        let removed = conn
            .execute("DELETE FROM memories WHERE id = ?1", params![id])
            .map_err(storage)?
            > 0;
        conn.execute("DELETE FROM memory_fts WHERE id = ?1", params![id])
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
            .prepare("SELECT state_json FROM sessions ORDER BY updated_at DESC LIMIT ?1")
            .map_err(storage)?;
        let rows = statement
            .query_map(params![limit.max(1) as i64], |row| row.get::<_, String>(0))
            .map_err(storage)?;
        let mut sessions = Vec::new();
        for row in rows {
            let text = row.map_err(storage)?;
            sessions.push(serde_json::from_str(&text)?);
        }
        Ok(sessions)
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
