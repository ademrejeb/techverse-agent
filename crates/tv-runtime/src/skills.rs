use std::path::{Path, PathBuf};

use serde::{Deserialize, Serialize};
use tv_core::{TvError, TvResult};

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct Skill {
    pub name: String,
    pub description: String,
    pub body: String,
    pub path: PathBuf,
    #[serde(default)]
    pub tags: Vec<String>,
    pub source: String,
}

#[derive(Debug, Clone, serde::Serialize, serde::Deserialize)]
struct SkillSource {
    kind: String,
    url: String,
    #[serde(default)]
    reference: String,
}

const SOURCE_FILE: &str = ".tv-skill-source.json";

#[derive(Debug, Clone, serde::Serialize, serde::Deserialize)]
pub struct RegistryEntry {
    pub name: String,
    pub description: String,
    pub git: String,
    #[serde(default)]
    pub reference: String,
    /// SHA-256 of the installed SKILL.md.
    #[serde(default)]
    pub sha256: Option<String>,
    /// Base64 Ed25519 signature over `name + "\n" + sha256 + "\n"`.
    #[serde(default)]
    pub signature: Option<String>,
}

#[derive(Debug, Clone, serde::Serialize, serde::Deserialize)]
pub struct SkillRegistryIndex {
    #[serde(default)]
    pub skills: Vec<RegistryEntry>,
    /// Base64 Ed25519 public key. Pin it out-of-band for authenticity.
    #[serde(default)]
    pub public_key: Option<String>,
}

impl SkillRegistryIndex {
    pub fn verify_entry(
        &self,
        entry: &RegistryEntry,
        sha256: &str,
        public_key_override: Option<&str>,
    ) -> TvResult<()> {
        let public_key = public_key_override
            .or(self.public_key.as_deref())
            .or(entry.signature.as_ref().map(|_| ""))
            .filter(|key| !key.is_empty());
        let Some(public_key) = public_key else {
            if entry.signature.is_some() {
                return Err(TvError::Config(
                    "registry entry has a signature but no public key; pass --public-key".into(),
                ));
            }
            return Ok(());
        };
        let signature = entry.signature.as_deref().ok_or_else(|| {
            TvError::Config("registry public key is configured but entry has no signature".into())
        })?;
        use base64::Engine;
        let key_bytes = base64::engine::general_purpose::STANDARD
            .decode(public_key)
            .map_err(|error| TvError::Config(format!("invalid skill public key: {error}")))?;
        let signature_bytes = base64::engine::general_purpose::STANDARD
            .decode(signature)
            .map_err(|error| TvError::Config(format!("invalid skill signature: {error}")))?;
        let key_array: [u8; 32] = key_bytes
            .try_into()
            .map_err(|_| TvError::Config("skill public key must be 32 bytes".into()))?;
        let signature = ed25519_dalek::Signature::from_slice(&signature_bytes)
            .map_err(|error| TvError::Config(format!("invalid skill signature: {error}")))?;
        let key = ed25519_dalek::VerifyingKey::from_bytes(&key_array)
            .map_err(|error| TvError::Config(format!("invalid skill public key: {error}")))?;
        let payload = format!("{}\n{}\n", entry.name, sha256);
        key.verify_strict(payload.as_bytes(), &signature)
            .map_err(|_| TvError::Config("skill signature verification failed".into()))
    }
}

pub async fn fetch_registry(url: &str) -> TvResult<SkillRegistryIndex> {
    let client = reqwest::Client::builder()
        .timeout(std::time::Duration::from_secs(20))
        .build()
        .map_err(|error| TvError::Config(error.to_string()))?;
    let response = client
        .get(url)
        .header("accept", "application/json")
        .send()
        .await
        .map_err(|error| TvError::Integration(format!("skill registry unavailable: {error}")))?;
    let status = response.status();
    let text = response
        .text()
        .await
        .map_err(|error| TvError::Integration(error.to_string()))?;
    if !status.is_success() {
        return Err(TvError::Integration(format!(
            "skill registry returned HTTP {}: {}",
            status.as_u16(),
            tv_core::util::truncate_chars(&text, 400)
        )));
    }
    serde_json::from_str(&text)
        .map_err(|error| TvError::Integration(format!("invalid skill registry JSON: {error}")))
}

#[derive(Debug, Clone, Default)]
pub struct SkillRegistry {
    skills: Vec<Skill>,
}

impl SkillRegistry {
    pub fn new(skills: Vec<Skill>) -> Self {
        Self { skills }
    }

