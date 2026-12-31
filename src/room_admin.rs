use crate::protocol::{Member, Profile};
use anyhow::Result;
use serde::{Deserialize, Serialize};
#[derive(Serialize, Deserialize)]
pub struct DeleteRoom {
    pub room: String,
    pub epoch: i64,
    pub signature: String,
}

impl DeleteRoom {
    // Bind the irreversible operation to this particular owner session and revision.
    fn transcript(room: &str, epoch: i64, token: &str) -> Result<Vec<u8>> {
        Ok(serde_json::to_vec(&(
            "antikythera/delete-room/v1",
            room,
            epoch,
            token,
        ))?)
    }
    pub fn new(owner: &Profile, epoch: i64, token: &str) -> Result<Self> {
        let room = owner.room()?;
        let signature = owner.sign(&Self::transcript(&room, epoch, token)?)?;
        Ok(Self {
            room,
            epoch,
            signature,
        })
    }
    pub fn verify(&self, owner: &Member, token: &str) -> Result<()> {
        owner.verify_sig(
            &Self::transcript(&self.room, self.epoch, token)?,
            &self.signature,
        )
    }
}

#[derive(Serialize, Deserialize)]
pub struct DeletedRoom {
    pub room: String,
    pub deleted: bool,
    pub attachments_queued: usize,
}
