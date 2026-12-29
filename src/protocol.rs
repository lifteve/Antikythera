use anyhow::{Context, Result, ensure};
use chacha20poly1305::{
    KeyInit, XChaCha20Poly1305, XNonce,
    aead::{Aead, Payload},
};
use curve25519_dalek::{
    constants::RISTRETTO_BASEPOINT_POINT as G, ristretto::CompressedRistretto, scalar::Scalar,
    traits::IsIdentity,
};
use ed25519_dalek::{Signature, Signer, SigningKey, VerifyingKey};
use hkdf::Hkdf;
use rand::{RngCore, rngs::OsRng};
use serde::{Deserialize, Serialize};
use sha2::{Digest, Sha256, Sha512};
use std::collections::BTreeMap;
use x25519_dalek::{PublicKey, StaticSecret};

pub const MAX_MEMBERS: usize = 16;
pub const MAX_TEXT: usize = 4096;
pub fn random<const N: usize>() -> [u8; N] {
    let mut b = [0; N];
    OsRng.fill_bytes(&mut b);
    b
}
pub fn fresh() -> String {
    hex::encode(random::<32>())
}
pub fn bytes<const N: usize>(s: &str) -> Result<[u8; N]> {
    let mut b = [0; N];
    hex::decode_to_slice(s, &mut b).context("invalid hex/length")?;
    ensure!(s == hex::encode(b), "noncanonical hex");
    Ok(b)
}
fn scalar(s: &str) -> Result<Scalar> {
    Option::from(Scalar::from_canonical_bytes(bytes(s)?)).context("invalid scalar")
}
fn challenge(room: &str, id: &str, label: &str, a: &str) -> Scalar {
    let transcript = serde_json::to_vec(&("antikythera/admission/v1", room, id, label, a))
        .expect("serializable");
    Scalar::from_bytes_mod_order_wide(&Sha512::digest(transcript).into())
}
pub fn new_invite() -> String {
    hex::encode(Scalar::from_bytes_mod_order_wide(&random()).to_bytes())
}

