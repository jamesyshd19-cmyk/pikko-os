//! Where API keys live. Keys never come from config files.

use std::collections::HashMap;
use std::sync::Mutex;

#[derive(Debug, thiserror::Error)]
#[error("I couldn't save that securely: {0}")]
pub struct SecretError(pub String);

pub trait SecretStore: Send + Sync {
    fn get(&self, name: &str) -> Option<String>;
    fn set(&self, name: &str, value: &str) -> Result<(), SecretError>;
}

/// Keeps secrets in memory only. For tests.
#[derive(Default)]
pub struct MemoryStore {
    items: Mutex<HashMap<String, String>>,
}

impl SecretStore for MemoryStore {
    fn get(&self, name: &str) -> Option<String> {
        self.items.lock().unwrap().get(name).cloned()
    }
    fn set(&self, name: &str, value: &str) -> Result<(), SecretError> {
        self.items.lock().unwrap().insert(name.to_string(), value.to_string());
        Ok(())
    }
}

/// The system keyring, through the Secret Service on D-Bus.
#[cfg(target_os = "linux")]
pub struct KeyringStore;

#[cfg(target_os = "linux")]
impl KeyringStore {
    fn attrs(name: &str) -> std::collections::HashMap<&str, &str> {
        std::collections::HashMap::from([("application", "pikko"), ("name", name)])
    }
}

#[cfg(target_os = "linux")]
impl SecretStore for KeyringStore {
    fn get(&self, name: &str) -> Option<String> {
        use secret_service::{EncryptionType, blocking::SecretService};
        let ss = SecretService::connect(EncryptionType::Dh).ok()?;
        let found = ss.search_items(Self::attrs(name)).ok()?;
        let item = found.unlocked.first().or(found.locked.first())?;
        if item.is_locked().ok()? {
            item.unlock().ok()?;
        }
        String::from_utf8(item.get_secret().ok()?).ok()
    }

    fn set(&self, name: &str, value: &str) -> Result<(), SecretError> {
        use secret_service::{EncryptionType, blocking::SecretService};
        let err = |e: secret_service::Error| SecretError(e.to_string());
        let ss = SecretService::connect(EncryptionType::Dh).map_err(err)?;
        let collection = ss.get_default_collection().map_err(err)?;
        collection.unlock().map_err(err)?;
        collection
            .create_item(
                &format!("Pikko: {name}"),
                Self::attrs(name),
                value.as_bytes(),
                true,
                "text/plain",
            )
            .map_err(err)?;
        Ok(())
    }
}

/// The login Keychain on macOS: service `pikko`, account = the secret's name.
#[cfg(target_os = "macos")]
pub struct MacKeychainStore;

#[cfg(target_os = "macos")]
const KEYCHAIN_SERVICE: &str = "pikko";

#[cfg(target_os = "macos")]
impl MacKeychainStore {
    /// Removes a stored secret. A missing one is fine.
    pub fn delete(name: &str) {
        let _ = security_framework::passwords::delete_generic_password(KEYCHAIN_SERVICE, name);
    }
}

#[cfg(target_os = "macos")]
impl SecretStore for MacKeychainStore {
    fn get(&self, name: &str) -> Option<String> {
        let bytes = security_framework::passwords::get_generic_password(KEYCHAIN_SERVICE, name).ok()?;
        String::from_utf8(bytes).ok()
    }

    fn set(&self, name: &str, value: &str) -> Result<(), SecretError> {
        security_framework::passwords::set_generic_password(KEYCHAIN_SERVICE, name, value.as_bytes())
            .map_err(|e| SecretError(e.to_string()))
    }
}
