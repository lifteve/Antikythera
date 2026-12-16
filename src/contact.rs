use crate::protocol::{
    Member, Profile, Sealed, bytes, fingerprint, fresh, new_invite, random, valid_label,
};
use anyhow::{Context, Result, ensure};
use chacha20poly1305::{
    XChaCha20Poly1305, XNonce,
    aead::{Aead, Payload},
};
use ed25519_dalek::{Signature, VerifyingKey};
use serde::{Deserialize, Serialize};

#[derive(Clone, Serialize, Deserialize, PartialEq, Eq)]
pub struct Account {
    pub id: String,
    pub name: String,
    pub sign: String,
    pub dh: String,
}

impl Account {
    pub fn from_profile(p: &Profile) -> Result<Self> {
        let (sign, dh) = p.public_keys()?;
        Ok(Self {
            id: fingerprint(&sign, &dh),
            name: p.label.clone(),
            sign,
            dh,
        })
    }

    fn verify(&self) -> Result<VerifyingKey> {
        valid_label(&self.name)?;
        let _: [u8; 32] = bytes(&self.dh)?;
        ensure!(
            self.id == fingerprint(&self.sign, &self.dh),
            "invalid account fingerprint"
        );
        Ok(VerifyingKey::from_bytes(&bytes(&self.sign)?)?)
    }

    fn verify_sig(&self, payload: &[u8], sig: &str) -> Result<()> {
        self.verify()?
            .verify_strict(payload, &Signature::from_bytes(&bytes(sig)?))?;
        Ok(())
    }
}

#[derive(Clone, Serialize, Deserialize, PartialEq, Eq)]
pub struct Card {
    pub account: Account,
    pub relay: String,
    pub handle: String,
    pub sig: String,
}
impl Card {
    pub fn new(p: &Profile, relay: &str) -> Result<Self> {
        let mut card = Self {
            account: Account::from_profile(p)?,
            relay: relay.into(),
            handle: fresh(),
            sig: String::new(),
        };
        card.sig = p.sign(&card.transcript()?)?;
        Ok(card)
    }

    fn transcript(&self) -> Result<Vec<u8>> {
        Ok(serde_json::to_vec(&(
            "antikythera/contact-card/v1",
            &self.account,
            &self.relay,
            &self.handle,
        ))?)
    }

    pub fn verify(&self) -> Result<()> {
        bytes::<32>(&self.handle)?;
        ensure!(
            !self.relay.is_empty() && self.relay.len() <= 512,
            "invalid contact relay"
        );
        self.account.verify_sig(&self.transcript()?, &self.sig)
    }
}

#[derive(Clone, Serialize, Deserialize)]
pub struct ContactRequest {
    pub id: String,
    pub room: String,
    pub from: Account,
    pub admission: Member,
    pub card: Card,
    pub witness_box: Sealed,
    pub sig: String,
}

#[derive(Clone, Serialize, Deserialize)]
pub struct Pending {
    pub relay: String,
    pub request: ContactRequest,
    pub witness: String,
}
impl Pending {
    pub fn new(relay: &str, p: &Profile, card: Card) -> Result<Self> {
        card.verify()?;
        let witness = new_invite();
        let dm = p.for_dm(&witness, &card.account.id)?;
        let room = dm.room()?;
        let mut request = ContactRequest {
            id: fresh(),
            room,
            from: Account::from_profile(p)?,
            admission: dm.member()?,
            card,
            witness_box: Sealed {
                nonce: String::new(),
                data: String::new(),
            },
            sig: String::new(),
        };
        let aad = request.aad()?;
        let cipher = request.cipher(p, &request.card.account, &aad)?;
        let nonce = random::<24>();
        let data = cipher
            .encrypt(
                XNonce::from_slice(&nonce),
                Payload {
                    msg: &bytes::<32>(&witness)?,
                    aad: &aad,
                },
            )
            .map_err(|_| anyhow::anyhow!("invite encryption failed"))?;
        request.witness_box = Sealed {
            nonce: hex::encode(nonce),
            data: hex::encode(data),
        };
        request.sig = p.sign(&request.signed()?)?;
        Ok(Self {
            relay: relay.to_owned(),
            request,
            witness,
        })
    }
}
impl ContactRequest {
    fn aad(&self) -> Result<Vec<u8>> {
        Ok(serde_json::to_vec(&(
            "antikythera/contact-invite/v1",
            &self.id,
            &self.room,
            &self.from,
            &self.admission,
            &self.card,
        ))?)
    }
    fn signed(&self) -> Result<Vec<u8>> {
        Ok(serde_json::to_vec(&(
            "antikythera/contact-request/v1",
            self.aad()?,
            &self.witness_box,
        ))?)
    }
    fn cipher(&self, p: &Profile, peer: &Account, aad: &[u8]) -> Result<XChaCha20Poly1305> {
        p.contact_cipher(&peer.dh, aad)
    }
    pub fn verify(&self) -> Result<()> {
        bytes::<32>(&self.id)?;
        bytes::<32>(&self.room)?;
        bytes::<24>(&self.witness_box.nonce)?;
        bytes::<48>(&self.witness_box.data)?;
        ensure!(
            self.from.id != self.card.account.id,
            "cannot request yourself"
        );
        self.card.verify()?;
        self.admission.verify(&self.room)?;
        ensure!(
            self.admission.id == self.from.id
                && self.admission.sign == self.from.sign
                && self.admission.dh == self.from.dh
                && self.admission.label == self.from.name,
            "invalid requester admission proof"
        );
        self.from.verify_sig(&self.signed()?, &self.sig)
    }
    pub fn recipient_profile(&self, account: &Profile, expected_sender: &str) -> Result<Profile> {
        self.verify()?;
        ensure!(
            self.from.id == expected_sender,
            "applicant fingerprint mismatch"
        );
        ensure!(
            self.card.account.id == account.id()?,
            "request is not addressed to this identity"
        );
        let aad = self.aad()?;
        let witness = self
            .cipher(account, &self.from, &aad)?
            .decrypt(
                XNonce::from_slice(&bytes::<24>(&self.witness_box.nonce)?),
                Payload {
                    msg: &bytes::<48>(&self.witness_box.data)?,
                    aad: &aad,
                },
            )
            .map_err(|_| anyhow::anyhow!("cannot open DM invitation"))?;
        let profile = account.for_dm(&hex::encode(witness), expected_sender)?;
        ensure!(
            profile.room()? == self.room,
            "invite does not match requested room"
        );
        Ok(profile)
    }
}

