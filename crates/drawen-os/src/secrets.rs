//! System credential storage (Linux Secret Service, macOS Keychain, Windows
//! Credential Manager) plus [`MemorySecretStore`] for headless tests.

use std::{
    collections::BTreeMap,
    sync::{Arc, Mutex},
};

use crate::error::OsError;

/// Contract for storing, retrieving, and deleting application secrets.
pub trait SecretStore: Send + Sync {
    /// Stores or overwrites `secret` for `(service, account)`.
    ///
    /// # Errors
    ///
    /// Returns [`OsError::InvalidInput`] if `service` or `account` is empty, or
    /// [`OsError::Backend`] if the platform keyring fails.
    fn set_secret(&self, service: &str, account: &str, secret: &str) -> Result<(), OsError>;

    /// Retrieves the secret stored for `(service, account)`, or `Ok(None)` if
    /// no entry exists.
    ///
    /// # Errors
    ///
    /// Returns [`OsError::InvalidInput`] or [`OsError::Backend`] on failure.
    fn get_secret(&self, service: &str, account: &str) -> Result<Option<String>, OsError>;

    /// Deletes the secret for `(service, account)`, returning `Ok(true)` if an
    /// entry existed and was removed or `Ok(false)` if it was absent.
    ///
    /// # Errors
    ///
    /// Returns [`OsError::InvalidInput`] or [`OsError::Backend`] on failure.
    fn delete_secret(&self, service: &str, account: &str) -> Result<bool, OsError>;
}

/// Native [`SecretStore`] backed by the `keyring` crate.
#[derive(Clone, Copy, Debug, Default)]
pub struct SystemSecretStore;

impl SystemSecretStore {
    /// Creates a native system keyring adapter.
    #[must_use]
    pub const fn new() -> Self {
        Self
    }
}

impl SecretStore for SystemSecretStore {
    fn set_secret(&self, service: &str, account: &str, secret: &str) -> Result<(), OsError> {
        validate_key(service, account)?;
        let entry = keyring::Entry::new(service, account)
            .map_err(|err| OsError::Backend(err.to_string()))?;
        entry
            .set_password(secret)
            .map_err(|err| OsError::Backend(err.to_string()))
    }

    fn get_secret(&self, service: &str, account: &str) -> Result<Option<String>, OsError> {
        validate_key(service, account)?;
        let entry = keyring::Entry::new(service, account)
            .map_err(|err| OsError::Backend(err.to_string()))?;
        match entry.get_password() {
            Ok(secret) => Ok(Some(secret)),
            Err(keyring::Error::NoEntry) => Ok(None),
            Err(err) => Err(OsError::Backend(err.to_string())),
        }
    }

    fn delete_secret(&self, service: &str, account: &str) -> Result<bool, OsError> {
        validate_key(service, account)?;
        let entry = keyring::Entry::new(service, account)
            .map_err(|err| OsError::Backend(err.to_string()))?;
        match entry.delete_credential() {
            Ok(()) => Ok(true),
            Err(keyring::Error::NoEntry) => Ok(false),
            Err(err) => Err(OsError::Backend(err.to_string())),
        }
    }
}

fn validate_key(service: &str, account: &str) -> Result<(), OsError> {
    if service.is_empty() {
        return Err(OsError::InvalidInput("service name cannot be empty".into()));
    }
    if account.is_empty() {
        return Err(OsError::InvalidInput("account name cannot be empty".into()));
    }
    Ok(())
}

/// In-memory [`SecretStore`] for deterministic headless tests.
#[derive(Clone, Debug, Default)]
pub struct MemorySecretStore {
    entries: Arc<Mutex<BTreeMap<(String, String), String>>>,
}

impl MemorySecretStore {
    /// Creates an empty in-memory secret store.
    #[must_use]
    pub fn new() -> Self {
        Self::default()
    }
}

impl SecretStore for MemorySecretStore {
    fn set_secret(&self, service: &str, account: &str, secret: &str) -> Result<(), OsError> {
        validate_key(service, account)?;
        let mut map = self
            .entries
            .lock()
            .map_err(|_| OsError::Backend("memory secret store lock poisoned".into()))?;
        map.insert((service.to_owned(), account.to_owned()), secret.to_owned());
        Ok(())
    }

    fn get_secret(&self, service: &str, account: &str) -> Result<Option<String>, OsError> {
        validate_key(service, account)?;
        let map = self
            .entries
            .lock()
            .map_err(|_| OsError::Backend("memory secret store lock poisoned".into()))?;
        Ok(map.get(&(service.to_owned(), account.to_owned())).cloned())
    }

    fn delete_secret(&self, service: &str, account: &str) -> Result<bool, OsError> {
        validate_key(service, account)?;
        let mut map = self
            .entries
            .lock()
            .map_err(|_| OsError::Backend("memory secret store lock poisoned".into()))?;
        Ok(map
            .remove(&(service.to_owned(), account.to_owned()))
            .is_some())
    }
}

/// No-op [`SecretStore`] that stores nothing and always returns `None`.
#[derive(Clone, Copy, Debug, Default)]
pub struct NoopSecretStore;

impl SecretStore for NoopSecretStore {
    fn set_secret(&self, service: &str, account: &str, _secret: &str) -> Result<(), OsError> {
        validate_key(service, account)
    }

    fn get_secret(&self, service: &str, account: &str) -> Result<Option<String>, OsError> {
        validate_key(service, account)?;
        Ok(None)
    }

    fn delete_secret(&self, service: &str, account: &str) -> Result<bool, OsError> {
        validate_key(service, account)?;
        Ok(false)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn memory_secret_store_crud() {
        let store = MemorySecretStore::new();
        assert_eq!(store.get_secret("drawen", "token").expect("get"), None);
        store.set_secret("drawen", "token", "s3cr3t").expect("set");
        assert_eq!(
            store.get_secret("drawen", "token").expect("get"),
            Some("s3cr3t".into())
        );
        assert!(store.delete_secret("drawen", "token").expect("delete"));
        assert!(
            !store
                .delete_secret("drawen", "token")
                .expect("delete again")
        );
    }
}
