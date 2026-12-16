use crate::protocol::{Member, Message, Profile, bytes, random};
use anyhow::{Context, Result, ensure};
use base64::{Engine, engine::general_purpose::STANDARD};
use chacha20poly1305::{
    KeyInit, XChaCha20Poly1305, XNonce,
    aead::{Aead, Payload},
};
use hkdf::Hkdf;
use md5::Md5;
use serde::{Deserialize, Serialize};
use sha2::{Digest, Sha256};
use std::io::Read;

pub const CHUNK: usize = 10 * 1024 * 1024;
pub const MAX_COUNT: usize = 100;
pub fn sha(data: &[u8]) -> String {
    hex::encode(Sha256::digest(data))
}
pub fn md5(data: &[u8]) -> String {
    STANDARD.encode(Md5::digest(data))
}

#[derive(Clone, Debug, Deserialize, Serialize, PartialEq, Eq)]
pub struct Plan {
    pub id: String,
    pub count: usize,
    pub ciphertext_size: u64,
}
impl Plan {
    pub fn validate(&self) -> Result<()> {
        let _: [u8; 32] = bytes(&self.id)?;
        ensure!((1..=MAX_COUNT).contains(&self.count), "invalid chunk count");
        let tag = 16 * self.count as u64;
        let minimum = (self.count as u64 - 1) * CHUNK as u64 + tag;
        ensure!(
            self.ciphertext_size >= minimum
                && self.ciphertext_size <= self.count as u64 * CHUNK as u64 + tag,
            "invalid file size"
        );
        ensure!(
            self.count == 1 || self.ciphertext_size > minimum,
            "empty final chunk"
        );
        Ok(())
    }
    pub fn length(&self, index: usize) -> Result<u64> {
        ensure!(index < self.count, "chunk index out of range");
        if index + 1 == self.count {
            Ok(self.ciphertext_size - index as u64 * (CHUNK as u64 + 16))
        } else {
            Ok(CHUNK as u64 + 16)
        }
    }
}

#[derive(Clone, Deserialize, Serialize, PartialEq, Eq, Debug)]
pub struct Manifest {
    pub name: String,
    pub size: u64,
    pub count: usize,
    pub sha256: String,
}
impl Manifest {
    pub fn verify(&self, plan: &Plan) -> Result<()> {
        let _: [u8; 32] = bytes(&self.sha256)?;
        ensure!(
            self.count == plan.count && self.size == plan.ciphertext_size - 16 * plan.count as u64,
            "manifest does not match object layout"
        );
        ensure!(
            !self.name.is_empty()
                && self.name.len() <= 255
                && !self.name.chars().any(char::is_control),
            "invalid source name"
        );
        Ok(())
    }
}
#[derive(Clone, Deserialize, Serialize)]
pub struct Resume {
    pub plan: Plan,
    pub manifest: Manifest,
    pub source_digests: Vec<String>,
    pub key: String,
    pub profile_id: String,
    pub relay: String,
}
pub fn fingerprint(
    mut input: impl Read,
    size: u64,
    name: String,
) -> Result<(Manifest, Vec<String>)> {
    ensure!(size <= (CHUNK * MAX_COUNT) as u64, "file too large");
    let count = (size as usize).div_ceil(CHUNK).max(1);
    let mut full = Sha256::new();
    let mut digests = Vec::with_capacity(count);
    for index in 0..count {
        let need = if index + 1 == count {
            size as usize - index * CHUNK
        } else {
            CHUNK
        };
        let mut chunk = vec![0; need];
        input
            .read_exact(&mut chunk)
            .context("source shortened while reading")?;
        digests.push(sha(&chunk));
        full.update(&chunk);
    }
    ensure!(input.read(&mut [0])? == 0, "source grew while reading");
    Ok((
        Manifest {
            name,
            size,
            count,
            sha256: hex::encode(full.finalize()),
        },
        digests,
    ))
}
pub fn read_chunk(input: &mut impl Read, state: &Resume, i: usize) -> Result<Vec<u8>> {
    let mut chunk = vec![0; state.plan.length(i)? as usize - 16];
    input.read_exact(&mut chunk)?;
    ensure!(
        state
            .source_digests
            .get(i)
            .is_some_and(|hash| hash == &sha(&chunk)),
        "source changed; use a new upload state"
    );
    Ok(chunk)
}