#[derive(Clone, Serialize, Deserialize)]
pub struct Accepted {
    pub id: String,
    pub sig: String,
}
impl Accepted {
    fn signed(req: &ContactRequest) -> Result<Vec<u8>> {
        Ok(serde_json::to_vec(&(
            "antikythera/contact-accept/v1",
            &req.id,
            &req.room,
            &req.from.id,
            &req.card.account.id,
            &req.sig,
        ))?)
    }
    pub fn new(p: &Profile, req: &ContactRequest) -> Result<Self> {
        ensure!(
            p.id()? == req.card.account.id,
            "only the recipient may accept"
        );
        Ok(Self {
            id: req.id.clone(),
            sig: p.sign(&Self::signed(req)?)?,
        })
    }
    pub fn verify(&self, req: &ContactRequest) -> Result<()> {
        ensure!(self.id == req.id, "approval references another request");
        req.card.account.verify_sig(&Self::signed(req)?, &self.sig)
    }
}

#[derive(Clone, Serialize, Deserialize)]
#[serde(tag = "op", rename_all = "snake_case")]
pub enum Operation {
    Offer { card: Card },
    Request { request: Box<ContactRequest> },
    List,
    Read { id: String },
    Accept { acceptance: Accepted },
}
#[derive(Serialize, Deserialize)]
pub struct Call {
    pub who: Account,
    pub nonce: String,
    pub operation: Operation,
    pub sig: String,
}
impl Call {
    pub fn new(p: &Profile, nonce: String, operation: Operation) -> Result<Self> {
        let mut call = Self {
            who: Account::from_profile(p)?,
            nonce,
            operation,
            sig: String::new(),
        };
        call.sig = p.sign(&call.transcript()?)?;
        Ok(call)
    }
    fn transcript(&self) -> Result<Vec<u8>> {
        Ok(serde_json::to_vec(&(
            "antikythera/contact-command/v1",
            &self.who,
            &self.nonce,
            &self.operation,
        ))?)
    }
    pub fn verify(&self) -> Result<()> {
        bytes::<32>(&self.nonce)?;
        self.who.verify_sig(&self.transcript()?, &self.sig)
    }
}

#[derive(Serialize, Deserialize)]
pub struct Status {
    pub request: ContactRequest,
    pub acceptance: Option<Accepted>,
}
impl Status {
    pub fn verify(&self) -> Result<()> {
        self.request.verify()?;
        if let Some(approval) = &self.acceptance {
            approval.verify(&self.request)?;
        }
        Ok(())
    }
    pub fn is_participant(&self, id: &str) -> Result<()> {
        ensure!(
            id == self.request.from.id || id == self.request.card.account.id,
            "request not addressed to this account"
        );
        Ok(())
    }
    pub fn verify_saved(&self, saved: &Pending, p: &Profile) -> Result<Profile> {
        self.verify()?;
        ensure!(
            self.request.sig == saved.request.sig && p.id()? == self.request.from.id,
            "unexpected request"
        );
        self.acceptance
            .as_ref()
            .context("request still awaiting the recipient's approval")?;
        let profile = p.for_dm(&saved.witness, &self.request.card.account.id)?;
        ensure!(
            profile.room()? == self.request.room,
            "saved invite does not match the approved room"
        );
        Ok(profile)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn contact_signatures_pin_peer_request_and_room() -> Result<()> {
        let alice = Profile::new(new_invite(), "Alice".into())?;
        let bob = Profile::new(new_invite(), "Bob".into())?;
        let eve = Profile::new(new_invite(), "Eve".into())?;
        let relay = "https://relay.example/";
        let card = Card::new(&bob, relay)?;
        let pending = Pending::new(relay, &alice, card.clone())?;
        let req = &pending.request;
        req.verify()?;
        assert!(req.recipient_profile(&eve, &alice.id()?).is_err());
        assert!(req.recipient_profile(&bob, &eve.id()?).is_err());
        let dm = req.recipient_profile(&bob, &alice.id()?)?;
        assert_eq!(dm.witness, pending.witness);
        assert_eq!(dm.dm_peer, Some(alice.id()?));
        assert!(Accepted::new(&alice, req).is_err());
        assert!(Accepted::new(&eve, req).is_err());
        let approval = Accepted::new(&bob, req)?;
        approval.verify(req)?;
        let another = Pending::new(relay, &alice, card)?;
        assert!(approval.verify(&another.request).is_err());
        let mut tampered = req.clone();
        tampered.room = fresh();
        assert!(tampered.verify().is_err());
        tampered = req.clone();
        tampered.witness_box.data = "01".repeat(48);
        assert!(tampered.verify().is_err());
        tampered = req.clone();
        tampered.card.relay = "https://other.example/".into();
        assert!(tampered.verify().is_err());
        let call = Call::new(&alice, fresh(), Operation::List)?;
        call.verify()?;
        let changed = Call {
            operation: Operation::Read { id: req.id.clone() },
            ..call
        };
        assert!(changed.verify().is_err());
        Ok(())
    }
}
