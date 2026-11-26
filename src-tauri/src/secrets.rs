//! Connection passwords: an encrypted vault file (`vault.json` in the config folder) locked by a
//! master password, plus an in-memory copy for the running session so the metadata connection
//! and the AI agent connection can log in without asking again.
//!
//! - Key: PBKDF2-HMAC-SHA256(master, salt, 600k) → 32 bytes, kept only in memory while unlocked.
//! - Each password: AES-256-GCM with a random nonce, the connection id as associated data
//!   (an entry copied under another id does not decrypt).
//! - `check`: a known plaintext encrypted with the key, to tell a wrong master password apart.
//!
//! The master password and the key are never written anywhere. Forgetting the master password
//! means the saved passwords are lost (reset the vault and enter them again).
//! Passwords never go to logs, errors or config files in plain text.
//!
//! The OS credential store is only read once, when the user asks to import passwords saved by
//! older versions.

use std::collections::{BTreeMap, HashMap};
use std::num::NonZeroU32;
use std::path::{Path, PathBuf};
use std::sync::Mutex;

use ring::aead::{AES_256_GCM, Aad, LessSafeKey, NONCE_LEN, Nonce, UnboundKey};
use ring::rand::{SecureRandom, SystemRandom};
use serde::{Deserialize, Serialize};

use crate::error::AppError;

const KEYCHAIN_SERVICE: &str = "sqltree";
const ITERATIONS: u32 = 600_000;
const CHECK_TEXT: &[u8] = b"sqltree-vault-v1";
const CHECK_AAD: &[u8] = b"#check";
/// Shortest master password accepted when creating / changing it.
pub const MIN_MASTER_LEN: usize = 8;

#[derive(Debug, Clone, Serialize, Deserialize)]
struct VaultFile {
    version: u32,
    kdf: String,
    iterations: u32,
    salt: String,
    check: String,
    /// connection id → hex(nonce || ciphertext+tag)
    #[serde(default)]
    entries: BTreeMap<String, String>,
}

#[derive(Default)]
struct Vault {
    path: Option<PathBuf>,
    key: Option<[u8; 32]>,
}

#[derive(Debug, Clone, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct VaultStatus {
    /// A vault file exists (a master password was set).
    pub exists: bool,
    pub unlocked: bool,
    /// Saved passwords in the vault.
    pub count: usize,
}

#[derive(Default)]
pub struct Secrets {
    session: Mutex<HashMap<String, String>>,
    vault: Mutex<Vault>,
}

impl std::fmt::Debug for Secrets {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str("Secrets(..)")
    }
}

fn hex(b: &[u8]) -> String {
    const H: &[u8; 16] = b"0123456789abcdef";
    let mut s = String::with_capacity(b.len() * 2);
    for &x in b {
        s.push(H[(x >> 4) as usize] as char);
        s.push(H[(x & 15) as usize] as char);
    }
    s
}

fn unhex(s: &str) -> Option<Vec<u8>> {
    if !s.len().is_multiple_of(2) {
        return None;
    }
    (0..s.len()).step_by(2).map(|i| u8::from_str_radix(s.get(i..i + 2)?, 16).ok()).collect()
}

fn derive(master: &str, salt: &[u8], iterations: u32) -> [u8; 32] {
    let mut key = [0u8; 32];
    let n = NonZeroU32::new(iterations.max(1)).unwrap();
    ring::pbkdf2::derive(ring::pbkdf2::PBKDF2_HMAC_SHA256, n, salt, master.as_bytes(), &mut key);
    key
}

fn aead(key: &[u8; 32]) -> LessSafeKey {
    LessSafeKey::new(UnboundKey::new(&AES_256_GCM, key).expect("32-byte key"))
}

fn seal(key: &[u8; 32], aad: &[u8], plain: &[u8]) -> Result<String, AppError> {
    let mut nonce = [0u8; NONCE_LEN];
    SystemRandom::new().fill(&mut nonce).map_err(|_| AppError::new("난수를 만들지 못했습니다.", "rng"))?;
    let mut buf = plain.to_vec();
    aead(key)
        .seal_in_place_append_tag(Nonce::assume_unique_for_key(nonce), Aad::from(aad), &mut buf)
        .map_err(|_| AppError::new("비밀번호를 암호화하지 못했습니다.", "seal"))?;
    let mut out = nonce.to_vec();
    out.extend_from_slice(&buf);
    Ok(hex(&out))
}

