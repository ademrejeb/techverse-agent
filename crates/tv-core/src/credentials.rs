use std::collections::BTreeMap;
use std::path::{Path, PathBuf};

use argon2::Argon2;
use base64::Engine;
use chacha20poly1305::aead::{Aead, KeyInit};
use chacha20poly1305::{XChaCha20Poly1305, XNonce};
use rand::RngCore;
use serde::{Deserialize, Serialize};

use crate::error::{TvError, TvResult};

#[derive(Debug, Serialize, Deserialize)]
struct Envelope {
    version: u32,
    salt: String,
    nonce: String,
    ciphertext: String,
}

#[derive(Debug)]
pub struct CredentialStore {
    path: PathBuf,
    values: BTreeMap<String, String>,
    passphrase: String,
}

impl CredentialStore {
    pub fn open(path: impl Into<PathBuf>, passphrase: impl Into<String>) -> TvResult<Self> {
        let path = path.into();
        let passphrase = passphrase.into();
        if passphrase.trim().is_empty() {
            return Err(TvError::Config(
                "a master passphrase is required for encrypted credentials; set TV_MASTER_KEY or TV_PASSPHRASE".into(),
            ));
        }
        let values = if path.exists() {
            decrypt(&path, &passphrase)?
        } else {
            BTreeMap::new()
        };
        Ok(Self {
            path,
            values,
            passphrase,
        })
    }

    pub fn get(&self, name: &str) -> Option<&str> {
        self.values.get(name).map(String::as_str)
    }

    pub fn names(&self) -> Vec<&str> {
        self.values.keys().map(String::as_str).collect()
    }

    pub fn set(&mut self, name: impl Into<String>, value: impl Into<String>) -> TvResult<()> {
        self.values.insert(name.into(), value.into());
        self.save()
    }

    pub fn remove(&mut self, name: &str) -> TvResult<bool> {
        let removed = self.values.remove(name).is_some();
        if removed {
            self.save()?;
        }
        Ok(removed)
    }

    pub fn save(&self) -> TvResult<()> {
        encrypt(&self.path, &self.passphrase, &self.values)
    }
}

fn encrypt(path: &Path, passphrase: &str, values: &BTreeMap<String, String>) -> TvResult<()> {
    if let Some(parent) = path.parent() {
        std::fs::create_dir_all(parent)?;
    }
    let mut salt = [0u8; 16];
    let mut nonce = [0u8; 24];
    rand::rngs::OsRng.fill_bytes(&mut salt);
    rand::rngs::OsRng.fill_bytes(&mut nonce);
    let key = derive_key(passphrase, &salt)?;
    let cipher = XChaCha20Poly1305::new_from_slice(&key)
        .map_err(|error| TvError::Config(error.to_string()))?;
    let plaintext = serde_json::to_vec(values)?;
    let ciphertext = cipher
        .encrypt(XNonce::from_slice(&nonce), plaintext.as_ref())
        .map_err(|_| TvError::Config("could not encrypt credentials".into()))?;
    let envelope = Envelope {
        version: 1,
        salt: base64::engine::general_purpose::STANDARD.encode(salt),
        nonce: base64::engine::general_purpose::STANDARD.encode(nonce),
        ciphertext: base64::engine::general_purpose::STANDARD.encode(ciphertext),
    };
    let bytes = serde_json::to_vec_pretty(&envelope)?;
    let temp = path.with_extension("tmp");
    std::fs::write(&temp, bytes)?;
    if path.exists() {
        std::fs::remove_file(path)?;
    }
    std::fs::rename(&temp, path)?;
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        let _ = std::fs::set_permissions(path, std::fs::Permissions::from_mode(0o600));
    }
    Ok(())
}

fn decrypt(path: &Path, passphrase: &str) -> TvResult<BTreeMap<String, String>> {
    let bytes = std::fs::read(path)?;
    let envelope: Envelope = serde_json::from_slice(&bytes)?;
    if envelope.version != 1 {
        return Err(TvError::Config(format!(
            "unsupported credential version {}",
            envelope.version
        )));
    }
    let salt = base64::engine::general_purpose::STANDARD
        .decode(envelope.salt)
        .map_err(|error| TvError::Config(error.to_string()))?;
    let nonce = base64::engine::general_purpose::STANDARD
        .decode(envelope.nonce)
        .map_err(|error| TvError::Config(error.to_string()))?;
    let ciphertext = base64::engine::general_purpose::STANDARD
        .decode(envelope.ciphertext)
        .map_err(|error| TvError::Config(error.to_string()))?;
    let key = derive_key(passphrase, &salt)?;
    let cipher = XChaCha20Poly1305::new_from_slice(&key)
        .map_err(|error| TvError::Config(error.to_string()))?;
    if nonce.len() != 24 {
        return Err(TvError::Config("credential nonce must be 24 bytes".into()));
    }
    let plaintext = cipher
        .decrypt(XNonce::from_slice(&nonce), ciphertext.as_ref())
        .map_err(|_| {
            TvError::Config("could not decrypt credentials; check TV_MASTER_KEY".into())
        })?;
    Ok(serde_json::from_slice(&plaintext)?)
}

fn derive_key(passphrase: &str, salt: &[u8]) -> TvResult<[u8; 32]> {
    let mut key = [0u8; 32];
    Argon2::default()
        .hash_password_into(passphrase.as_bytes(), salt, &mut key)
        .map_err(|error| TvError::Config(format!("credential KDF failed: {error}")))?;
    Ok(key)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn credentials_round_trip_and_do_not_store_plaintext() {
        let temp = tempfile::tempdir().unwrap();
        let path = temp.path().join("credentials.enc");
        let mut store = CredentialStore::open(&path, "correct horse battery staple").unwrap();
        store.set("openai", "sk-test-secret").unwrap();
        store.set("anthropic", "sk-ant-test-secret").unwrap();
        let bytes = std::fs::read_to_string(&path).unwrap();
        assert!(!bytes.contains("sk-test-secret"));
        assert!(!bytes.contains("sk-ant-test-secret"));
        let reopened = CredentialStore::open(&path, "correct horse battery staple").unwrap();
        assert_eq!(reopened.get("openai"), Some("sk-test-secret"));
        assert!(CredentialStore::open(&path, "wrong passphrase").is_err());
    }
}
