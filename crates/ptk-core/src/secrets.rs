//! The Anthropic API key for Advanced mode.
//!
//! `ANTHROPIC_API_KEY` in the environment wins. Otherwise, on macOS, the key
//! the owner saved in Settings is kept in the login Keychain (never in a
//! file). Other platforms use the environment variable only.

use crate::error::{Error, Result};

#[cfg(target_os = "macos")]
const SERVICE: &str = "PortingToolkit";
#[cfg(target_os = "macos")]
const ACCOUNT: &str = "anthropic-api-key";

/// Where the key the agent will use comes from.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum KeySource {
    Environment,
    Keychain,
    Missing,
}

pub fn key_source() -> KeySource {
    if std::env::var_os("ANTHROPIC_API_KEY").is_some_and(|v| !v.is_empty()) {
        KeySource::Environment
    } else if stored_api_key().is_some() {
        KeySource::Keychain
    } else {
        KeySource::Missing
    }
}

/// True when this platform can store the key (macOS Keychain).
pub fn can_store() -> bool {
    cfg!(target_os = "macos")
}

#[cfg(target_os = "macos")]
pub fn stored_api_key() -> Option<String> {
    if std::env::var_os("PTK_NO_KEYCHAIN").is_some() {
        return None;
    }
    let out = std::process::Command::new("/usr/bin/security")
        .args(["find-generic-password", "-s", SERVICE, "-a", ACCOUNT, "-w"])
        .output()
        .ok()?;
    if !out.status.success() {
        return None;
    }
    let key = String::from_utf8(out.stdout).ok()?.trim().to_owned();
    (!key.is_empty()).then_some(key)
}

#[cfg(not(target_os = "macos"))]
pub fn stored_api_key() -> Option<String> {
    None
}

/// Saves the key in the Keychain. It goes to `security` on stdin, so it
/// never appears in a process list.
#[cfg(target_os = "macos")]
pub fn store_api_key(key: &str) -> Result<()> {
    use std::io::Write;
    use std::process::{Command, Stdio};

    let key = key.trim();
    if key.is_empty() || key.contains(['"', '\\', '\n']) {
        return Err(Error::Invalid("that does not look like an API key".into()));
    }
    let mut child = Command::new("/usr/bin/security")
        .arg("-i")
        .stdin(Stdio::piped())
        .stdout(Stdio::null())
        .stderr(Stdio::piped())
        .spawn()
        .map_err(|e| Error::Invalid(format!("could not run security: {e}")))?;
    let line = format!("add-generic-password -U -s {SERVICE} -a {ACCOUNT} -w \"{key}\"\n");
    child
        .stdin
        .take()
        .expect("piped stdin")
        .write_all(line.as_bytes())
        .map_err(|e| Error::Invalid(format!("could not talk to security: {e}")))?;
    let out = child
        .wait_with_output()
        .map_err(|e| Error::Invalid(format!("security failed: {e}")))?;
    if out.status.success() && stored_api_key().is_some() {
        Ok(())
    } else {
        Err(Error::Invalid(format!(
            "the Keychain refused the key: {}",
            String::from_utf8_lossy(&out.stderr).trim()
        )))
    }
}

#[cfg(not(target_os = "macos"))]
pub fn store_api_key(_key: &str) -> Result<()> {
    Err(Error::Invalid(
        "storing the key needs macOS; set ANTHROPIC_API_KEY instead".into(),
    ))
}

#[cfg(target_os = "macos")]
pub fn delete_api_key() -> Result<()> {
    let out = std::process::Command::new("/usr/bin/security")
        .args(["delete-generic-password", "-s", SERVICE, "-a", ACCOUNT])
        .output()
        .map_err(|e| Error::Invalid(format!("could not run security: {e}")))?;
    if out.status.success() || stored_api_key().is_none() {
        Ok(())
    } else {
        Err(Error::Invalid("the Keychain kept the key".into()))
    }
}

#[cfg(not(target_os = "macos"))]
pub fn delete_api_key() -> Result<()> {
    Ok(())
}

/// The key with all but its last 4 characters hidden.
pub fn masked(key: &str) -> String {
    let tail: String = key
        .chars()
        .rev()
        .take(4)
        .collect::<Vec<_>>()
        .into_iter()
        .rev()
        .collect();
    format!("••••{tail}")
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn masking_shows_only_the_end() {
        assert_eq!(masked("sk-ant-api03-abcdWXYZ"), "••••WXYZ");
        assert_eq!(masked("ab"), "••••ab");
    }

    #[cfg(target_os = "macos")]
    #[test]
    fn bad_keys_are_rejected_before_the_keychain() {
        assert!(store_api_key("  ").is_err());
        assert!(store_api_key("a\"b").is_err());
    }
}
