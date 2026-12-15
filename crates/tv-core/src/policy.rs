use std::path::{Component, Path, PathBuf};

use serde::{Deserialize, Serialize};

use crate::error::{TvError, TvResult};
use crate::models::{PermissionLevel, RiskLevel};

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct WorkspacePolicy {
    pub root: PathBuf,
    pub permission: PermissionLevel,
    pub allow_network: bool,
    pub allowed_commands: Vec<String>,
    pub denied_commands: Vec<String>,
}

impl WorkspacePolicy {
    pub fn new(root: impl Into<PathBuf>, permission: PermissionLevel) -> Self {
        Self {
            root: root.into(),
            permission,
            allow_network: false,
            allowed_commands: vec![
                "cargo",
                "git",
                "echo",
                "pwd",
                "ls",
                "dir",
                "cat",
                "type",
                "head",
                "tail",
                "wc",
                "find",
                "rg",
                "grep",
                "where",
                "which",
                "whoami",
                "date",
                "npm",
                "pnpm",
                "yarn",
                "node",
                "python",
                "python3",
                "pytest",
                "ruff",
                "eslint",
                "tsc",
                "go",
                "dotnet",
                "mvn",
                "gradle",
                "trics",
                "vaulta",
                "tech-debt",
                "replay",
            ]
            .into_iter()
            .map(str::to_string)
            .collect(),
            denied_commands: Vec::new(),
        }
    }

    pub fn ensure_read(&self, path: &Path) -> TvResult<PathBuf> {
        let resolved = resolve_inside(&self.root, path)?;
        if !resolved.exists() {
            return Err(TvError::Policy(format!(
                "path does not exist: {}",
                resolved.display()
            )));
        }
        Ok(resolved)
    }

    pub fn ensure_write(&self, path: &Path) -> TvResult<PathBuf> {
        if self.permission == PermissionLevel::ReadOnly {
            return Err(TvError::Policy("workspace is read-only".into()));
        }
        let resolved = resolve_inside(&self.root, path)?;
        Ok(resolved)
    }

    pub fn check_command(&self, program: &str, args: &[String]) -> TvResult<RiskLevel> {
        let mut components = Path::new(program).components();
        let bare_name =
            matches!(components.next(), Some(Component::Normal(_))) && components.next().is_none();
        if !bare_name {
            return Err(TvError::Policy(format!(
                "command must be a bare executable name, not a path: `{program}`"
            )));
        }
        let name = Path::new(program)
            .file_stem()
            .and_then(|value| value.to_str())
            .unwrap_or(program)
            .to_ascii_lowercase();
        if self
            .denied_commands
            .iter()
            .any(|item| item.eq_ignore_ascii_case(&name))
        {
            return Err(TvError::Policy(format!("command `{name}` is denied")));
        }
        if self.permission == PermissionLevel::ReadOnly {
            return Err(TvError::Policy(
                "workspace is read-only; shell commands are disabled".into(),
            ));
        }
        if !self
            .allowed_commands
            .iter()
            .any(|item| item.eq_ignore_ascii_case(&name))
        {
            return Err(TvError::Policy(format!(
                "command `{name}` is not in allowed_commands"
            )));
        }
        Ok(classify_command(&name, args))
    }
}

pub fn classify_command(program: &str, args: &[String]) -> RiskLevel {
    let joined = format!("{} {}", program, args.join(" ")).to_ascii_lowercase();
    let destructive = [
        "rm -rf",
        "rm -fr",
        "git reset --hard",
        "git clean -f",
        "mkfs",
        "shutdown",
        "reboot",
        "drop database",
        "truncate table",
        "docker system prune",
    ];
    if destructive.iter().any(|needle| joined.contains(needle)) {
        return RiskLevel::Destructive;
    }
    let elevated = [
        "sudo",
        "git push",
        "npm publish",
        "cargo publish",
        "docker rm",
        "kubectl delete",
        "terraform apply",
        "systemctl",
        "chmod 777",
    ];
    if elevated.iter().any(|needle| joined.contains(needle)) {
        return RiskLevel::Elevated;
    }
    if matches!(
        program,
        "cat"
            | "ls"
            | "dir"
            | "grep"
            | "rg"
            | "find"
            | "head"
            | "tail"
            | "wc"
            | "echo"
            | "pwd"
            | "type"
            | "where"
            | "which"
            | "whoami"
            | "date"
            | "git"
            | "cargo"
            | "trics"
            | "vaulta"
    ) {
        RiskLevel::Normal
    } else {
        RiskLevel::Unknown
    }
}

fn resolve_inside(root: &Path, path: &Path) -> TvResult<PathBuf> {
    let root = root
        .canonicalize()
        .map_err(|error| TvError::Policy(format!("workspace root is inaccessible: {error}")))?;
    let candidate = if path.is_absolute() {
        path.to_path_buf()
    } else {
        root.join(path)
    };
    let normalized = normalize_lexically(&candidate);
    if !normalized.starts_with(&root) {
        return Err(TvError::Policy(format!(
            "path escapes workspace: {}",
            path.display()
        )));
    }
    // For existing paths, resolve symlinks and verify the real location.
    if normalized.exists() {
        let real = normalized
            .canonicalize()
            .map_err(|error| TvError::Policy(error.to_string()))?;
        if !real.starts_with(&root) {
            return Err(TvError::Policy(format!(
                "symlink escapes workspace: {}",
                path.display()
            )));
        }
        return Ok(real);
    }
    if let Some(parent) = normalized.parent() {
        if parent.exists() {
            let real = parent
                .canonicalize()
                .map_err(|error| TvError::Policy(error.to_string()))?;
            if !real.starts_with(&root) {
                return Err(TvError::Policy(format!(
                    "parent escapes workspace: {}",
                    path.display()
                )));
            }
        }
    }
    Ok(normalized)
}

fn normalize_lexically(path: &Path) -> PathBuf {
    let mut output = PathBuf::new();
    for component in path.components() {
        match component {
            Component::CurDir => {}
            Component::ParentDir => {
                output.pop();
            }
            other => output.push(other.as_os_str()),
        }
    }
    output
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn path_traversal_is_rejected() {
        let temp = tempfile::tempdir().unwrap();
        let policy = WorkspacePolicy::new(temp.path(), PermissionLevel::WorkspaceWrite);
        assert!(policy.ensure_read(Path::new("../secret")).is_err());
        assert!(policy.ensure_write(Path::new("ok.txt")).is_ok());
    }

    #[test]
    fn destructive_commands_are_classified() {
        assert_eq!(
            classify_command("rm", &["-rf".into(), "src".into()]),
            RiskLevel::Destructive
        );
        assert_eq!(
            classify_command("git", &["status".into()]),
            RiskLevel::Normal
        );
    }

    #[test]
    fn command_paths_are_rejected() {
        let temp = tempfile::tempdir().unwrap();
        let mut policy = WorkspacePolicy::new(temp.path(), PermissionLevel::WorkspaceWrite);
        policy.allowed_commands = vec!["cargo".into(), "node".into()];
        assert!(policy.check_command("cargo", &[]).is_ok());
        assert!(policy.check_command("./cargo", &[]).is_err());
        assert!(policy.check_command("../cargo", &[]).is_err());
        assert!(policy.check_command("/usr/bin/node", &[]).is_err());
        assert!(policy.check_command(r"C:\tmp\cargo.exe", &[]).is_err());
    }
}