    pub fn load_dirs(dirs: &[PathBuf]) -> TvResult<Self> {
        let mut skills: std::collections::BTreeMap<String, Skill> =
            std::collections::BTreeMap::new();
        for dir in dirs {
            if !dir.exists() {
                continue;
            }
            for entry in std::fs::read_dir(dir)? {
                let entry = entry?;
                let path = entry.path();
                let skill = if path.is_dir() {
                    let skill_file = path.join("SKILL.md");
                    if skill_file.exists() {
                        Some(parse_skill(&skill_file, "local")?)
                    } else {
                        None
                    }
                } else if path.extension().and_then(|value| value.to_str()) == Some("md") {
                    Some(parse_skill(&path, "local")?)
                } else {
                    None
                };
                if let Some(skill) = skill {
                    // Later roots win when the same skill exists in the user
                    // directory, the workspace and an ancestor `.agent/skills`.
                    skills.insert(skill.name.clone(), skill);
                }
            }
        }
        Ok(Self {
            skills: skills.into_values().collect(),
        })
    }

    pub fn list(&self) -> &[Skill] {
        &self.skills
    }

    pub fn get(&self, name: &str) -> Option<&Skill> {
        self.skills
            .iter()
            .find(|skill| skill.name.eq_ignore_ascii_case(name))
    }

    pub fn descriptions(&self, allowed: &[String]) -> Vec<&Skill> {
        if allowed.is_empty() {
            self.skills.iter().collect()
        } else {
            self.skills
                .iter()
                .filter(|skill| {
                    allowed
                        .iter()
                        .any(|name| name.eq_ignore_ascii_case(&skill.name))
                })
                .collect()
        }
    }

    /// Choose a small number of full skill bodies by keyword overlap. Everything
    /// else stays available through the `load_skill` tool.
    pub fn active(&self, allowed: &[String], task: &str, limit: usize) -> Vec<&Skill> {
        let lower = task.to_ascii_lowercase();
        let mut candidates: Vec<(&Skill, usize)> = self
            .descriptions(allowed)
            .into_iter()
            .map(|skill| {
                let mut score = 0usize;
                for term in skill
                    .name
                    .split(['-', '_', ' '])
                    .chain(skill.tags.iter().map(String::as_str))
                {
                    if term.len() > 2 && lower.contains(&term.to_ascii_lowercase()) {
                        score += 2;
                    }
                }
                for word in skill.description.split_whitespace() {
                    let word = word
                        .trim_matches(|ch: char| !ch.is_alphanumeric())
                        .to_ascii_lowercase();
                    if word.len() > 4 && lower.contains(&word) {
                        score += 1;
                    }
                }
                (skill, score)
            })
            .collect();
        candidates.retain(|(_, score)| *score > 0);
        candidates.sort_by_key(|b| std::cmp::Reverse(b.1));
        candidates
            .into_iter()
            .take(limit)
            .map(|(skill, _)| skill)
            .collect()
    }

    pub fn install_local(&mut self, source: &Path, destination: &Path) -> TvResult<Skill> {
        let (skill_file, source_dir) = if source.is_dir() {
            (source.join("SKILL.md"), Some(source))
        } else {
            (source.to_path_buf(), None)
        };
        let skill = parse_skill(&skill_file, "installed")?;
        let target_dir = destination.join(&skill.name);
        if let Some(source_dir) = source_dir {
            copy_dir(source_dir, &target_dir)?;
        } else {
            std::fs::create_dir_all(&target_dir)?;
            std::fs::copy(&skill_file, target_dir.join("SKILL.md"))?;
        }
        let target = target_dir.join("SKILL.md");
        let installed = Skill {
            path: target,
            source: format!("local:{}", source.display()),
            ..skill
        };
        self.upsert(installed.clone());
        Ok(installed)
    }