fn open(key: &[u8; 32], aad: &[u8], sealed: &str) -> Option<Vec<u8>> {
    let raw = unhex(sealed)?;
    if raw.len() < NONCE_LEN {
        return None;
    }
    let (n, ct) = raw.split_at(NONCE_LEN);
    let nonce = Nonce::try_assume_unique_for_key(n).ok()?;
    let mut buf = ct.to_vec();
    let plain = aead(key).open_in_place(nonce, Aad::from(aad), &mut buf).ok()?;
    Some(plain.to_vec())
}

fn new_file(master: &str) -> Result<(VaultFile, [u8; 32]), AppError> {
    let mut salt = [0u8; 16];
    SystemRandom::new().fill(&mut salt).map_err(|_| AppError::new("난수를 만들지 못했습니다.", "rng"))?;
    let key = derive(master, &salt, ITERATIONS);
    let check = seal(&key, CHECK_AAD, CHECK_TEXT)?;
    let f = VaultFile { version: 1, kdf: "pbkdf2-sha256".into(), iterations: ITERATIONS, salt: hex(&salt), check, entries: BTreeMap::new() };
    Ok((f, key))
}

/// The key for `master`, or None when it is the wrong master password.
fn unlock_file(f: &VaultFile, master: &str) -> Option<[u8; 32]> {
    let salt = unhex(&f.salt)?;
    let key = derive(master, &salt, f.iterations);
    (open(&key, CHECK_AAD, &f.check)?.as_slice() == CHECK_TEXT).then_some(key)
}

fn read_file(path: &Path) -> Result<Option<VaultFile>, AppError> {
    match std::fs::read_to_string(path) {
        Ok(t) => serde_json::from_str(&t).map(Some).map_err(|e| AppError::new("비밀번호 저장소 파일(vault.json)이 손상되었습니다.", e)),
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => Ok(None),
        Err(e) => Err(AppError::new("비밀번호 저장소 파일을 읽지 못했습니다.", e)),
    }
}

fn write_file(path: &Path, f: &VaultFile) -> Result<(), AppError> {
    let text = serde_json::to_string_pretty(f).map_err(|e| AppError::new("비밀번호 저장소를 저장하지 못했습니다.", e))?;
    let tmp = path.with_extension("tmp");
    let err = |e: std::io::Error| AppError::new("비밀번호 저장소를 저장하지 못했습니다.", e);
    {
        use std::io::Write;
        let mut o = std::fs::OpenOptions::new();
        o.write(true).create(true).truncate(true);
        #[cfg(unix)]
        {
            use std::os::unix::fs::OpenOptionsExt;
            o.mode(0o600);
        }
        let mut file = o.open(&tmp).map_err(err)?;
        file.write_all(text.as_bytes()).map_err(err)?;
        file.sync_all().map_err(err)?;
    }
    std::fs::rename(&tmp, path).map_err(err)
}

fn locked_err() -> AppError {
    AppError::new("비밀번호 저장소가 잠겨 있습니다. 마스터 비밀번호로 잠금을 해제하세요.", "vault locked")
}

impl Secrets {
    /// Where the vault lives (set once at startup).
    pub fn set_vault_path(&self, path: PathBuf) {
        self.vault.lock().unwrap().path = Some(path);
    }

    fn path(&self) -> Option<PathBuf> {
        self.vault.lock().unwrap().path.clone()
    }

    fn load(&self) -> Result<Option<VaultFile>, AppError> {
        match self.path() {
            Some(p) => read_file(&p),
            None => Ok(None),
        }
    }

    pub fn status(&self) -> VaultStatus {
        let f = self.load().ok().flatten();
        VaultStatus { exists: f.is_some(), unlocked: f.is_some() && self.vault.lock().unwrap().key.is_some(), count: f.map_or(0, |f| f.entries.len()) }
    }

    pub fn is_unlocked(&self) -> bool {
        self.vault.lock().unwrap().key.is_some()
    }

