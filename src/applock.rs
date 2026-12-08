use serde::{Deserialize, Serialize};
use sha2::{Digest, Sha256};
use std::collections::hash_map::RandomState;
use std::fs;
use std::hash::BuildHasher;
use std::path::Path;
use std::sync::atomic::{AtomicU64, Ordering};

const PBKDF2_ITERS: u32 = 100_000;
const CORRUPT_SENTINEL: &str = "!corrupt";

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(default)]
pub struct AppLockConfig {
    pub enabled: bool,
    pub password_hash: Option<String>,
    pub lock_on_launch: bool,
    pub lock_on_hide: bool,
    /// Idle auto-lock threshold in seconds (`0` disables idle locking).
    pub idle_secs: u32,
}

impl Default for AppLockConfig {
    fn default() -> Self {
        Self {
            enabled: false,
            password_hash: None,
            lock_on_launch: true,
            lock_on_hide: false,
            idle_secs: 0,
        }
    }
}

impl AppLockConfig {
    /// Lock is only active when both enabled and holding a stored password hash.
    pub fn is_active(&self) -> bool {
        self.enabled && self.password_hash.is_some()
    }

    pub fn should_lock_on_launch(&self) -> bool {
        self.is_active() && self.lock_on_launch
    }

    pub fn should_lock_on_hide(&self) -> bool {
        self.is_active() && self.lock_on_hide
    }

    pub fn should_lock_when_idle(&self, idle_seconds: u64) -> bool {
        self.is_active() && self.idle_secs > 0 && idle_seconds >= u64::from(self.idle_secs)
    }

    /// Loads lock config; fails closed when an existing lock file is corrupt.
    pub fn load_or_default(path: &Path) -> Self {
        match fs::read_to_string(path) {
            Ok(raw) => match serde_json::from_str::<Self>(&raw) {
                Ok(cfg) => cfg,
                Err(e) => {
                    tracing::error!(
                        "Failed to parse AppLock config at {}: {e}; failing closed",
                        path.display()
                    );
                    Self {
                        enabled: true,
                        password_hash: Some(CORRUPT_SENTINEL.to_string()),
                        ..Self::default()
                    }
                }
            },
            Err(e) if e.kind() == std::io::ErrorKind::NotFound => Self::default(),
            Err(e) => {
                tracing::error!(
                    "Failed to read AppLock config at {}: {e}; failing closed",
                    path.display()
                );
                Self {
                    enabled: true,
                    password_hash: Some(CORRUPT_SENTINEL.to_string()),
                    ..Self::default()
                }
            }
        }
    }

    pub fn save_atomic(&self, path: &Path) -> std::io::Result<()> {
        let serialized = serde_json::to_string_pretty(self)
            .map_err(|e| std::io::Error::new(std::io::ErrorKind::InvalidData, e))?;
        crate::model::atomic_write_bytes(path, serialized.as_bytes())
    }
}

/// Removes the lock config file cleanly during a forgot-password reset.
pub fn remove_lock_file(path: &Path) {
    let _ = fs::remove_file(path);
}

pub fn hash_password(password: &str) -> Result<String, String> {
    if password.len() < 4 {
        return Err("Passcode must be at least 4 characters".to_string());
    }
    let salt = generate_salt_16();
    let dk = pbkdf2_hmac_sha256(password.as_bytes(), &salt, PBKDF2_ITERS);
    Ok(format!(
        "pbkdf2_sha256${PBKDF2_ITERS}${}${}",
        hex_encode(&salt),
        hex_encode(&dk)
    ))
}

pub fn verify_password(password: &str, encoded: &str) -> bool {
    let mut parts = encoded.split('$');
    let (Some(alg), Some(iters_str), Some(salt_hex), Some(dk_hex), None) = (
        parts.next(),
        parts.next(),
        parts.next(),
        parts.next(),
        parts.next(),
    ) else {
        return false;
    };
    if alg != "pbkdf2_sha256" {
        return false;
    }
    let Ok(iters) = iters_str.parse::<u32>() else {
        return false;
    };
    if iters == 0 || iters > 1_000_000 {
        return false;
    }
    let (Some(salt), Some(expected)) = (hex_decode(salt_hex), hex_decode(dk_hex)) else {
        return false;
    };
    if expected.len() != 32 {
        return false;
    }
    let derived = pbkdf2_hmac_sha256(password.as_bytes(), &salt, iters);
    ct_eq(&derived, &expected)
}

