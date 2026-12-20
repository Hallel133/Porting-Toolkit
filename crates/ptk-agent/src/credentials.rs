//! Where the API credentials come from. A key typed in the app goes to the
//! system's credential store (macOS Keychain, Windows Credential Manager),
//! never to a settings file or a project.

use anthropic::Client;

#[cfg(any(target_os = "macos", windows))]
const SERVICE: &str = "io.github.hallel133.porting-toolkit";

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Source {
    /// Saved in the system's credential store by this app.
    SavedKey,
    /// `ANTHROPIC_API_KEY` / `ANTHROPIC_AUTH_TOKEN`.
    Environment,
    /// `ant auth login`.
    SignIn,
}

impl Source {
    pub fn label(self) -> &'static str {
        match self {
            Source::SavedKey => "API key saved in the system's keychain",
            Source::Environment => "API key from the environment",
            Source::SignIn => "Signed in with ant auth login",
        }
    }
}

/// A client with the saved key, else the environment, else an `ant`
/// sign-in. None: nothing is set up. Blocking (reads the keychain).
pub fn connect() -> Result<Option<(Client, Source)>, String> {
    if let Some(key) = saved_key()? {
        let client = Client::builder()
            .api_key(key)
            .build()
            .map_err(|e| e.to_string())?;
        return Ok(Some((client, Source::SavedKey)));
    }
    let set = |k: &str| std::env::var_os(k).is_some_and(|v| !v.is_empty());
    let env = set("ANTHROPIC_API_KEY") || set("ANTHROPIC_AUTH_TOKEN");
    if !env && !set("ANTHROPIC_PROFILE") && !has_profile() {
        return Ok(None);
    }
    let client = Client::from_env().map_err(|e| e.to_string())?;
    Ok(Some((
        client,
        if env {
            Source::Environment
        } else {
            Source::SignIn
        },
    )))
}

/// `ant auth login` keeps its sign-ins here; only existence is checked.
fn has_profile() -> bool {
    let dir = std::env::var_os("ANTHROPIC_CONFIG_DIR")
        .map(std::path::PathBuf::from)
        .or_else(|| {
            #[cfg(windows)]
            let base =
                std::env::var_os("APPDATA").map(|d| std::path::PathBuf::from(d).join("Anthropic"));
            #[cfg(not(windows))]
            let base = std::env::var_os("XDG_CONFIG_HOME")
                .map(std::path::PathBuf::from)
                .filter(|d| d.is_absolute())
                .or_else(|| {
                    std::env::var_os("HOME").map(|d| std::path::PathBuf::from(d).join(".config"))
                })
                .map(|d| d.join("anthropic"));
            base
        });
    dir.and_then(|d| std::fs::read_dir(d.join("credentials")).ok())
        .is_some_and(|mut d| d.next().is_some())
}

#[cfg(any(target_os = "macos", windows))]
fn entry() -> Result<keyring::Entry, String> {
    keyring::Entry::new(SERVICE, "anthropic-api-key").map_err(|e| e.to_string())
}

#[cfg(any(target_os = "macos", windows))]
fn saved_key() -> Result<Option<String>, String> {
    if cfg!(test) || std::env::var_os("PTK_HOME").is_some() {
        return Ok(None); // tests and screenshots never touch the real key
    }
    match entry()?.get_password() {
        Ok(k) => Ok(Some(k)),
        Err(keyring::Error::NoEntry) => Ok(None),
        Err(e) => Err(format!("the saved key could not be read: {e}")),
    }
}

#[cfg(any(target_os = "macos", windows))]
pub fn save_key(key: &str) -> Result<(), String> {
    entry()?
        .set_password(key.trim())
        .map_err(|e| format!("the key could not be saved: {e}"))
}

#[cfg(any(target_os = "macos", windows))]
pub fn forget_key() -> Result<(), String> {
    match entry()?.delete_credential() {
        Ok(()) | Err(keyring::Error::NoEntry) => Ok(()),
        Err(e) => Err(format!("the key could not be removed: {e}")),
    }
}

#[cfg(not(any(target_os = "macos", windows)))]
fn saved_key() -> Result<Option<String>, String> {
    Ok(None)
}

#[cfg(not(any(target_os = "macos", windows)))]
pub fn save_key(_key: &str) -> Result<(), String> {
    Err(
        "saving a key is not supported on this system: set ANTHROPIC_API_KEY or run ant auth login"
            .into(),
    )
}

#[cfg(not(any(target_os = "macos", windows)))]
pub fn forget_key() -> Result<(), String> {
    Ok(())
}