    /// Sets the master password for a new vault and unlocks it.
    pub fn create(&self, master: &str) -> Result<(), AppError> {
        let path = self.path().ok_or_else(|| AppError::new("비밀번호 저장소 위치를 알 수 없습니다.", "no vault path"))?;
        if read_file(&path)?.is_some() {
            return Err(AppError::new("마스터 비밀번호가 이미 설정되어 있습니다.", "vault exists"));
        }
        if master.chars().count() < MIN_MASTER_LEN {
            return Err(AppError::new(format!("마스터 비밀번호는 {MIN_MASTER_LEN}자 이상이어야 합니다."), "too short"));
        }
        let (f, key) = new_file(master)?;
        write_file(&path, &f)?;
        self.vault.lock().unwrap().key = Some(key);
        tracing::info!("vault created");
        Ok(())
    }

    pub fn unlock(&self, master: &str) -> Result<(), AppError> {
        let f = self.load()?.ok_or_else(|| AppError::new("마스터 비밀번호가 아직 설정되지 않았습니다.", "no vault"))?;
        let key = unlock_file(&f, master).ok_or_else(|| AppError::new("마스터 비밀번호가 틀렸습니다.", "wrong master password"))?;
        self.vault.lock().unwrap().key = Some(key);
        Ok(())
    }

    /// Forgets the key and the session copies. Connections already open stay open; opening
    /// again (or the AI agent's own connection) needs the master password or the password.
    pub fn lock(&self) {
        self.vault.lock().unwrap().key = None;
        self.session.lock().unwrap().clear();
    }

    /// Re-encrypts every saved password under a new master password.
    pub fn change_master(&self, old: &str, new: &str) -> Result<(), AppError> {
        let path = self.path().ok_or_else(|| AppError::new("비밀번호 저장소 위치를 알 수 없습니다.", "no vault path"))?;
        let f = read_file(&path)?.ok_or_else(|| AppError::new("마스터 비밀번호가 아직 설정되지 않았습니다.", "no vault"))?;
        let old_key = unlock_file(&f, old).ok_or_else(|| AppError::new("현재 마스터 비밀번호가 틀렸습니다.", "wrong master password"))?;
        if new.chars().count() < MIN_MASTER_LEN {
            return Err(AppError::new(format!("마스터 비밀번호는 {MIN_MASTER_LEN}자 이상이어야 합니다."), "too short"));
        }
        let (mut nf, new_key) = new_file(new)?;
        for (id, sealed) in &f.entries {
            match open(&old_key, id.as_bytes(), sealed) {
                Some(p) => {
                    nf.entries.insert(id.clone(), seal(&new_key, id.as_bytes(), &p)?);
                }
                None => tracing::warn!(conn = %id, "vault entry did not decrypt; dropped"),
            }
        }
        write_file(&path, &nf)?;
        self.vault.lock().unwrap().key = Some(new_key);
        tracing::info!("vault master password changed");
        Ok(())
    }

    /// Deletes the vault (forgotten master password). Saved passwords are gone.
    pub fn reset(&self) -> Result<(), AppError> {
        self.lock();
        if let Some(p) = self.path() {
            match std::fs::remove_file(&p) {
                Ok(()) => {}
                Err(e) if e.kind() == std::io::ErrorKind::NotFound => {}
                Err(e) => return Err(AppError::new("비밀번호 저장소를 지우지 못했습니다.", e)),
            }
        }
        tracing::info!("vault reset");
        Ok(())
    }

    /// Session copy first, then the vault (when unlocked).
    pub fn get(&self, id: &str) -> Option<String> {
        if let Some(p) = self.session.lock().unwrap().get(id) {
            return Some(p.clone());
        }
        let key = self.vault.lock().unwrap().key?;
        let f = self.load().ok().flatten()?;
        let sealed = f.entries.get(id)?;
        let p = String::from_utf8(open(&key, id.as_bytes(), sealed)?).ok()?;
        self.session.lock().unwrap().insert(id.to_string(), p.clone());
        Some(p)
    }

    /// Whether a password for `id` is saved in the vault (locked or not; nothing is decrypted).
    pub fn has_saved(&self, id: &str) -> bool {
        self.load().ok().flatten().is_some_and(|f| f.entries.contains_key(id))
    }

    pub fn remember(&self, id: &str, password: &str) {
        self.session.lock().unwrap().insert(id.to_string(), password.to_string());
    }

    pub fn forget_session(&self, id: &str) {
        self.session.lock().unwrap().remove(id);
    }

