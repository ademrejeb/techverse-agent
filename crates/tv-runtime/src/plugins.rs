//! Filesystem plugin manifests.
//!
//! A plugin is a manifest that declares an MCP transport. The existing MCP
//! client owns connection, timeouts and tool namespacing, so a plugin cannot
//! receive broader permissions than an explicitly configured MCP server.
//! Manifests live in `<agent-data>/plugins/<name>/plugin.toml` or
//! `<workspace>/.tv/plugins/<name>/plugin.toml`.

use std::collections::BTreeMap;
use std::path::{Path, PathBuf};
use std::process::Command;

use serde::{Deserialize, Serialize};
use tv_core::config::McpServerConfig;
use tv_core::{TvError, TvResult};

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct PluginManifest {
    pub name: String,
    #[serde(default)]
    pub version: String,
    #[serde(default)]
    pub description: String,
    /// Minimum TechVerse Agent version. Currently informational except for a
    /// malformed value.
    #[serde(default)]
    pub requires_agent: Option<String>,
    #[serde(default = "default_enabled")]
    pub enabled: bool,
    /// stdio command. Mutually exclusive with `url`.
    #[serde(default)]
    pub command: Option<String>,
    #[serde(default)]
    pub args: Vec<String>,
    /// Streamable HTTP endpoint. Mutually exclusive with `command`.
    #[serde(default)]
    pub url: Option<String>,
    #[serde(default)]
    pub headers: BTreeMap<String, String>,
}

fn default_enabled() -> bool {
    true
}

#[derive(Debug, Clone)]
pub struct InstallOptions {
    pub source: Option<PathBuf>,
    pub git: Option<String>,
    pub reference: String,
    pub expected_sha256: Option<String>,
    pub public_key: Option<String>,
    pub force: bool,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct PluginInstallRecord {
    pub kind: String,
    pub source: Option<String>,
    pub git: Option<String>,
    pub reference: String,
    pub public_key: Option<String>,
    pub signed: bool,
    pub installed_at: String,
}

#[derive(Debug, Clone, Serialize)]
pub struct InstalledPlugin {
    pub name: String,
    pub directory: PathBuf,
    pub signed: bool,
}

#[derive(Debug, Clone, Serialize)]
pub struct DiscoveredPlugin {
    pub manifest: PluginManifest,
    pub directory: PathBuf,
}

#[derive(Debug, Clone, Default)]
pub struct PluginRegistry {
    plugins: Vec<DiscoveredPlugin>,
}

impl PluginRegistry {
    pub fn discover(dirs: &[PathBuf]) -> TvResult<Self> {
        let mut plugins: Vec<DiscoveredPlugin> = Vec::new();
        for root in dirs {
            if !root.is_dir() {
                continue;
            }
            let entries = match std::fs::read_dir(root) {
                Ok(entries) => entries,
                Err(_) => continue,
            };
            for entry in entries.flatten() {
                let directory = entry.path();
                if !directory.is_dir() {
                    continue;
                }
                let manifest_path = directory.join("plugin.toml");
                if !manifest_path.is_file() {
                    continue;
                }
                let text = std::fs::read_to_string(&manifest_path)?;
                let manifest: PluginManifest = toml::from_str(&text)?;
                validate(&manifest, &manifest_path)?;
                if plugins
                    .iter()
                    .any(|existing| existing.manifest.name == manifest.name)
                {
                    return Err(TvError::Config(format!(
                        "duplicate plugin `{}` at {}",
                        manifest.name,
                        manifest_path.display()
                    )));
                }
                plugins.push(DiscoveredPlugin {
                    manifest,
                    directory,
                });
            }
        }
        plugins.sort_by(|left, right| left.manifest.name.cmp(&right.manifest.name));
        Ok(Self { plugins })
    }

    pub fn list(&self) -> &[DiscoveredPlugin] {
        &self.plugins
    }

    pub fn is_empty(&self) -> bool {
        self.plugins.is_empty()
    }