    pub fn install_git(
        &mut self,
        url: &str,
        reference: &str,
        destination: &Path,
    ) -> TvResult<Vec<Skill>> {
        let temp = std::env::temp_dir().join(format!("tv-skill-{}", uuid::Uuid::new_v4()));
        let mut clone = std::process::Command::new("git");
        clone.arg("clone").arg("--depth").arg("1");
        if !reference.trim().is_empty() {
            clone.arg("--branch").arg(reference);
        }
        clone.arg(url).arg(&temp);
        let output = clone
            .output()
            .map_err(|error| TvError::Config(format!("cannot run git: {error}")))?;
        if !output.status.success() {
            let _ = std::fs::remove_dir_all(&temp);
            return Err(TvError::Config(format!(
                "git clone failed: {}",
                String::from_utf8_lossy(&output.stderr)
            )));
        }
        let skill_files = find_skill_files(&temp)?;
        if skill_files.is_empty() {
            let _ = std::fs::remove_dir_all(&temp);
            return Err(TvError::Config(format!("no SKILL.md found in {url}")));
        }
        let mut installed = Vec::new();
        for skill_file in skill_files {
            if let Some(parent) = skill_file.parent() {
                let mut skill = self.install_local(parent, destination)?;
                let source = SkillSource {
                    kind: "git".into(),
                    url: url.into(),
                    reference: reference.into(),
                };
                let installed_dir = destination.join(&skill.name);
                std::fs::create_dir_all(&installed_dir)?;
                std::fs::write(
                    installed_dir.join(SOURCE_FILE),
                    serde_json::to_vec_pretty(&source)?,
                )?;
                skill.source = format!("git:{url}@{reference}");
                self.upsert(skill.clone());
                installed.push(skill);
            }
        }
        let _ = std::fs::remove_dir_all(&temp);
        Ok(installed)
    }

    pub fn update_git(&mut self, name: &str, destination: &Path) -> TvResult<Skill> {
        let existing = self
            .get(name)
            .cloned()
            .ok_or_else(|| TvError::NotFound(format!("skill `{name}`")))?;
        let metadata_path = existing
            .path
            .parent()
            .map(|parent| parent.join(SOURCE_FILE))
            .ok_or_else(|| TvError::Config(format!("skill `{name}` has no source directory")))?;
        let source: SkillSource = serde_json::from_slice(&std::fs::read(&metadata_path)?)
            .map_err(|error| TvError::Config(format!("invalid skill provenance: {error}")))?;
        if source.kind != "git" {
            return Err(TvError::Config(format!(
                "skill `{name}` was not installed from git"
            )));
        }
        let installed = self.install_git(&source.url, &source.reference, destination)?;
        installed
            .into_iter()
            .find(|skill| skill.name == name)
            .ok_or_else(|| {
                TvError::NotFound(format!("skill `{name}` no longer exists in {}", source.url))
            })
    }

    fn upsert(&mut self, skill: Skill) {
        if let Some(existing) = self.skills.iter_mut().find(|item| item.name == skill.name) {
            *existing = skill;
        } else {
            self.skills.push(skill);
        }
        self.skills.sort_by(|a, b| a.name.cmp(&b.name));
    }

    pub fn verify_skill_sha256(&self, name: &str, expected: &str) -> TvResult<bool> {
        let skill = self
            .get(name)
            .ok_or_else(|| TvError::NotFound(format!("skill `{name}`")))?;
        let actual = crate::tools::sha256_hex(&std::fs::read(&skill.path)?);
        Ok(actual.eq_ignore_ascii_case(expected))
    }

    pub fn remove(&mut self, name: &str) -> TvResult<bool> {
        let Some(index) = self.skills.iter().position(|skill| skill.name == name) else {
            return Ok(false);
        };
        let skill = self.skills.remove(index);
        if skill.path.exists() {
            if skill.path.file_name().and_then(|value| value.to_str()) == Some("SKILL.md") {
                if let Some(parent) = skill.path.parent() {
                    let _ = std::fs::remove_dir_all(parent);
                }
            } else {
                let _ = std::fs::remove_file(&skill.path);
            }
        }
        Ok(true)
    }
}

fn copy_dir(source: &Path, target: &Path) -> TvResult<()> {
    std::fs::create_dir_all(target)?;
    for entry in std::fs::read_dir(source)? {
        let entry = entry?;
        let name = entry.file_name();
        if name.to_string_lossy() == ".git" {
            continue;
        }
        let from = entry.path();
        let to = target.join(&name);
        if entry.file_type()?.is_dir() {
            copy_dir(&from, &to)?;
        } else {
            std::fs::copy(&from, &to)?;
        }
    }
    Ok(())
}

fn find_skill_files(root: &Path) -> TvResult<Vec<PathBuf>> {
    let mut found = Vec::new();
    fn walk(dir: &Path, found: &mut Vec<PathBuf>) -> TvResult<()> {
        for entry in std::fs::read_dir(dir)? {
            let entry = entry?;
            let path = entry.path();
            if entry.file_type()?.is_dir() {
                if entry.file_name().to_string_lossy() != ".git" {
                    walk(&path, found)?;
                }
            } else if entry.file_name().to_string_lossy() == "SKILL.md" {
                found.push(path);
            }
        }
        Ok(())
    }
    if root.join("SKILL.md").is_file() {
        found.push(root.join("SKILL.md"));
    } else {
        walk(root, &mut found)?;
    }
    Ok(found)
}