    /// Saves into the vault. Fails when the vault is locked or has no master password yet.
    pub fn save(&self, id: &str, password: &str) -> Result<(), AppError> {
        self.remember(id, password);
        let key = self.vault.lock().unwrap().key.ok_or_else(locked_err)?;
        let path = self.path().ok_or_else(locked_err)?;
        let mut f = read_file(&path)?.ok_or_else(locked_err)?;
        f.entries.insert(id.to_string(), seal(&key, id.as_bytes(), password.as_bytes())?);
        write_file(&path, &f)
    }

    /// Removes a saved password (works while locked: entries are keyed by id in clear).
    pub fn delete(&self, id: &str) -> Result<(), AppError> {
        self.forget_session(id);
        let Some(path) = self.path() else { return Ok(()) };
        let Some(mut f) = read_file(&path)? else { return Ok(()) };
        if f.entries.remove(id).is_some() {
            write_file(&path, &f)?;
        }
        Ok(())
    }

    /// One-time import of passwords saved in the OS credential store by older versions.
    /// macOS may ask for Keychain access once per entry. Returns how many were imported.
    pub fn import_keychain(&self, ids: &[String]) -> Result<usize, AppError> {
        if !self.is_unlocked() {
            return Err(locked_err());
        }
        let mut n = 0;
        for id in ids {
            if self.has_saved(id) {
                continue;
            }
            match keyring::Entry::new(KEYCHAIN_SERVICE, id).and_then(|e| e.get_password()) {
                Ok(p) => {
                    self.save(id, &p)?;
                    n += 1;
                }
                Err(keyring::Error::NoEntry) => {}
                Err(e) => tracing::warn!(conn = %id, error = %e, "keychain read failed"),
            }
        }
        Ok(n)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn vault() -> (Secrets, PathBuf) {
        let dir = std::env::temp_dir().join(format!("sqltree-vault-{}", crate::store::new_id()));
        std::fs::create_dir_all(&dir).unwrap();
        let s = Secrets::default();
        s.set_vault_path(dir.join("vault.json"));
        (s, dir)
    }

    #[test]
    fn save_lock_unlock_roundtrip() {
        let (s, dir) = vault();
        assert!(!s.status().exists);
        assert!(s.save("c1", "pw").is_err(), "no vault yet");
        s.create("master-pass").unwrap();
        s.save("c1", "비밀#1").unwrap();
        let text = std::fs::read_to_string(dir.join("vault.json")).unwrap();
        assert!(!text.contains("비밀") && !text.contains("master-pass"), "nothing in clear");

        // A fresh process: locked until the master password is given.
        let s2 = Secrets::default();
        s2.set_vault_path(dir.join("vault.json"));
        assert_eq!(s2.get("c1"), None);
        assert!(s2.has_saved("c1"));
        assert!(s2.unlock("wrong-pass").is_err());
        s2.unlock("master-pass").unwrap();
        assert_eq!(s2.get("c1").as_deref(), Some("비밀#1"));
        assert_eq!(s2.status().count, 1);

        s2.delete("c1").unwrap();
        assert!(!s2.has_saved("c1"));
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn change_master_keeps_entries() {
        let (s, dir) = vault();
        s.create("old-master").unwrap();
        s.save("a", "pa").unwrap();
        s.save("b", "pb").unwrap();
        assert!(s.change_master("nope-nope", "new-master").is_err());
        assert!(s.change_master("old-master", "short").is_err());
        s.change_master("old-master", "new-master").unwrap();
        let s2 = Secrets::default();
        s2.set_vault_path(dir.join("vault.json"));
        assert!(s2.unlock("old-master").is_err());
        s2.unlock("new-master").unwrap();
        assert_eq!(s2.get("a").as_deref(), Some("pa"));
        assert_eq!(s2.get("b").as_deref(), Some("pb"));
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn entry_bound_to_its_id() {
        let (s, dir) = vault();
        s.create("master-pass").unwrap();
        s.save("a", "pa").unwrap();
        let mut f = read_file(&dir.join("vault.json")).unwrap().unwrap();
        let sealed = f.entries["a"].clone();
        f.entries.insert("b".into(), sealed);
        write_file(&dir.join("vault.json"), &f).unwrap();
        let s2 = Secrets::default();
        s2.set_vault_path(dir.join("vault.json"));
        s2.unlock("master-pass").unwrap();
        assert_eq!(s2.get("b"), None, "copied entry must not decrypt under another id");
        s2.reset().unwrap();
        assert!(!s2.status().exists);
        let _ = std::fs::remove_dir_all(&dir);
    }
}