    /// Convert enabled manifests into MCP server configs. Existing config keys
    /// win; a plugin can never override an explicitly configured server.
    pub fn mcp_servers(
        &self,
        existing: &BTreeMap<String, McpServerConfig>,
    ) -> Vec<(String, McpServerConfig)> {
        self.plugins
            .iter()
            .filter(|plugin| plugin.manifest.enabled)
            .filter(|plugin| !existing.contains_key(&plugin.manifest.name))
            .map(|plugin| {
                let manifest = &plugin.manifest;
                let server = McpServerConfig {
                    transport: if manifest.command.is_some() {
                        "stdio".into()
                    } else {
                        "http".into()
                    },
                    command: manifest.command.clone(),
                    args: manifest.args.clone(),
                    url: manifest.url.clone(),
                    headers: manifest.headers.clone(),
                    oauth: None,
                    enabled: true,
                };
                (manifest.name.clone(), server)
            })
            .collect()
    }
}

/// Verify a detached Ed25519 signature over the exact `plugin.toml` bytes.
pub fn verify_manifest_signature(
    manifest_bytes: &[u8],
    signature_base64: &str,
    public_key_base64: &str,
) -> TvResult<()> {
    use base64::Engine;
    let key_bytes = base64::engine::general_purpose::STANDARD
        .decode(public_key_base64)
        .map_err(|error| TvError::Config(format!("invalid plugin public key: {error}")))?;
    let key_array: [u8; 32] = key_bytes
        .try_into()
        .map_err(|_| TvError::Config("plugin public key must be 32 bytes".into()))?;
    let key = ed25519_dalek::VerifyingKey::from_bytes(&key_array)
        .map_err(|error| TvError::Config(format!("invalid plugin public key: {error}")))?;
    let signature_bytes = base64::engine::general_purpose::STANDARD
        .decode(signature_base64)
        .map_err(|error| TvError::Config(format!("invalid plugin signature: {error}")))?;
    let signature = ed25519_dalek::Signature::from_slice(&signature_bytes)
        .map_err(|error| TvError::Config(format!("invalid plugin signature: {error}")))?;
    key.verify_strict(manifest_bytes, &signature)
        .map_err(|_| TvError::Config("plugin signature verification failed".into()))
}

/// Install a local plugin directory or a Git repository into `root`.
pub fn install(root: &Path, options: &InstallOptions) -> TvResult<InstalledPlugin> {
    let staging = root.join(format!("installing-{}", uuid::Uuid::new_v4().simple()));
    std::fs::create_dir_all(&staging)?;
    let result = install_inner(root, options, &staging);
    let _ = std::fs::remove_dir_all(&staging);
    result
}

fn install_inner(
    root: &Path,
    options: &InstallOptions,
    staging: &Path,
) -> TvResult<InstalledPlugin> {
    let source_dir = match (&options.source, &options.git) {
        (Some(path), None) => {
            let path = path.canonicalize()?;
            if path.is_file() {
                path.parent().map(Path::to_path_buf).ok_or_else(|| {
                    TvError::Config("plugin source has no parent directory".into())
                })?
            } else {
                path
            }
        }
        (None, Some(url)) => {
            if !(url.starts_with("https://")
                || url.starts_with("http://")
                || url.starts_with("ssh://"))
            {
                return Err(TvError::Config(
                    "plugin git source must be an http(s) or ssh URL".into(),
                ));
            }
            if options.reference.starts_with('-') || options.reference.contains(char::is_whitespace)
            {
                return Err(TvError::Config("invalid git reference".into()));
            }
            let output = Command::new("git")
                .args([
                    "clone",
                    "--depth",
                    "1",
                    "--branch",
                    &options.reference,
                    url,
                    &staging.to_string_lossy(),
                ])
                .output()
                .map_err(|error| TvError::Tool(format!("git unavailable: {error}")))?;
            if !output.status.success() {
                return Err(TvError::Tool(format!(
                    "git clone failed: {}",
                    String::from_utf8_lossy(&output.stderr).trim()
                )));
            }
            staging.to_path_buf()
        }
        (Some(_), Some(_)) => {
            return Err(TvError::Config(
                "choose either a local source or --git, not both".into(),
            ))
        }
        (None, None) => return Err(TvError::Config("no plugin source supplied".into())),
    };
    let manifest_path = source_dir.join("plugin.toml");
    let manifest_bytes = std::fs::read(&manifest_path).map_err(|error| {
        TvError::Config(format!("cannot read {}: {error}", manifest_path.display()))
    })?;
    if let Some(expected) = &options.expected_sha256 {
        let actual = tv_core::util::sha256_hex(&manifest_bytes);
        if !actual.eq_ignore_ascii_case(expected) {
            return Err(TvError::Config(format!(
                "plugin manifest sha256 mismatch: expected {expected}, actual {actual}"
            )));
        }
    }
    let mut signed = false;
    if let Some(public_key) = &options.public_key {
        let signature_path = source_dir.join("plugin.toml.sig");
        let signature = std::fs::read_to_string(&signature_path).map_err(|error| {
            TvError::Config(format!(
                "signed install requires {} ({error})",
                signature_path.display()
            ))
        })?;
        verify_manifest_signature(&manifest_bytes, signature.trim(), public_key)?;
        signed = true;
    }
    let text = String::from_utf8(manifest_bytes.clone())
        .map_err(|_| TvError::Config("plugin.toml must be UTF-8".into()))?;
    let manifest: PluginManifest = toml::from_str(&text)?;
    validate(&manifest, &manifest_path)?;
    let destination = root.join(&manifest.name);
    if destination.exists() && !options.force {
        return Err(TvError::Config(format!(
            "plugin `{}` already exists at {}; pass --force to replace it",
            manifest.name,
            destination.display()
        )));
    }
    copy_plugin_tree(&source_dir, &destination)?;
    if signed {
        std::fs::copy(
            source_dir.join("plugin.toml.sig"),
            destination.join("plugin.toml.sig"),
        )?;
    }
    let record = PluginInstallRecord {
        kind: if options.git.is_some() {
            "git".into()
        } else {
            "local".into()
        },
        source: options
            .source
            .as_ref()
            .map(|path| path.display().to_string()),
        git: options.git.clone(),
        reference: options.reference.clone(),
        public_key: options.public_key.clone(),
        signed,
        installed_at: chrono::Utc::now().to_rfc3339(),
    };
    std::fs::write(
        destination.join(".tv-plugin.json"),
        serde_json::to_string_pretty(&record)?,
    )?;
    Ok(InstalledPlugin {
        name: manifest.name,
        directory: destination,
        signed,
    })
}

fn copy_plugin_tree(source: &Path, destination: &Path) -> TvResult<()> {
    if destination.exists() {
        std::fs::remove_dir_all(destination)?;
    }
    std::fs::create_dir_all(destination)?;
    let mut copied = 0usize;
    let mut total = 0u64;
    for entry in std::fs::read_dir(source)? {
        let entry = entry?;
        let path = entry.path();
        let name = entry.file_name();
        if name == ".git" || name == "target" || name == "node_modules" {
            continue;
        }
        let metadata = std::fs::symlink_metadata(&path)?;
        if metadata.file_type().is_symlink() {
            continue;
        }
        if metadata.is_dir() {
            copy_plugin_tree(&path, &destination.join(&name))?;
            continue;
        }
        if !metadata.is_file() {
            continue;
        }
        copied += 1;
        total = total.saturating_add(metadata.len());
        if copied > 500 || total > 50 * 1024 * 1024 {
            return Err(TvError::Config(
                "plugin exceeds the install limits (500 files / 50 MiB)".into(),
            ));
        }
        std::fs::copy(&path, destination.join(&name))?;
    }
    Ok(())
}

/// Reinstall a plugin from its recorded source. The recorded public key (when
/// the original install was signed) remains pinned.
pub fn update(root: &Path, name: &str) -> TvResult<InstalledPlugin> {
    let directory = root.join(name);
    let text = std::fs::read_to_string(directory.join(".tv-plugin.json")).map_err(|_| {
        TvError::Config(format!(
            "plugin `{name}` has no update metadata; reinstall it from a source"
        ))
    })?;
    let record: PluginInstallRecord = serde_json::from_str(&text)?;
    install(
        root,
        &InstallOptions {
            source: record.source.map(PathBuf::from),
            git: record.git,
            reference: record.reference,
            expected_sha256: None,
            public_key: record.public_key,
            force: true,
        },
    )
}

pub fn remove(root: &Path, name: &str) -> TvResult<PathBuf> {
    if name.is_empty()
        || name.contains('/')
        || name.contains('\\')
        || name.contains("..")
        || name.contains(char::is_whitespace)
    {
        return Err(TvError::Config(format!("invalid plugin name `{name}`")));
    }
    let directory = root.join(name);
    if !directory.is_dir() {
        return Err(TvError::NotFound(format!("plugin `{name}`")));
    }
    std::fs::remove_dir_all(&directory)?;
    Ok(directory)
}

pub fn validate_manifest(manifest: &PluginManifest, path: &Path) -> TvResult<()> {
    validate(manifest, path)
}

fn validate(manifest: &PluginManifest, path: &Path) -> TvResult<()> {
    if manifest.name.trim().is_empty() {
        return Err(TvError::Config(format!(
            "plugin manifest {} has an empty name",
            path.display()
        )));
    }
    if manifest.name.contains(char::is_whitespace) {
        return Err(TvError::Config(format!(
            "plugin name `{}` must not contain whitespace",
            manifest.name
        )));
    }
    if manifest.command.is_some() == manifest.url.is_some() {
        return Err(TvError::Config(format!(
            "plugin `{}` must declare exactly one of command or url",
            manifest.name
        )));
    }
    if manifest
        .command
        .as_deref()
        .is_some_and(|command| command.trim().is_empty())
    {
        return Err(TvError::Config(format!(
            "plugin `{}` has an empty command",
            manifest.name
        )));
    }
    if manifest
        .url
        .as_deref()
        .is_some_and(|url| !(url.starts_with("http://") || url.starts_with("https://")))
    {
        return Err(TvError::Config(format!(
            "plugin `{}` url must be http(s)",
            manifest.name
        )));
    }
    if let Some(requires) = &manifest.requires_agent {
        if requires.trim().is_empty() {
            return Err(TvError::Config(format!(
                "plugin `{}` requires_agent must not be empty",
                manifest.name
            )));
        }
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    fn write_plugin(root: &Path, name: &str, body: &str) {
        let dir = root.join(name);
        std::fs::create_dir_all(&dir).unwrap();
        std::fs::write(dir.join("plugin.toml"), body).unwrap();
    }

    #[test]
    fn discovers_stdio_and_http_plugins() {
        let temp = tempfile::tempdir().unwrap();
        write_plugin(
            temp.path(),
            "git-tools",
            "name = \"git-tools\"\nversion = \"1.0\"\ncommand = \"npx\"\nargs = [\"-y\", \"git-mcp\"]\n",
        );
        write_plugin(
            temp.path(),
            "docs",
            "name = \"docs\"\nurl = \"https://example.com/mcp\"\n",
        );
        let registry = PluginRegistry::discover(&[temp.path().to_path_buf()]).unwrap();
        assert_eq!(registry.list().len(), 2);
        let servers = registry.mcp_servers(&BTreeMap::new());
        assert_eq!(servers.len(), 2);
        assert_eq!(servers[0].1.transport, "http");
        assert_eq!(servers[1].1.transport, "stdio");
    }

    #[test]
    fn rejects_ambiguous_transport_and_duplicates() {
        let temp = tempfile::tempdir().unwrap();
        write_plugin(
            temp.path(),
            "bad",
            "name = \"bad\"\ncommand = \"x\"\nurl = \"https://example.com\"\n",
        );
        assert!(PluginRegistry::discover(&[temp.path().to_path_buf()]).is_err());
        let temp = tempfile::tempdir().unwrap();
        write_plugin(temp.path(), "a", "name = \"dup\"\ncommand = \"x\"\n");
        write_plugin(temp.path(), "b", "name = \"dup\"\ncommand = \"y\"\n");
        assert!(PluginRegistry::discover(&[temp.path().to_path_buf()]).is_err());
    }

    #[test]
    fn installs_and_removes_a_local_plugin() {
        let source = tempfile::tempdir().unwrap();
        let root = tempfile::tempdir().unwrap();
        std::fs::write(
            source.path().join("plugin.toml"),
            "name = \"local\"\ncommand = \"run\"\n",
        )
        .unwrap();
        std::fs::write(source.path().join("README.md"), "docs").unwrap();
        let installed = install(
            root.path(),
            &InstallOptions {
                source: Some(source.path().to_path_buf()),
                git: None,
                reference: "main".into(),
                expected_sha256: None,
                public_key: None,
                force: false,
            },
        )
        .unwrap();
        assert_eq!(installed.name, "local");
        assert!(installed.directory.join("README.md").is_file());
        let registry = PluginRegistry::discover(&[root.path().to_path_buf()]).unwrap();
        assert_eq!(registry.list().len(), 1);
        std::fs::write(
            source.path().join("plugin.toml"),
            "name = \"local\"\ncommand = \"run-v2\"\n",
        )
        .unwrap();
        let updated = update(root.path(), "local").unwrap();
        assert!(updated.directory.join("plugin.toml").is_file());
        let registry = PluginRegistry::discover(&[root.path().to_path_buf()]).unwrap();
        assert_eq!(
            registry.list()[0].manifest.command.as_deref(),
            Some("run-v2")
        );
        remove(root.path(), "local").unwrap();
        assert!(!root.path().join("local").exists());
    }

    #[test]
    fn verifies_signed_manifests_and_rejects_tampering() {
        use base64::Engine;
        use ed25519_dalek::Signer;
        let signing = ed25519_dalek::SigningKey::from_bytes(&[9u8; 32]);
        let public = signing.verifying_key();
        let manifest = b"name = \"signed\"\ncommand = \"run\"\n";
        let signature = signing.sign(manifest);
        let signature_b64 = base64::engine::general_purpose::STANDARD.encode(signature.to_bytes());
        let public_b64 = base64::engine::general_purpose::STANDARD.encode(public.as_bytes());
        verify_manifest_signature(manifest, &signature_b64, &public_b64).unwrap();
        assert!(verify_manifest_signature(b"tampered", &signature_b64, &public_b64).is_err());
    }

    #[test]
    fn explicit_mcp_config_wins_over_a_plugin() {
        let temp = tempfile::tempdir().unwrap();
        write_plugin(temp.path(), "p", "name = \"p\"\ncommand = \"x\"\n");
        let registry = PluginRegistry::discover(&[temp.path().to_path_buf()]).unwrap();
        let mut existing = BTreeMap::new();
        existing.insert("p".to_string(), McpServerConfig::default());
        assert!(registry.mcp_servers(&existing).is_empty());
    }
}
