use crate::{
    attachment::{Blob, Epoch, seal, unseal},
    protocol::{MAX_TEXT, Member, Profile, bytes, fresh},
};
use anyhow::{Result, ensure};
use serde::{Deserialize, Serialize};

const KEY_DOMAIN: &[u8] = b"antikythera/group-text-key/v1";

#[derive(Deserialize, Serialize)]
#[serde(deny_unknown_fields)]
pub struct GroupText {
    pub id: String,
    pub sender: String,
    pub epoch: i64,
    pub body: Blob,
    pub sig: String,
}

#[derive(Deserialize, Serialize)]
pub struct GroupEntry {
    pub cursor: i64,
    pub sender: Member,
    pub group: GroupText,
}

impl GroupText {
    pub fn encrypt(profile: &Profile, epoch: &Epoch, plaintext: &[u8]) -> Result<Self> {
        ensure!(
            (1..=MAX_TEXT).contains(&plaintext.len()),
            "invalid text length"
        );
        std::str::from_utf8(plaintext)?;
        let room = profile.room()?;
        let id = fresh();
        let sender = profile.id()?;
        let ctx = context(&room, &id, &sender, epoch.number)?;
        let body = seal(&epoch.key(profile)?, KEY_DOMAIN, &ctx, plaintext)?;
        let mut message = Self {
            id,
            sender,
            epoch: epoch.number,
            body,
            sig: String::new(),
        };
        message.sig = profile.sign(&message.signed(&room)?)?;
        Ok(message)
    }

    pub fn verify(&self, room: &str, sender: &Member) -> Result<()> {
        let _: [u8; 32] = bytes(&self.id)?;
        let _: [u8; 24] = bytes(&self.body.nonce)?;
        ensure!(
            self.epoch > 0 && self.sender == sender.id,
            "invalid group sender/epoch"
        );
        ensure!(
            (34..=2 * (MAX_TEXT + 16)).contains(&self.body.data.len())
                && self.body.data.len().is_multiple_of(2)
                && self
                    .body
                    .data
                    .bytes()
                    .all(|c| c.is_ascii_digit() || (b'a'..=b'f').contains(&c)),
            "invalid group ciphertext encoding"
        );
        sender.verify(room)?;
        sender.verify_sig(&self.signed(room)?, &self.sig)
    }

    pub fn decrypt(&self, profile: &Profile, epoch: &Epoch, sender: &Member) -> Result<String> {
        let room = profile.room()?;
        self.verify(&room, sender)?;
        ensure!(
            self.epoch == epoch.number && epoch.envelopes.boxes.contains_key(&sender.id),
            "sender is not in the message epoch"
        );
        let ctx = context(&room, &self.id, &self.sender, self.epoch)?;
        Ok(String::from_utf8(unseal(
            &epoch.key(profile)?,
            KEY_DOMAIN,
            &ctx,
            &self.body,
        )?)?)
    }

    fn signed(&self, room: &str) -> Result<Vec<u8>> {
        Ok(serde_json::to_vec(&(
            "antikythera/group-text-sign/v1",
            room,
            &self.id,
            &self.sender,
            self.epoch,
            &self.body,
        ))?)
    }
}

fn context(room: &str, id: &str, sender: &str, epoch: i64) -> Result<Vec<u8>> {
    Ok(serde_json::to_vec(&(
        "antikythera/group-text-aad/v1",
        room,
        id,
        sender,
        epoch,
    ))?)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::protocol::new_invite;

    #[test]
    fn group_ciphertext_epoch_and_tamper() -> Result<()> {
        let invite = new_invite();
        let owner = Profile::new(invite.clone(), "owner".into())?;
        let bob = Profile::new(invite.clone(), "bob".into())?;
        let carol = Profile::new(invite, "carol".into())?;
        let signer = owner.member()?;
        let first = Epoch::make(&owner, 1, &[signer.clone(), bob.member()?])?;
        let second = Epoch::make(&owner, 2, &[signer.clone(), carol.member()?])?;
        let mut message = GroupText::encrypt(&owner, &first, b"original")?;
        assert_eq!(message.decrypt(&bob, &first, &signer)?, "original");
        assert_ne!(
            message.body.nonce,
            GroupText::encrypt(&owner, &first, b"original")?.body.nonce
        );
        assert!(message.decrypt(&carol, &first, &signer).is_err());
        assert!(message.decrypt(&owner, &second, &signer).is_err());
        assert!(message.decrypt(&bob, &first, &bob.member()?).is_err());
        message.epoch = 2;
        assert!(message.verify(&owner.room()?, &signer).is_err());
        message.epoch = 1;
        let replacement = if message.body.data.starts_with('0') {
            "1"
        } else {
            "0"
        };
        message.body.data.replace_range(..1, replacement);
        assert!(message.verify(&owner.room()?, &signer).is_err());
        let next = GroupText::encrypt(&owner, &second, b"next")?;
        assert_eq!(next.decrypt(&carol, &second, &signer)?, "next");
        assert!(next.decrypt(&bob, &second, &signer).is_err());
        Ok(())
    }
}