#[derive(Clone, Deserialize, Serialize)]
pub struct Blob {
    pub nonce: String,
    pub data: String,
}
fn cipher(secret: &[u8; 32], domain: &[u8]) -> XChaCha20Poly1305 {
    let mut key = [0; 32];
    Hkdf::<Sha256>::new(Some(b"antikythera/attachments/v1"), secret)
        .expand(domain, &mut key)
        .expect("32-byte HKDF output");
    XChaCha20Poly1305::new((&key).into())
}
pub fn seal(secret: &[u8; 32], domain: &[u8], context: &[u8], plaintext: &[u8]) -> Result<Blob> {
    let nonce = random::<24>();
    Ok(Blob {
        nonce: hex::encode(nonce),
        data: hex::encode(aead(secret, domain, context, &nonce, plaintext, true)?),
    })
}
pub fn unseal(
    secret: &[u8; 32],
    domain: &[u8],
    context: &[u8],
    encrypted: &Blob,
) -> Result<Vec<u8>> {
    aead(
        secret,
        domain,
        context,
        &bytes(&encrypted.nonce)?,
        &hex::decode(&encrypted.data)?,
        false,
    )
}
fn aead(
    key: &[u8; 32],
    domain: &[u8],
    aad: &[u8],
    nonce: &[u8; 24],
    data: &[u8],
    send: bool,
) -> Result<Vec<u8>> {
    let cipher = cipher(key, domain);
    let payload = Payload { msg: data, aad };
    if send {
        cipher.encrypt(XNonce::from_slice(nonce), payload)
    } else {
        cipher.decrypt(XNonce::from_slice(nonce), payload)
    }
    .map_err(|_| anyhow::anyhow!("attachment authentication failed"))
}
pub fn chunk(
    key: &[u8; 32],
    room: &str,
    plan: &Plan,
    index: usize,
    data: &[u8],
    encrypt: bool,
) -> Result<Vec<u8>> {
    let mut nonce = [0; 24];
    nonce[16..].copy_from_slice(&(index as u64).to_be_bytes());
    let aad = serde_json::to_vec(&(
        room,
        &plan.id,
        index,
        index + 1 == plan.count,
        plan.length(index)?,
    ))?;
    let domain = serde_json::to_vec(&("chunk", room, &plan.id))?;
    aead(key, &domain, &aad, &nonce, data, encrypt)
}
pub fn manifest_aad(room: &str, plan: &Plan) -> Result<Vec<u8>> {
    Ok(serde_json::to_vec(&(room, plan))?)
}
pub fn wrap_aad(room: &str, plan: &Plan, epoch: i64) -> Result<Vec<u8>> {
    Ok(serde_json::to_vec(&(room, plan, epoch))?)
}

#[derive(Clone, Debug, Deserialize, Serialize, PartialEq, Eq)]
pub struct ChunkSpec {
    pub md5: String,
    pub sha256: String,
}
impl ChunkSpec {
    pub fn from_cipher(data: &[u8]) -> Self {
        Self {
            md5: md5(data),
            sha256: sha(data),
        }
    }
    pub fn validate(&self) -> Result<()> {
        let d = STANDARD.decode(&self.md5)?;
        ensure!(
            d.len() == 16 && STANDARD.encode(d) == self.md5,
            "invalid checksum"
        );
        let _: [u8; 32] = bytes(&self.sha256)?;
        Ok(())
    }
    pub fn etag(&self) -> Result<String> {
        Ok(hex::encode(STANDARD.decode(&self.md5)?))
    }
}

#[derive(Clone, Deserialize, Serialize)]
pub struct Publication {
    pub plan: Plan,
    pub epoch: i64,
    pub sender: Member,
    pub wrap: Blob,
    pub manifest: Blob,
    pub stored_digest: String,
    pub signature: String,
}
impl Publication {
    fn signed(&self, room: &str) -> Result<Vec<u8>> {
        Ok(serde_json::to_vec(&(
            "antikythera/publication/v1",
            room,
            &self.plan,
            self.epoch,
            &self.sender.id,
            &self.wrap,
            &self.manifest,
            &self.stored_digest,
        ))?)
    }
    pub fn sign(&mut self, profile: &Profile) -> Result<()> {
        self.signature = profile.sign(&self.signed(&profile.room()?)?)?;
        Ok(())
    }
    pub fn verify(&self, room: &str) -> Result<()> {
        self.plan.validate()?;
        self.sender.verify(room)?;
        ensure!(
            self.epoch > 0
                && self.wrap.data.len() == 96
                && (32..=4096).contains(&self.manifest.data.len()),
            "invalid publication"
        );
        let _: [u8; 24] = bytes(&self.wrap.nonce)?;
        let _: [u8; 24] = bytes(&self.manifest.nonce)?;
        let _: [u8; 32] = bytes(&self.stored_digest)?;
        ensure!(
            hex::decode(&self.wrap.data).is_ok() && hex::decode(&self.manifest.data).is_ok(),
            "invalid publication encoding"
        );
        self.sender.verify_sig(&self.signed(room)?, &self.signature)
    }
}
#[derive(Serialize, Deserialize)]
pub struct Publish {
    pub publication: Publication,
    pub chunks: Vec<ChunkSpec>,
}
#[derive(Serialize, Deserialize)]
pub struct Started {
    pub cursor: Option<i64>,
}
#[derive(Clone, Serialize, Deserialize)]
pub struct Notice {
    pub cursor: i64,
    pub attachment: String,
    pub epoch: i64,
    pub sender: String,
}
#[derive(Clone, Serialize, Deserialize)]
pub struct SignedObject {
    pub url: String,
    pub headers: std::collections::BTreeMap<String, String>,
}
#[derive(Serialize, Deserialize)]
pub struct UploadUrl {
    pub put: Option<SignedObject>,
}

