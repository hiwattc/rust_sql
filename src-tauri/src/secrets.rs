//! Connection passwords: the OS credential store (macOS Keychain / Windows Credential Manager)
//! when the user chose "save password", plus an in-memory copy for the running session so the
//! metadata connection and the AI agent connection can log in without asking again.
//! Passwords never go to logs, errors or config files.

use std::collections::HashMap;
use std::sync::Mutex;

use crate::error::AppError;

const SERVICE: &str = "sqltree";

#[derive(Default)]
pub struct Secrets {
    session: Mutex<HashMap<String, String>>,
}

impl std::fmt::Debug for Secrets {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str("Secrets(..)")
    }
}

impl Secrets {
    fn entry(id: &str) -> Result<keyring::Entry, keyring::Error> {
        keyring::Entry::new(SERVICE, id)
    }

    /// Session copy first, then the credential store.
    pub fn get(&self, id: &str) -> Option<String> {
        if let Some(p) = self.session.lock().unwrap().get(id) {
            return Some(p.clone());
        }
        match Self::entry(id).and_then(|e| e.get_password()) {
            Ok(p) => {
                self.session.lock().unwrap().insert(id.to_string(), p.clone());
                Some(p)
            }
            Err(keyring::Error::NoEntry) => None,
            Err(e) => {
                tracing::warn!(conn = id, error = %e, "credential store read failed");
                None
            }
        }
    }

    /// [`Self::get`] for async code: the credential store may block (macOS can show an
    /// access prompt), so it runs off the async worker.
    pub fn get_blocking_safe(&self, id: &str) -> Option<String> {
        if let Some(p) = self.session.lock().unwrap().get(id) {
            return Some(p.clone());
        }
        match tokio::runtime::Handle::try_current() {
            Ok(h) if h.runtime_flavor() == tokio::runtime::RuntimeFlavor::MultiThread => tokio::task::block_in_place(|| self.get(id)),
            _ => self.get(id),
        }
    }

    pub fn remember(&self, id: &str, password: &str) {
        self.session.lock().unwrap().insert(id.to_string(), password.to_string());
    }

    pub fn forget_session(&self, id: &str) {
        self.session.lock().unwrap().remove(id);
    }

    pub fn save(&self, id: &str, password: &str) -> Result<(), AppError> {
        self.remember(id, password);
        Self::entry(id)
            .and_then(|e| e.set_password(password))
            .map_err(|e| AppError::new("비밀번호를 OS 자격 증명 저장소에 저장하지 못했습니다.", e))
    }

    pub fn delete(&self, id: &str) -> Result<(), AppError> {
        self.forget_session(id);
        match Self::entry(id).and_then(|e| e.delete_credential()) {
            Ok(()) | Err(keyring::Error::NoEntry) => Ok(()),
            Err(e) => Err(AppError::new("저장된 비밀번호를 지우지 못했습니다.", e)),
        }
    }

    /// Whether a password is saved in the credential store (does not read it into memory).
    pub fn has_saved(&self, id: &str) -> bool {
        Self::entry(id).and_then(|e| e.get_password()).is_ok()
    }
}