#[derive(Serialize, Deserialize, Debug, Clone)]
pub struct Profile {
    pub witness: String,
    pub signing: String,
    pub exchange: String,
    pub label: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub dm_peer: Option<String>,
}
impl Profile {
    pub fn new(witness: String, label: String) -> Result<Self> {
        ensure!(scalar(&witness)? != Scalar::ZERO, "invalid invitation");
        valid_label(&label)?;
        Ok(Self {
            witness,
            label,
            signing: fresh(),
            exchange: fresh(),
            dm_peer: None,
        })
    }
    fn signing(&self) -> Result<SigningKey> {
        Ok(SigningKey::from_bytes(&bytes(&self.signing)?))
    }
    fn exchange(&self) -> Result<StaticSecret> {
        Ok(StaticSecret::from(bytes(&self.exchange)?))
    }
    pub(crate) fn public_keys(&self) -> Result<(String, String)> {
        Ok((
            hex::encode(self.signing()?.verifying_key().to_bytes()),
            hex::encode(PublicKey::from(&self.exchange()?).to_bytes()),
        ))
    }
    pub(crate) fn for_dm(&self, witness: &str, peer: &str) -> Result<Self> {
        ensure!(scalar(witness)? != Scalar::ZERO, "invalid invitation");
        bytes::<32>(peer)?;
        ensure!(self.id()? != peer, "DM peer cannot be self");
        Ok(Self {
            witness: witness.into(),
            dm_peer: Some(peer.into()),
            ..self.clone()
        })
    }
    pub(crate) fn contact_cipher(&self, dh: &str, info: &[u8]) -> Result<XChaCha20Poly1305> {
        pair_with_domain(self, dh, b"antikythera/contact-key/v1", info)
    }
    pub fn room(&self) -> Result<String> {
        Ok(hex::encode(
            (scalar(&self.witness)? * G).compress().to_bytes(),
        ))
    }
    pub fn id(&self) -> Result<String> {
        Ok(fingerprint(
            &hex::encode(self.signing()?.verifying_key().to_bytes()),
            &hex::encode(PublicKey::from(&self.exchange()?).to_bytes()),
        ))
    }
    pub fn member(&self) -> Result<Member> {
        let room = self.room()?;
        let id = self.id()?;
        let r = Scalar::from_bytes_mod_order_wide(&random());
        let a = hex::encode((r * G).compress().to_bytes());
        let z = r + challenge(&room, &id, &self.label, &a) * scalar(&self.witness)?;
        Ok(Member {
            id,
            label: self.label.clone(),
            sign: hex::encode(self.signing()?.verifying_key().to_bytes()),
            dh: hex::encode(PublicKey::from(&self.exchange()?).to_bytes()),
            a,
            z: hex::encode(z.to_bytes()),
        })
    }
    pub fn sign_auth(&self, nonce: &str) -> Result<String> {
        self.sign(&auth_bytes(&self.room()?, &self.id()?, nonce)?)
    }
    pub(crate) fn sign(&self, bytes: &[u8]) -> Result<String> {
        Ok(hex::encode(self.signing()?.sign(bytes).to_bytes()))
    }
}
pub fn valid_label(s: &str) -> Result<()> {
    ensure!(
        !s.trim().is_empty() && s.len() <= 64 && !s.chars().any(char::is_control),
        "invalid label"
    );
    Ok(())
}
pub(crate) fn fingerprint(sign: &str, dh: &str) -> String {
    hex::encode(Sha256::digest(
        [
            b"antikythera/id/v1".as_slice(),
            sign.as_bytes(),
            dh.as_bytes(),
        ]
        .concat(),
    ))
}
#[derive(Serialize, Deserialize, Debug, Clone)]
pub struct Member {
    pub id: String,
    pub label: String,
    pub sign: String,
    pub dh: String,
    pub a: String,
    pub z: String,
}
impl Member {
    pub fn verify(&self, room: &str) -> Result<()> {
        valid_label(&self.label)?;
        VerifyingKey::from_bytes(&bytes(&self.sign)?)?;
        let _: [u8; 32] = bytes(&self.dh)?;
        ensure!(
            self.id == fingerprint(&self.sign, &self.dh),
            "member fingerprint mismatch"
        );
        let p = CompressedRistretto(bytes(room)?)
            .decompress()
            .context("invalid room commitment")?;
        let a = CompressedRistretto(bytes(&self.a)?)
            .decompress()
            .context("invalid proof commitment")?;
        ensure!(!p.is_identity() && !a.is_identity(), "identity point");
        ensure!(
            scalar(&self.z)? * G == a + challenge(room, &self.id, &self.label, &self.a) * p,
            "invalid admission proof"
        );
        Ok(())
    }
    pub fn verify_sig(&self, payload: &[u8], sig: &str) -> Result<()> {
        VerifyingKey::from_bytes(&bytes(&self.sign)?)?
            .verify_strict(payload, &Signature::from_bytes(&bytes(sig)?))?;
        Ok(())
    }
}
pub fn auth_bytes(room: &str, id: &str, nonce: &str) -> Result<Vec<u8>> {
    Ok(serde_json::to_vec(&(
        "antikythera/auth/v1",
        room,
        id,
        nonce,
    ))?)
}
#[derive(Serialize, Deserialize)]
pub struct Auth {
    pub room: String,
    pub nonce: String,
    pub member: Member,
    pub sig: String,
}
#[derive(Serialize, Deserialize, Clone)]
pub struct Sealed {
    pub nonce: String,
    pub data: String,
}
#[derive(Serialize, Deserialize, Clone)]
pub struct Message {
    pub id: String,
    pub sender: String,
    pub boxes: BTreeMap<String, Sealed>,
    pub sig: String,
}
impl Message {
    fn signed(&self, room: &str) -> Result<Vec<u8>> {
        Ok(serde_json::to_vec(&(
            "antikythera/message/v1",
            room,
            &self.id,
            &self.sender,
            &self.boxes,
        ))?)
    }
    pub fn verify(&self, room: &str, sender: &Member) -> Result<()> {
        let _: [u8; 32] = bytes(&self.id)?;
        ensure!(
            self.sender == sender.id && !self.boxes.is_empty() && self.boxes.len() <= MAX_MEMBERS,
            "invalid message"
        );
        for (id, b) in &self.boxes {
            let _: [u8; 32] = bytes(id)?;
            let _: [u8; 24] = bytes(&b.nonce)?;
            ensure!(
                b.data.len() >= 32 && b.data.len() <= 2 * (MAX_TEXT + 16),
                "invalid ciphertext length"
            );
            ensure!(
                b.data.len() % 2 == 0
                    && b.data
                        .bytes()
                        .all(|c| c.is_ascii_digit() || (b'a'..=b'f').contains(&c)),
                "invalid ciphertext encoding"
            );
        }
        sender.verify_sig(&self.signed(room)?, &self.sig)
    }
    pub fn encrypt(profile: &Profile, roster: &[Member], data: &[u8]) -> Result<Self> {
        ensure!(
            !data.is_empty() && data.len() <= MAX_TEXT,
            "message must be 1 to {MAX_TEXT} bytes"
        );
        let room = profile.room()?;
        let mut m = Self {
            id: fresh(),
            sender: profile.id()?,
            boxes: BTreeMap::new(),
            sig: String::new(),
        };
        ensure!(
            !roster.is_empty() && roster.len() <= MAX_MEMBERS,
            "invalid roster size"
        );
        for peer in roster {
            peer.verify(&room)?;
            let nonce = random::<24>();
            let info = aad(&room, &m.id, &m.sender, &peer.id)?;
            let cipher = pair(profile, peer, &info)?;
            let data = cipher
                .encrypt(
                    XNonce::from_slice(&nonce),
                    Payload {
                        msg: data,
                        aad: &info,
                    },
                )
                .map_err(|_| anyhow::anyhow!("encrypt failed"))?;
            ensure!(
                m.boxes
                    .insert(
                        peer.id.clone(),
                        Sealed {
                            nonce: hex::encode(nonce),
                            data: hex::encode(data)
                        }
                    )
                    .is_none(),
                "duplicate roster member"
            );
        }
        ensure!(
            m.boxes.contains_key(&m.sender),
            "roster missing own identity"
        );
        m.sig = profile.sign(&m.signed(&room)?)?;
        Ok(m)
    }
    pub fn decrypt(&self, profile: &Profile, sender: &Member) -> Result<Option<String>> {
        let room = profile.room()?;
        let id = profile.id()?;
        sender.verify(&room)?;
        self.verify(&room, sender)?;
        let Some(b) = self.boxes.get(&id) else {
            return Ok(None);
        };
        let info = aad(&room, &self.id, &self.sender, &id)?;
        let data = hex::decode(&b.data)?;
        let p = pair(profile, sender, &info)?
            .decrypt(
                XNonce::from_slice(&bytes::<24>(&b.nonce)?),
                Payload {
                    msg: &data,
                    aad: &info,
                },
            )
            .map_err(|_| anyhow::anyhow!("decrypt failed"))?;
        Ok(Some(String::from_utf8(p)?))
    }
}
fn aad(room: &str, id: &str, sender: &str, recipient: &str) -> Result<Vec<u8>> {
    Ok(serde_json::to_vec(&(
        "antikythera/box/v1",
        room,
        id,
        sender,
        recipient,
    ))?)
}
fn pair(me: &Profile, peer: &Member, info: &[u8]) -> Result<XChaCha20Poly1305> {
    pair_with_domain(me, &peer.dh, b"antikythera/key/v1", info)
}

