//! Rust client for the v2 account-only relay. Private seeds and a staged key
//! replacement live in a non-synchronizing macOS Keychain item. The v1
//! chat protocol and its room profiles are separate and are not migrated.

mod local;
mod machine;
mod relay;
mod storage;

pub use crate::account_protocol::{Registration, RegistrationStatus};
use anyhow::Result;
use serde::{Deserialize, Serialize};
use {
    local::{Local, Seed},
    machine::Machine,
    relay::{Http, RelayOps},
    storage::{Keychain, Storage},
};

/// Public account information only. Never contains the signing seed,
/// conversation decryption material, or bearer token.
#[derive(Debug, Serialize)]
pub struct AccountInfo {
    pub user_id: String,
    pub signing_key: String,
    /// Separate, local conversation key. Not currently used by the v2 server
    /// or an automatic replacement for existing v1 room profile keys.
    pub conversation_public_key: String,
}

/// A short-lived bearer for room operations, not an account bearer.
/// Deliberately has no Debug or Serialize implementation.
#[derive(Deserialize)]
pub struct RoomSession {
    pub token: String,
    /// Remaining lifetime of this particular grant, including when reused.
    #[serde(default)]
    pub remaining_ms: Option<u64>,
}

pub struct AccountClient {
    agent: Machine<Keychain, Http>,
}

impl AccountClient {
    /// Access one named local account on a particular relay origin.
    /// The v2 client currently supports macOS only.
    pub fn new(origin: &str, slot: &str) -> Result<Self> {
        let relay = Http::new(origin)?;
        let storage = Keychain::new(relay.origin(), slot)?;
        Ok(Self {
            agent: Machine { storage, relay },
        })
    }

    /// Submit a signed registration, or return its existing registration ID.
    /// Enrollment requires a separate relay administrator's approval.
    pub async fn register(&self) -> Result<Registration> {
        self.agent.register().await
    }

    pub async fn registration_status(&self) -> Result<Registration> {
        self.agent.registration_status().await
    }

    /// Authenticate and verify `/v2/me`; safely resume a pending rotation.
    pub async fn login(&self) -> Result<AccountInfo> {
        self.agent.login().await
    }

    /// Use a freshly verified account to authorize a room session at the same
    /// origin. `prove` receives the stable user ID and a fresh room nonce;
    /// the account credential is never exposed to the caller.
    pub async fn issue_room_session<P: Serialize>(
        &self,
        prove: impl FnOnce(&str, String) -> Result<P>,
    ) -> Result<RoomSession> {
        self.agent.issue_room_session(prove).await
    }

    pub async fn me(&self) -> Result<AccountInfo> {
        self.login().await
    }

    /// Replace only the Ed25519 authentication key after validating the old
    /// key. The user ID and separate conversation key must remain unchanged.
    pub async fn rotate(&self) -> Result<AccountInfo> {
        self.agent.rotate().await
    }
}
