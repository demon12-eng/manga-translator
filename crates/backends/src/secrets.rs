//! API keys. Profiles hold only a reference such as
//! `keychain:manga-translator/anthropic`; the value lives in the OS keychain.

use std::{collections::BTreeMap, path::PathBuf};

use crate::{BackendError, Result};

pub const SERVICE: &str = "manga-translator";

/// Linux desktops without a Secret Service (GNOME Keyring, KWallet) have no
/// keychain; the other two kinds of reference still work there.
const NO_KEYCHAIN: &str = if cfg!(target_os = "linux") {
    " Linux keeps keys in GNOME Keyring or KWallet; if neither is running, set the profile's key to \
     env:<VARIABLE> and export that variable, or to file:<name> to keep it in a plain-text file only you can read."
} else {
    ""
};

/// A key that cannot be printed by accident.
#[derive(Clone)]
pub struct Secret(String);

impl Secret {
    pub fn new(s: impl Into<String>) -> Self {
        Self(s.into())
    }
    pub fn expose(&self) -> &str {
        &self.0
    }
}

impl std::fmt::Debug for Secret {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str("[redacted]")
    }
}

#[derive(Debug, PartialEq, Eq)]
enum KeyRef<'a> {
    Keychain { service: &'a str, user: &'a str },
    Env(&'a str),
    /// Opt-in plain-text fallback for systems without a keychain.
    File(&'a str),
}

fn parse(r: &str) -> Result<KeyRef<'_>> {
    let bad = || {
        BackendError::Other(format!(
            "`{r}` is not a key reference. Use keychain:manga-translator/<name>, env:<VARIABLE> or file:<name>."
        ))
    };
    let (kind, rest) = r.split_once(':').ok_or_else(bad)?;
    match kind {
        "keychain" => {
            let (service, user) = rest.split_once('/').ok_or_else(bad)?;
            (!service.is_empty() && !user.is_empty())
                .then_some(KeyRef::Keychain { service, user })
                .ok_or_else(bad)
        }
        "env" if !rest.is_empty() => Ok(KeyRef::Env(rest)),
        "file" if !rest.is_empty() => Ok(KeyRef::File(rest)),
        _ => Err(bad()),
    }
}

/// True if `r` has the form of a reference, so a pasted key is never saved.
pub fn is_reference(r: &str) -> bool {
    parse(r).is_ok()
}

pub struct SecretStore {
    file: PathBuf,
}

impl SecretStore {
    pub fn new(home: &std::path::Path) -> Self {
        Self { file: home.join("keys.plaintext.json") }
    }

    fn read_file(&self) -> BTreeMap<String, String> {
        std::fs::read_to_string(&self.file).ok().and_then(|s| serde_json::from_str(&s).ok()).unwrap_or_default()
    }

    pub fn get(&self, reference: &str) -> Result<Secret> {
        let missing = || BackendError::Auth(format!("No API key is stored under `{reference}`."));
        match parse(reference)? {
            KeyRef::Keychain { service, user } => keyring::Entry::new(service, user)
                .and_then(|e| e.get_password())
                .map(Secret::new)
                .map_err(|_| missing()),
            KeyRef::Env(v) => std::env::var(v).ok().filter(|s| !s.is_empty()).map(Secret::new).ok_or_else(missing),
            KeyRef::File(n) => self.read_file().remove(n).map(Secret::new).ok_or_else(missing),
        }
    }

    pub fn set(&self, reference: &str, value: &str) -> Result<()> {
        let value = value.trim();
        match parse(reference)? {
            KeyRef::Keychain { service, user } => keyring::Entry::new(service, user)
                .and_then(|e| if value.is_empty() { e.delete_credential() } else { e.set_password(value) })
                .map_err(|e| BackendError::Other(format!("The system keychain refused the key: {e}.{}", NO_KEYCHAIN))),
            KeyRef::Env(v) => Err(BackendError::Other(format!("Set the environment variable {v} yourself."))),
            KeyRef::File(n) => {
                let mut m = self.read_file();
                if value.is_empty() {
                    m.remove(n);
                } else {
                    m.insert(n.into(), value.into());
                }
                std::fs::write(&self.file, serde_json::to_string_pretty(&m).unwrap())?;
                #[cfg(unix)]
                {
                    use std::os::unix::fs::PermissionsExt;
                    std::fs::set_permissions(&self.file, std::fs::Permissions::from_mode(0o600))?;
                }
                Ok(())
            }
        }
    }

    pub fn exists(&self, reference: &str) -> bool {
        self.get(reference).is_ok()
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn references_parse_and_raw_keys_do_not() {
        assert_eq!(
            parse("keychain:manga-translator/anthropic").unwrap(),
            KeyRef::Keychain { service: "manga-translator", user: "anthropic" }
        );
        assert!(is_reference("env:OPENAI_API_KEY"));
        for raw in ["not-a-reference", "keychain:", "keychain:x", "keychain:/", "env:"] {
            assert!(!is_reference(raw), "{raw}");
        }
    }

    #[test]
    fn debug_never_prints_the_value() {
        assert_eq!(format!("{:?}", Secret::new("hunter2")), "[redacted]");
    }
}
