use anyhow::{Result, ensure};
use ed25519_dalek::{Signer, SigningKey};
use rand::{RngCore, rngs::OsRng};
use serde::{Deserialize, Serialize};
use x25519_dalek::{PublicKey, StaticSecret};
use zeroize::ZeroizeOnDrop;

#[derive(Serialize, Deserialize, ZeroizeOnDrop)]
pub(super) struct Seed([u8; 32]);

impl Seed {
    pub fn fresh() -> Self {
        let mut seed = Self([0; 32]);
        OsRng.fill_bytes(&mut seed.0);
        seed
    }

    pub fn signing_public(&self) -> String {
        hex::encode(SigningKey::from_bytes(&self.0).verifying_key().to_bytes())
    }

    pub fn sign(&self, transcript: &[u8]) -> String {
        hex::encode(SigningKey::from_bytes(&self.0).sign(transcript).to_bytes())
    }
}

#[derive(Serialize, Deserialize, ZeroizeOnDrop)]
pub(super) struct ConversationSeed([u8; 32]);

impl ConversationSeed {
    fn fresh() -> Self {
        let mut seed = Self([0; 32]);
        OsRng.fill_bytes(&mut seed.0);
        seed
    }

    pub fn conversation_public(&self) -> String {
        hex::encode(PublicKey::from(&StaticSecret::from(self.0)).to_bytes())
    }
}

const VERSION: u8 = 1;

#[derive(Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub(super) struct Local {
    version: u8,
    pub auth: Seed,
    pub conversation: ConversationSeed,
    pub registration_id: Option<String>,
    pub user_id: Option<String>,
    pub pending_auth: Option<Seed>,
}

impl Local {
    pub fn new() -> Self {
        Self {
            version: VERSION,
            auth: Seed::fresh(),
            conversation: ConversationSeed::fresh(),
            registration_id: None,
            user_id: None,
            pending_auth: None,
        }
    }

    pub fn validate(&self) -> Result<()> {
        ensure!(
            self.version == VERSION,
            "unsupported account Keychain record version"
        );
        ensure!(
            self.user_id.is_none() || self.registration_id.is_some(),
            "missing approved enrollment ID"
        );
        ensure!(
            self.pending_auth.is_none() || self.user_id.is_some(),
            "invalid account Keychain record"
        );
        ensure!(
            self.pending_auth
                .as_ref()
                .is_none_or(|key| key.0 != self.auth.0),
            "rotation uses the same authentication key"
        );
        Ok(())
    }
}
