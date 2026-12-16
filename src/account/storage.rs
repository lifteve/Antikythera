use super::local::Local;
use anyhow::Result;

#[derive(Debug)]
pub(super) struct Busy;

// The managed room bridge can briefly wait for a concurrent rotation;
// other lock failures are not mistaken for contention.
impl std::fmt::Display for Busy {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str("another account key operation is active")
    }
}
impl std::error::Error for Busy {}

pub(super) trait Storage {
    type Guard;
    fn lock(&self) -> Result<Self::Guard>;
    fn load(&self) -> Result<Option<Local>>;
    fn save(&self, state: &Local) -> Result<()>;
}

#[cfg(target_os = "macos")]
mod mac {
    use super::*;
    use anyhow::{Context, ensure};
    use security_framework::passwords::{
        PasswordOptions, generic_password, set_generic_password_options,
    };
    use sha2::{Digest, Sha256};
    use std::{
        fs::{self, File, OpenOptions},
        os::unix::fs::{DirBuilderExt, OpenOptionsExt},
        path::PathBuf,
    };
    use zeroize::Zeroizing;

    const SERVICE: &str = "com.lifteve.antikythera.account.v2";
    // Security.framework errSecItemNotFound. Other errors (including locked
    // keychains) must never be treated as a missing record.
    const ITEM_NOT_FOUND: i32 = -25300;

    pub struct Keychain {
        service: &'static str,
        slot: String,
        lock_dir: PathBuf,
    }

    impl Keychain {
        pub fn new(origin: &str, alias: &str) -> Result<Self> {
            ensure!(
                !alias.is_empty()
                    && alias.len() <= 64
                    && alias
                        .chars()
                        .all(|c| c.is_ascii_alphanumeric() || c == '-' || c == '_'),
                "account slot must be 1–64 letters, digits, hyphens or underscores"
            );
            let local = std::env::home_dir().context("cannot locate macOS home directory")?;
            let lock_dir = local.join("Library/Application Support/Antikythera/keychain-locks");
            let slot = hex::encode(Sha256::digest(
                [origin.as_bytes(), b"\0", alias.as_bytes()].concat(),
            ));
            Ok(Self {
                service: SERVICE,
                slot,
                lock_dir,
            })
        }

        fn options(&self) -> PasswordOptions {
            let mut options = PasswordOptions::new_generic_password(self.service, &self.slot);
            options.set_access_synchronized(Some(false));
            options
        }
    }

    impl Storage for Keychain {
        type Guard = File;
        fn lock(&self) -> Result<File> {
            let mut dirs = fs::DirBuilder::new();
            dirs.recursive(true).mode(0o700).create(&self.lock_dir)?;
            let path = self.lock_dir.join(&self.slot);
            let f = OpenOptions::new()
                .read(true)
                .write(true)
                .create(true)
                .truncate(false)
                .mode(0o600)
                .open(path)
                .context("open account Keychain operation lock")?;
            match f.try_lock() {
                Ok(()) => (),
                Err(std::fs::TryLockError::WouldBlock) => return Err(Busy.into()),
                Err(std::fs::TryLockError::Error(error)) => {
                    return Err(error).context("account key operation lock is unavailable");
                }
            }
            Ok(f)
        }

        fn load(&self) -> Result<Option<Local>> {
            let raw = match generic_password(self.options()) {
                Ok(raw) => Zeroizing::new(raw),
                Err(error) if error.code() == ITEM_NOT_FOUND => return Ok(None),
                Err(error) => {
                    return Err(error).context("read Antikythera account from macOS Keychain");
                }
            };
            let local: Local =
                serde_json::from_slice(&raw).context("invalid account Keychain record")?;
            local.validate()?;
            Ok(Some(local))
        }
        fn save(&self, state: &Local) -> Result<()> {
            state.validate()?;
            let data = Zeroizing::new(serde_json::to_vec(state)?);
            set_generic_password_options(&data, self.options())
                .context("save Antikythera account to macOS Keychain")
        }
    }

    #[cfg(test)]
    mod tests {
        use super::*;
        use security_framework::passwords::delete_generic_password_options;

        struct Cleanup<'a>(&'a Keychain);
        impl Drop for Cleanup<'_> {
            fn drop(&mut self) {
                let _ = delete_generic_password_options(self.0.options());
            }
        }

        #[test]
        #[ignore = "writes and removes one isolated synthetic macOS Keychain item"]
        fn real_keychain_keeps_replacement_and_conversation_key() -> Result<()> {
            // Test process only: fail closed rather than causing a system UI prompt.
            let _no_ui =
                security_framework::os::macos::keychain::SecKeychain::disable_user_interaction()?;
            let tmp = tempfile::tempdir()?;
            let keychain = Keychain {
                service: "com.lifteve.antikythera.account.v2.synthetic-test",
                slot: tmp
                    .path()
                    .file_name()
                    .context("missing temporary name")?
                    .to_string_lossy()
                    .into(),
                lock_dir: tmp.path().join("locks"),
            };
            let _guard = keychain.lock()?;
            assert!(keychain.lock().is_err());
            assert!(keychain.load()?.is_none());
            let cleanup = Cleanup(&keychain);
            let mut local = Local::new();
            let conversation = local.conversation.conversation_public();
            let old = local.auth.signing_public();
            keychain.save(&local)?;
            local.user_id = Some("11".repeat(32));
            local.registration_id = Some("22".repeat(32));
            local.pending_auth = Some(crate::account::local::Seed::fresh());
            let new = local.pending_auth.as_ref().unwrap().signing_public();
            keychain.save(&local)?;
            drop(local);
            let restarted = keychain.load()?.context("synthetic item disappeared")?;
            assert_eq!(restarted.auth.signing_public(), old);
            let mut restarted = restarted;
            restarted.auth = restarted.pending_auth.take().unwrap();
            keychain.save(&restarted)?;
            let finalized = keychain
                .load()?
                .context("finalized synthetic item disappeared")?;
            assert_eq!(finalized.auth.signing_public(), new);
            assert!(finalized.pending_auth.is_none());
            assert_eq!(finalized.conversation.conversation_public(), conversation);
            drop(cleanup);
            assert!(keychain.load()?.is_none());
            Ok(())
        }
    }
}
#[cfg(target_os = "macos")]
pub(super) use mac::Keychain;

#[cfg(not(target_os = "macos"))]
mod unsupported {
    use super::*;
    pub struct Keychain;
    impl Keychain {
        pub fn new(_: &str, _: &str) -> Result<Self> {
            anyhow::bail!("Antikythera v2 account keys currently require macOS Keychain")
        }
    }
    impl Storage for Keychain {
        type Guard = ();
        fn lock(&self) -> Result<()> {
            anyhow::bail!("macOS Keychain is unavailable")
        }
        fn load(&self) -> Result<Option<Local>> {
            anyhow::bail!("macOS Keychain is unavailable")
        }
        fn save(&self, _: &Local) -> Result<()> {
            anyhow::bail!("macOS Keychain is unavailable")
        }
    }
}
#[cfg(not(target_os = "macos"))]
pub(super) use unsupported::Keychain;
