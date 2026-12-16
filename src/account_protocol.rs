//! Wire types and signature transcript for the opt-in account-only relay.
use anyhow::{Result, ensure};
use serde::{Deserialize, Serialize};

#[derive(Clone, Copy, Debug, Deserialize, Eq, PartialEq, Serialize)]
#[serde(rename_all = "snake_case")]
pub enum Purpose {
    Register,
    RegistrationStatus,
    Login,
    Rotate,
}

#[derive(Clone, Copy, Debug, Eq, PartialEq, Serialize)]
#[serde(rename_all = "snake_case")]
pub enum ProofRole {
    Current,
    New,
}

#[derive(Deserialize, Serialize)]
#[serde(deny_unknown_fields)]
pub struct ChallengeRequest {
    pub purpose: Purpose,
    pub signing_key: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub new_signing_key: Option<String>,
}

#[derive(Deserialize, Serialize)]
pub struct Challenge {
    pub nonce: String,
}

#[derive(Deserialize, Serialize)]
#[serde(deny_unknown_fields)]
pub struct Proof {
    pub signing_key: String,
    pub nonce: String,
    pub signature: String,
}

#[derive(Clone, Copy, Debug, Deserialize, Eq, PartialEq, Serialize)]
#[serde(rename_all = "snake_case")]
pub enum RegistrationStatus {
    Pending,
    Approved,
}

#[derive(Deserialize, Serialize)]
pub struct Registration {
    pub registration_id: String,
    pub status: RegistrationStatus,
}

#[derive(Deserialize, Serialize)]
pub struct Session {
    pub token: String,
    pub user_id: String,
}

#[derive(Deserialize, Serialize)]
pub struct Account {
    pub user_id: String,
    pub signing_key: String,
}

#[derive(Deserialize, Serialize)]
pub struct Approval {
    pub registration_id: String,
    pub user_id: String,
    pub status: RegistrationStatus,
}

#[derive(Deserialize, Serialize)]
#[serde(deny_unknown_fields)]
pub struct Rotation {
    pub signing_key: String,
    pub new_signing_key: String,
    pub nonce: String,
    pub signature: String,
    pub new_signature: String,
}

/// Compact JSON tuple. The operation, both rotation keys, and proof role are
/// independently bound; the rotation witness cannot authorize another purpose.
pub fn transcript(
    purpose: Purpose,
    signing_key: &str,
    nonce: &str,
    new_signing_key: Option<&str>,
    role: ProofRole,
) -> Result<Vec<u8>> {
    ensure!(
        (purpose == Purpose::Rotate) == new_signing_key.is_some(),
        "incorrect key count for proof purpose"
    );
    ensure!(
        role == ProofRole::Current || purpose == Purpose::Rotate,
        "unexpected proof role"
    );
    Ok(serde_json::to_vec(&(
        "antikythera/account-auth/v2",
        purpose,
        signing_key,
        nonce,
        new_signing_key,
        role,
    ))?)
}

/// A managed room proof is not reusable with another account's bearer.
pub fn room_grant_transcript(
    room: &str,
    member: &str,
    nonce: &str,
    account_user_id: &str,
) -> Result<Vec<u8>> {
    Ok(serde_json::to_vec(&(
        "antikythera/managed-room-grant/v1",
        room,
        member,
        nonce,
        account_user_id,
    ))?)
}
