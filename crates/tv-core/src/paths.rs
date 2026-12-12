use std::path::{Path, PathBuf};

use crate::error::{TvError, TvResult};

#[derive(Debug, Clone)]
pub struct Paths {
    pub home: PathBuf,
    pub config: PathBuf,
    pub data: PathBuf,
    pub cache: PathBuf,
    pub database: PathBuf,
    pub credentials: PathBuf,
    pub skills: PathBuf,
    pub sessions: PathBuf,
    pub recordings: PathBuf,
}

impl Paths {
    pub fn resolve() -> TvResult<Self> {
        if let Ok(home) = std::env::var("TV_HOME") {
            return Ok(Self::for_home(PathBuf::from(home)));
        }
        let dirs = directories::ProjectDirs::from("dev", "techverse", "techverse-agent")
            .ok_or_else(|| {
                TvError::Config("cannot determine a home directory; set TV_HOME".into())
            })?;
        Ok(Self::for_dirs(
            dirs.config_dir(),
            dirs.data_dir(),
            dirs.cache_dir(),
        ))
    }

    pub fn for_home(home: impl Into<PathBuf>) -> Self {
        let home = home.into();
        Self::for_dirs(&home, &home, &home)
    }

    fn for_dirs(config: &Path, data: &Path, cache: &Path) -> Self {
        Self {
            home: data.to_path_buf(),
            config: config.join("config.toml"),
            data: data.to_path_buf(),
            cache: cache.to_path_buf(),
            database: data.join("techverse-agent.db"),
            credentials: config.join("credentials.enc"),
            skills: data.join("skills"),
            sessions: data.join("sessions"),
            recordings: data.join("recordings"),
        }
    }

    pub fn ensure(&self) -> TvResult<()> {
        for dir in [
            &self.data,
            &self.cache,
            &self.skills,
            &self.sessions,
            &self.recordings,
        ] {
            std::fs::create_dir_all(dir)?;
        }
        if let Some(parent) = self.config.parent() {
            std::fs::create_dir_all(parent)?;
        }
        Ok(())
    }

    pub fn project_db(&self, workspace: &Path) -> PathBuf {
        let digest = crate::util::sha256_hex(workspace.to_string_lossy().as_bytes());
        self.data.join(format!("project-{}.db", &digest[..16]))
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn home_override_keeps_paths_together() {
        let temp = tempfile::tempdir().unwrap();
        let paths = Paths::for_home(temp.path());
        assert_eq!(paths.config, temp.path().join("config.toml"));
        assert_eq!(paths.database, temp.path().join("techverse-agent.db"));
        paths.ensure().unwrap();
        assert!(paths.skills.is_dir());
    }
}