fn pair_with_domain(
    me: &Profile,
    public_dh: &str,
    domain: &[u8],
    info: &[u8],
) -> Result<XChaCha20Poly1305> {
    let dh = me
        .exchange()?
        .diffie_hellman(&PublicKey::from(bytes(public_dh)?));
    ensure!(dh.was_contributory(), "non-contributory exchange");
    let mut key = [0; 32];
    Hkdf::<Sha256>::new(Some(domain), dh.as_bytes())
        .expand(info, &mut key)
        .map_err(|_| anyhow::anyhow!("KDF failed"))?;
    Ok(XChaCha20Poly1305::new((&key).into()))
}
#[derive(Serialize, Deserialize)]
pub struct Entry {
    pub cursor: i64,
    pub sender: Member,
    pub message: Message,
}
#[derive(Serialize, Deserialize)]
pub struct Nonce {
    pub nonce: String,
}
#[derive(Serialize, Deserialize)]
pub struct Session {
    pub token: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub remaining_ms: Option<u64>,
}
#[derive(Serialize, Deserialize)]
pub struct Posted {
    pub cursor: i64,
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn protocol_round_trip_and_tamper() -> Result<()> {
        let invite = new_invite();
        let alice = Profile::new(invite.clone(), "alice".into())?;
        let bob = Profile::new(invite.clone(), "bob".into())?;
        let carol = Profile::new(invite, "carol".into())?;
        let a = alice.member()?;
        let b = bob.member()?;
        let room = alice.room()?;
        let mut wrong = b.clone();
        wrong.dh = fresh();
        assert!(wrong.verify(&room).is_err());
        let mut wrong = b.clone();
        wrong.label = "fake".into();
        assert!(wrong.verify(&room).is_err());
        assert!(
            b.verify(&Profile::new(new_invite(), "else".into())?.room()?)
                .is_err()
        );
        b.verify_sig(
            &auth_bytes(&room, &b.id, "nonce")?,
            &bob.sign_auth("nonce")?,
        )?;
        assert!(
            b.verify_sig(
                &auth_bytes(&room, &b.id, "other")?,
                &bob.sign_auth("nonce")?
            )
            .is_err()
        );
        let mut message = Message::encrypt(&alice, &[a.clone(), b.clone()], b"secret")?;
        assert_eq!(message.decrypt(&bob, &a)?.as_deref(), Some("secret"));
        assert_eq!(message.decrypt(&alice, &a)?.as_deref(), Some("secret"));
        assert!(message.decrypt(&carol, &a)?.is_none());
        assert!(!serde_json::to_string(&message)?.contains("secret"));
        message.boxes.values_mut().next().unwrap().nonce = hex::encode(random::<24>());
        assert!(message.decrypt(&bob, &a).is_err());
        let mut low = b;
        low.dh = hex::encode([0; 32]);
        assert!(pair(&alice, &low, b"t").is_err());
        Ok(())
    }
}
