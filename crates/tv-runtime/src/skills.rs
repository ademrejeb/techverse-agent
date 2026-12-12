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

#[derive(Debug, Clone, Default)]
pub struct SkillRegistry {
    skills: Vec<Skill>,
}

impl SkillRegistry {
    pub fn new(skills: Vec<Skill>) -> Self {
        Self { skills }
    }

    pub fn load_dirs(dirs: &[PathBuf]) -> TvResult<Self> {
        let mut skills = Vec::new();
        for dir in dirs {
            if !dir.exists() {
                continue;
            }
            for entry in std::fs::read_dir(dir)? {
                let entry = entry?;
                let path = entry.path();
                if path.is_dir() {
                    let skill_file = path.join("SKILL.md");
                    if skill_file.exists() {
                        skills.push(parse_skill(&skill_file, "local")?);
                    }
                } else if path.extension().and_then(|value| value.to_str()) == Some("md") {
                    skills.push(parse_skill(&path, "local")?);
                }
            }
        }
        skills.sort_by(|a, b| a.name.cmp(&b.name));
        Ok(Self { skills })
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
        let skill_file = if source.is_dir() {
            source.join("SKILL.md")
        } else {
            source.to_path_buf()
        };
        let skill = parse_skill(&skill_file, "installed")?;
        let target_dir = destination.join(&skill.name);
        std::fs::create_dir_all(&target_dir)?;
        let target = target_dir.join("SKILL.md");
        std::fs::copy(&skill_file, &target)?;
        let installed = Skill {
            path: target,
            source: "installed".into(),
            ..skill
        };
        if let Some(existing) = self
            .skills
            .iter_mut()
            .find(|item| item.name == installed.name)
        {
            *existing = installed.clone();
        } else {
            self.skills.push(installed.clone());
        }
        self.skills.sort_by(|a, b| a.name.cmp(&b.name));
        Ok(installed)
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
            for line in header.lines() {
                let Some((key, value)) = line.split_once(':') else {
                    continue;
                };
                let value = value.trim().trim_matches('"').trim_matches('\'');
                match key.trim() {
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
}