fn generate_salt_16() -> [u8; 16] {
    static COUNTER: AtomicU64 = AtomicU64::new(1);
    let c = COUNTER.fetch_add(1, Ordering::Relaxed);
    let now = std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map(|d| d.as_nanos())
        .unwrap_or(0);
    let r1 = RandomState::new().hash_one(c);
    let r2 = RandomState::new().hash_one(now);
    let mut hasher = Sha256::new();
    hasher.update(r1.to_le_bytes());
    hasher.update(r2.to_le_bytes());
    hasher.update(c.to_le_bytes());
    hasher.update(now.to_le_bytes());
    hasher.update(std::process::id().to_le_bytes());
    let digest = hasher.finalize();
    let mut out = [0u8; 16];
    out.copy_from_slice(&digest[..16]);
    out
}

fn hmac_sha256(key: &[u8], data: &[u8]) -> [u8; 32] {
    let mut k_block = [0u8; 64];
    if key.len() > 64 {
        let hashed = Sha256::digest(key);
        k_block[..32].copy_from_slice(&hashed);
    } else {
        k_block[..key.len()].copy_from_slice(key);
    }
    let mut ipad = [0x36u8; 64];
    let mut opad = [0x5cu8; 64];
    for i in 0..64 {
        ipad[i] ^= k_block[i];
        opad[i] ^= k_block[i];
    }
    let mut inner = Sha256::new();
    inner.update(ipad);
    inner.update(data);
    let inner_hash = inner.finalize();

    let mut outer = Sha256::new();
    outer.update(opad);
    outer.update(inner_hash);
    let out_hash = outer.finalize();
    let mut out = [0u8; 32];
    out.copy_from_slice(&out_hash);
    out
}

fn pbkdf2_hmac_sha256(password: &[u8], salt: &[u8], iters: u32) -> [u8; 32] {
    let mut block1 = Vec::with_capacity(salt.len() + 4);
    block1.extend_from_slice(salt);
    block1.extend_from_slice(&1u32.to_be_bytes());
    let mut u = hmac_sha256(password, &block1);
    let mut acc = u;
    for _ in 1..iters {
        u = hmac_sha256(password, &u);
        for (a, b) in acc.iter_mut().zip(u.iter()) {
            *a ^= *b;
        }
    }
    acc
}

fn ct_eq(a: &[u8], b: &[u8]) -> bool {
    if a.len() != b.len() {
        return false;
    }
    let mut diff = 0u8;
    for (&x, &y) in a.iter().zip(b.iter()) {
        diff |= x ^ y;
    }
    diff == 0
}

fn hex_encode(bytes: &[u8]) -> String {
    bytes.iter().map(|b| format!("{b:02x}")).collect()
}

fn hex_decode(hex: &str) -> Option<Vec<u8>> {
    if !hex.is_ascii() || hex.len() % 2 != 0 {
        return None;
    }
    let mut out = Vec::with_capacity(hex.len() / 2);
    for i in (0..hex.len()).step_by(2) {
        let byte = u8::from_str_radix(&hex[i..i + 2], 16).ok()?;
        out.push(byte);
    }
    Some(out)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn hash_verify_and_wrong_password() {
        assert!(hash_password("123").is_err());
        let h = hash_password("passcode-99").unwrap();
        assert!(verify_password("passcode-99", &h));
        assert!(!verify_password("wrong", &h));
        assert!(!verify_password("anything", CORRUPT_SENTINEL));
    }

    #[test]
    fn corrupt_lock_file_fails_closed() {
        let dir = std::env::temp_dir().join(format!("wa_lock_test_{}", std::process::id()));
        fs::create_dir_all(&dir).unwrap();
        let file = dir.join("app_lock.json");
        fs::write(&file, "{ not json").unwrap();

        let loaded = AppLockConfig::load_or_default(&file);
        assert!(loaded.is_active());
        assert!(!verify_password("", loaded.password_hash.as_deref().unwrap()));
        let _ = fs::remove_dir_all(&dir);
    }

    #[test]
    fn idle_and_launch_policies() {
        let mut cfg = AppLockConfig::default();
        assert!(!cfg.is_active());
        cfg.enabled = true;
        assert!(!cfg.is_active());
        cfg.password_hash = Some("pbkdf2_sha256$1$00$00".to_string());
        cfg.idle_secs = 60;
        assert!(cfg.should_lock_on_launch());
        assert!(!cfg.should_lock_when_idle(59));
        assert!(cfg.should_lock_when_idle(60));
    }
}
