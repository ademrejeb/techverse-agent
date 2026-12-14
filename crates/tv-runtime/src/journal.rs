//! Workspace file journal used for undo.
//!
//! Mutating tools capture a file before the change and record before/after
//! hashes plus bounded before-content in SQLite. Undo refuses files that
//! changed again after the run and restores the rest atomically.

use std::path::{Path, PathBuf};

use serde::{Deserialize, Serialize};
use tv_core::models::FileChange;
use tv_core::{TvError, TvResult};
use tv_memory::MemoryStore;

use crate::patch;

const MAX_CAPTURE: usize = 2 * 1024 * 1024;

#[derive(Clone)]
pub struct FileJournal {
    memory: MemoryStore,
    run_id: String,
    session_id: String,
}

#[derive(Debug, Clone)]
pub struct CapturedFile {
    pub exists: bool,
    pub bytes: Option<Vec<u8>>,
    pub readable: bool,
}

#[derive(Debug, Clone, Default, Serialize, Deserialize)]
pub struct UndoReport {
    pub run_id: String,
    pub restored: Vec<String>,
    pub removed: Vec<String>,
    pub skipped: Vec<String>,
    pub conflicts: Vec<String>,
}

impl FileJournal {
    pub fn new(
        memory: MemoryStore,
        run_id: impl Into<String>,
        session_id: impl Into<String>,
    ) -> Self {
        Self {
            memory,
            run_id: run_id.into(),
            session_id: session_id.into(),
        }
    }

    pub fn capture(&self, path: &Path) -> CapturedFile {
        match std::fs::symlink_metadata(path) {
            Ok(metadata) if metadata.is_file() => match std::fs::read(path) {
                Ok(bytes) if bytes.len() <= MAX_CAPTURE => CapturedFile {
                    exists: true,
                    bytes: Some(bytes),
                    readable: true,
                },
                Ok(_) => CapturedFile {
                    exists: true,
                    bytes: None,
                    readable: false,
                },
                Err(_) => CapturedFile {
                    exists: true,
                    bytes: None,
                    readable: false,
                },
            },
            Ok(_) => CapturedFile {
                exists: true,
                bytes: None,
                readable: false,
            },
            Err(_) => CapturedFile {
                exists: false,
                bytes: None,
                readable: true,
            },
        }
    }

    /// Record a change after the tool succeeded. `before` came from `capture`.
    pub fn record(&self, path: &Path, kind: &str, before: &CapturedFile) -> TvResult<()> {
        if before.exists && !before.readable {
            return Ok(());
        }
        let after = std::fs::read(path).ok();
        self.memory.record_file_change(
            &self.run_id,
            &self.session_id,
            &path.to_string_lossy(),
            kind,
            before.exists,
            before.bytes.as_deref(),
            after.as_deref(),
        )?;
        Ok(())
    }
}

/// Restore the latest recorded state for every path touched by `run_id`.
/// Files whose current hash differs from the run's `after` hash are conflicts
/// and are left untouched.
pub fn undo_run(memory: &MemoryStore, root: &Path, run_id: &str) -> TvResult<UndoReport> {
    let root = root.canonicalize().unwrap_or_else(|_| root.to_path_buf());
    let changes = memory.list_file_changes(run_id, 10_000)?;
    if changes.is_empty() {
        return Err(TvError::NotFound(format!(
            "no file changes recorded for run `{run_id}`"
        )));
    }
    // Keep only the last change per path, process newest first.
    let mut latest: Vec<FileChange> = Vec::new();
    for change in changes.into_iter().rev() {
        if !latest.iter().any(|existing| existing.path == change.path) {
            latest.push(change);
        }
    }
    let mut report = UndoReport {
        run_id: run_id.to_string(),
        ..Default::default()
    };
    for change in latest {
        let recorded = PathBuf::from(&change.path);
        let path = recorded
            .canonicalize()
            .ok()
            .or_else(|| {
                recorded
                    .parent()
                    .and_then(|parent| parent.canonicalize().ok())
                    .map(|parent| {
                        parent.join(
                            recorded
                                .file_name()
                                .unwrap_or_else(|| std::ffi::OsStr::new("")),
                        )
                    })
            })
            .unwrap_or_else(|| recorded.clone());
        let display = path
            .strip_prefix(&root)
            .unwrap_or(&path)
            .to_string_lossy()
            .to_string();
        if !path.starts_with(&root) {
            report.skipped.push(display);
            continue;
        }
        let current = std::fs::read(&path).ok();
        if let Some(after) = &change.after_sha256 {
            let current_hash = current.as_deref().map(patch::sha256_hex);
            if current_hash.as_deref() != Some(after.as_str()) {
                report.conflicts.push(display);
                continue;
            }
        } else if path.exists() {
            // The run deleted the file; current presence is a conflict.
            report.conflicts.push(display);
            continue;
        }
        if change.before_exists {
            let Some(bytes) = memory.file_change_content(&change.id)? else {
                report.skipped.push(display);
                continue;
            };
            if let Some(parent) = path.parent() {
                std::fs::create_dir_all(parent)?;
            }
            patch::atomic_write_bytes(&path, &bytes, None)?;
            report.restored.push(display);
        } else if path.exists() {
            std::fs::remove_file(&path)?;
            report.removed.push(display);
        }
    }
    Ok(report)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn records_and_undoes_writes_and_creations() {
        let memory = MemoryStore::in_memory().unwrap();
        let temp = tempfile::tempdir().unwrap();
        let journal = FileJournal::new(memory.clone(), "run-1", "session-1");
        let existing = temp.path().join("a.txt");
        std::fs::write(&existing, "old").unwrap();
        let before = journal.capture(&existing);
        std::fs::write(&existing, "new").unwrap();
        journal.record(&existing, "write", &before).unwrap();

        let created = temp.path().join("b.txt");
        let before = journal.capture(&created);
        std::fs::write(&created, "created").unwrap();
        journal.record(&created, "write", &before).unwrap();

        assert_eq!(memory.list_file_changes("run-1", 10).unwrap().len(), 2);
        assert_eq!(
            memory.latest_undoable_run(None).unwrap().as_deref(),
            Some("run-1")
        );
        let report = undo_run(&memory, temp.path(), "run-1").unwrap();
        assert_eq!(report.restored, vec!["a.txt"]);
        assert_eq!(report.removed, vec!["b.txt"]);
        assert_eq!(std::fs::read_to_string(&existing).unwrap(), "old");
        assert!(!created.exists());
    }

    #[test]
    fn refuses_files_that_changed_after_the_run() {
        let memory = MemoryStore::in_memory().unwrap();
        let temp = tempfile::tempdir().unwrap();
        let journal = FileJournal::new(memory.clone(), "run-2", "session-2");
        let path = temp.path().join("a.txt");
        std::fs::write(&path, "old").unwrap();
        let before = journal.capture(&path);
        std::fs::write(&path, "run-write").unwrap();
        journal.record(&path, "write", &before).unwrap();
        std::fs::write(&path, "user-edit-after-run").unwrap();
        let report = undo_run(&memory, temp.path(), "run-2").unwrap();
        assert_eq!(report.conflicts, vec!["a.txt"]);
        assert_eq!(
            std::fs::read_to_string(&path).unwrap(),
            "user-edit-after-run"
        );
    }
}