/// Skill roots for a workspace: user-installed skills, workspace-local skills
/// (`.tv/skills`, `.agent/skills`, `skills`) and shared `.agent/skills` roots
/// in nearby ancestors. This makes ninja-level shared skills such as ponytail
/// and context-sync visible without copying them into every project.
pub fn workspace_skill_dirs(paths: &tv_core::Paths, workspace: &Path) -> Vec<PathBuf> {
    let mut dirs = vec![
        paths.skills.clone(),
        workspace.join(".tv").join("skills"),
        workspace.join(".agent").join("skills"),
        workspace.join("skills"),
    ];
    for ancestor in workspace.ancestors().skip(1).take(6) {
        dirs.push(ancestor.join(".agent").join("skills"));
        dirs.push(ancestor.join(".omp").join("skills"));
    }
    dirs.dedup();
    dirs
}

pub fn parse_skill(path: &Path, source: &str) -> TvResult<Skill> {
    let text = std::fs::read_to_string(path)?;
    let mut name = path
        .parent()
        .and_then(Path::file_name)
        .and_then(|value| value.to_str())
        .unwrap_or("skill")
        .to_string();
    let mut description = String::new();
    let mut tags = Vec::new();
    let mut body = text.trim().to_string();
    if let Some(after_open) = text.strip_prefix("---") {
        if let Some(end) = after_open.find("\n---") {
            let header = &after_open[..end];
            body = after_open[end + 4..].trim().to_string();
            let lines: Vec<&str> = header.lines().collect();
            let mut index = 0;
            while index < lines.len() {
                let line = lines[index];
                let Some((key, raw_value)) = line.split_once(':') else {
                    index += 1;
                    continue;
                };
                let key = key.trim();
                let raw = raw_value.trim();
                if matches!(raw, ">" | "|" | ">-" | "|-") {
                    let mut parts = Vec::new();
                    index += 1;
                    while index < lines.len()
                        && (lines[index].starts_with(' ')
                            || lines[index].starts_with('\t')
                            || lines[index].trim().is_empty())
                    {
                        let part = lines[index].trim();
                        if !part.is_empty() {
                            parts.push(part);
                        }
                        index += 1;
                    }
                    let value = if raw.starts_with('|') {
                        parts.join("\n")
                    } else {
                        parts.join(" ")
                    };
                    match key {
                        "description" => description = value,
                        "name" => name = value,
                        _ => {}
                    }
                    continue;
                }
                let value = raw.trim_matches('"').trim_matches('\'');
                match key {
                    "name" => name = value.to_string(),
                    "description" => description = value.to_string(),
                    "tags" => {
                        tags = value
                            .trim_matches(['[', ']'])
                            .split(',')
                            .map(|tag| tag.trim().trim_matches('"').trim_matches('\'').to_string())
                            .filter(|tag| !tag.is_empty())
                            .collect()
                    }
                    _ => {}
                }
                index += 1;
            }
        }
    }
    if name.trim().is_empty() {
        return Err(TvError::Config(format!(
            "skill {} has no name",
            path.display()
        )));
    }
    if description.trim().is_empty() {
        description = body
            .lines()
            .find(|line| !line.trim().is_empty())
            .unwrap_or("")
            .trim()
            .to_string();
    }
    if body.trim().is_empty() {
        return Err(TvError::Config(format!(
            "skill {} is empty",
            path.display()
        )));
    }
    Ok(Skill {
        name,
        description,
        body,
        path: path.to_path_buf(),
        tags,
        source: source.into(),
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn parses_frontmatter_and_selects_active_skill() {
        let temp = tempfile::tempdir().unwrap();
        let path = temp.path().join("SKILL.md");
        std::fs::write(&path, "---\nname: rust-testing\ndescription: Test Rust code with cargo test\ntags: [rust, testing]\n---\n\nRun focused tests first.\n").unwrap();
        let skill = parse_skill(&path, "test").unwrap();
        assert_eq!(skill.name, "rust-testing");
        assert_eq!(skill.tags, vec!["rust", "testing"]);
        let registry = SkillRegistry::new(vec![skill]);
        assert_eq!(registry.active(&[], "fix the rust test", 1).len(), 1);
        assert_eq!(registry.active(&[], "write documentation", 1).len(), 0);
    }

    #[test]
    fn git_install_and_update_use_recorded_provenance() {
        if std::process::Command::new("git")
            .arg("--version")
            .output()
            .is_err()
        {
            return;
        }
        let temp = tempfile::tempdir().unwrap();
        let source = temp.path().join("repo");
        std::fs::create_dir_all(&source).unwrap();
        std::fs::write(
            source.join("SKILL.md"),
            "---\nname: git-skill\ndescription: git test\n---\n\nBody.\n",
        )
        .unwrap();
        let git = |args: &[&str]| {
            std::process::Command::new("git")
                .args(args)
                .current_dir(&source)
                .output()
                .unwrap()
        };
        assert!(git(&["init", "-b", "main"]).status.success());
        assert!(git(&["add", "."]).status.success());
        assert!(git(&[
            "-c",
            "user.email=test@example.com",
            "-c",
            "user.name=Test",
            "commit",
            "-m",
            "skill"
        ])
        .status
        .success());
        let mut registry = SkillRegistry::default();
        let installed = registry
            .install_git(
                source.to_string_lossy().as_ref(),
                "main",
                &temp.path().join("installed"),
            )
            .unwrap();
        assert_eq!(installed[0].name, "git-skill");
        assert!(installed[0]
            .path
            .parent()
            .unwrap()
            .join(".tv-skill-source.json")
            .exists());
        let updated = registry
            .update_git("git-skill", &temp.path().join("installed"))
            .unwrap();
        assert_eq!(updated.name, "git-skill");
    }

    #[test]
    fn registry_signature_verifies_pinned_payload() {
        use base64::Engine;
        use ed25519_dalek::Signer;
        let signing = ed25519_dalek::SigningKey::from_bytes(&[7u8; 32]);
        let public = signing.verifying_key();
        let entry = RegistryEntry {
            name: "signed".into(),
            description: "signed skill".into(),
            git: "https://example.invalid/signed".into(),
            reference: "main".into(),
            sha256: Some("abc".into()),
            signature: None,
        };
        let payload = "signed\nabc\n";
        let signature = signing.sign(payload.as_bytes());
        let entry = RegistryEntry {
            signature: Some(base64::engine::general_purpose::STANDARD.encode(signature.to_bytes())),
            ..entry
        };
        let index = SkillRegistryIndex {
            skills: vec![entry.clone()],
            public_key: Some(base64::engine::general_purpose::STANDARD.encode(public.as_bytes())),
        };
        index.verify_entry(&entry, "abc", None).unwrap();
        let mut tampered = entry;
        tampered.name = "evil".into();
        assert!(index.verify_entry(&tampered, "abc", None).is_err());
    }

    #[tokio::test]
    async fn registry_manifest_can_be_fetched() {
        use axum::{routing::get, Json, Router};
        let app = Router::new().route(
            "/registry.json",
            get(|| async {
                Json(serde_json::json!({
                    "skills": [{
                        "name": "remote-skill",
                        "description": "remote test",
                        "git": "https://example.invalid/repo",
                        "reference": "main",
                        "sha256": "00"
                    }]
                }))
            }),
        );
        let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        let addr = listener.local_addr().unwrap();
        tokio::spawn(async move { axum::serve(listener, app).await.unwrap() });
        let index = fetch_registry(&format!("http://{addr}/registry.json"))
            .await
            .unwrap();
        assert_eq!(index.skills[0].name, "remote-skill");
        assert_eq!(index.skills[0].sha256.as_deref(), Some("00"));
    }

    #[test]
    fn registry_manifest_parses() {
        let index: SkillRegistryIndex = serde_json::from_str(
            r#"{"skills":[{"name":"a","description":"d","git":"https://example/a","reference":"main","sha256":"aa"}]}"#,
        )
        .unwrap();
        assert_eq!(index.skills[0].name, "a");
    }

    #[test]
    fn local_install_copies_reference_files() {
        let temp = tempfile::tempdir().unwrap();
        let source = temp.path().join("source");
        std::fs::create_dir_all(source.join("references")).unwrap();
        std::fs::write(
            source.join("SKILL.md"),
            "---\nname: copy-test\ndescription: test\n---\n\nBody.\n",
        )
        .unwrap();
        std::fs::write(source.join("references/guide.md"), "reference").unwrap();
        let destination = temp.path().join("installed");
        let mut registry = SkillRegistry::default();
        let skill = registry.install_local(&source, &destination).unwrap();
        assert!(skill.path.exists());
        assert!(destination.join("copy-test/references/guide.md").exists());
        assert_eq!(registry.list().len(), 1);
    }
}