#[derive(Clone, Serialize, Deserialize)]
pub struct Epoch {
    pub number: i64,
    pub owner: Member,
    pub envelopes: Message,
    pub signature: String,
}
impl Epoch {
    fn signed(&self, room: &str) -> Result<Vec<u8>> {
        Ok(serde_json::to_vec(&(
            "antikythera/epoch/v1",
            room,
            self.number,
            &self.owner.id,
            &self.envelopes,
        ))?)
    }
    pub fn make(owner: &Profile, number: i64, keys: &[Member]) -> Result<Self> {
        let secret = random::<32>();
        let mut value = Self {
            number,
            owner: owner.member()?,
            envelopes: Message::encrypt(owner, keys, &secret_to_text(number, &secret)?)?,
            signature: String::new(),
        };
        value.signature = owner.sign(&value.signed(&owner.room()?)?)?;
        Ok(value)
    }
    pub fn verify(&self, room: &str) -> Result<()> {
        ensure!(
            self.number > 0 && self.envelopes.boxes.contains_key(&self.owner.id),
            "invalid epoch owner"
        );
        self.owner.verify(room)?;
        self.envelopes.verify(room, &self.owner)?;
        self.owner.verify_sig(&self.signed(room)?, &self.signature)
    }
    pub fn key(&self, profile: &Profile) -> Result<[u8; 32]> {
        self.verify(&profile.room()?)?;
        let data = self
            .envelopes
            .decrypt(profile, &self.owner)?
            .context("no epoch key for this member")?;
        let (number, s): (i64, String) = serde_json::from_str(&data)?;
        ensure!(number == self.number, "epoch key mismatch");
        bytes(&s)
    }
}
fn secret_to_text(number: i64, key: &[u8; 32]) -> Result<Vec<u8>> {
    Ok(serde_json::to_vec(&(number, hex::encode(key)))?)
}
#[derive(Serialize, Deserialize)]
pub struct Editor {
    pub active: i64,
    pub candidates: Vec<Member>,
    #[serde(default, skip_serializing_if = "std::collections::BTreeMap::is_empty")]
    pub account_user_ids: std::collections::BTreeMap<String, String>,
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn authenticated_chunk_context_and_empty_file() -> Result<()> {
        let key = random();
        let plan = Plan {
            id: crate::protocol::fresh(),
            count: 2,
            ciphertext_size: (CHUNK + 1 + 32) as u64,
        };
        plan.validate()?;
        let data = chunk(&key, "room-A", &plan, 1, b"x", true)?;
        assert_eq!(chunk(&key, "room-A", &plan, 1, &data, false)?, b"x");
        assert_eq!(chunk(&key, "room-A", &plan, 1, b"x", true)?, data);
        assert!(chunk(&key, "room-A", &plan, 0, &data, false).is_err());
        assert!(chunk(&key, "room-B", &plan, 1, &data, false).is_err());
        let other = Plan {
            id: crate::protocol::fresh(),
            ..plan.clone()
        };
        assert!(chunk(&key, "room-A", &other, 1, &data, false).is_err());
        let altered = Plan {
            ciphertext_size: plan.ciphertext_size + 1,
            ..plan
        };
        assert!(chunk(&key, "room-A", &altered, 1, &data, false).is_err());
        let (empty, digests) = fingerprint(&b""[..], 0, "empty".into())?;
        assert_eq!(empty.count, 1);
        assert_eq!(digests, vec![sha(b"")]);
        Ok(())
    }

    #[test]
    fn epoch_keys_only_for_authorized_profiles() -> Result<()> {
        let invite = crate::protocol::new_invite();
        let owner = Profile::new(invite.clone(), "Owner".into())?;
        let member = Profile::new(invite.clone(), "Member".into())?;
        let newcomer = Profile::new(invite, "Newcomer".into())?;
        let first = Epoch::make(&owner, 1, &[owner.member()?, member.member()?])?;
        assert_eq!(first.key(&owner)?, first.key(&member)?);
        assert!(first.key(&newcomer).is_err());
        let mut second = Epoch::make(&owner, 2, &[owner.member()?, newcomer.member()?])?;
        assert!(second.key(&member).is_err());
        assert_ne!(second.key(&newcomer)?, first.key(&owner)?);
        second.number = 3;
        assert!(second.key(&owner).is_err());
        Ok(())
    }
}
