//! Browser-only two-party demo. A fresh instance owns each participant's keys.
#[allow(dead_code)]
#[path = "../../src/protocol.rs"]
mod protocol;
use anyhow::{Context, Result, ensure};
use protocol::{Member, Message, Profile, new_invite};
use serde_json::{Value, json};
use std::{cell::RefCell, collections::HashSet};

#[link(wasm_import_module = "browser")]
unsafe extern "C" {
    fn entropy(ptr: *mut u8, size: usize);
}

fn random(bytes: &mut [u8]) -> Result<(), getrandom::Error> {
    // SAFETY: the synchronous host import fills exactly this live mutable slice.
    unsafe { entropy(bytes.as_mut_ptr(), bytes.len()) };
    Ok(())
}
getrandom::register_custom_getrandom!(random);

#[derive(Default)]
struct Room {
    me: Option<Profile>,
    peer: Option<Member>,
    owner: bool,
    active: bool,
    seen: HashSet<String>,
}

fn pairing(kind: &str, room: &str, recipient: &str) -> Result<Vec<u8>> {
    Ok(serde_json::to_vec(&(
        "antikythera/pages/1",
        kind,
        room,
        recipient,
    ))?)
}

impl Room {
    fn call(&mut self, v: Value) -> Result<Value> {
        let op = v["op"].as_str().context("operation")?;
        if op == "create" {
            ensure!(self.me.is_none());
            let me = Profile::new(new_invite(), "Host".into())?;
            let offer = json!({"invite": me.witness, "member": me.member()?});
            self.me = Some(me);
            self.owner = true;
            return Ok(offer);
        }
        if op == "join" {
            ensure!(self.me.is_none());
            let offer = &v["offer"];
            let owner: Member = serde_json::from_value(offer["member"].clone())?;
            let me = Profile::new(
                offer["invite"].as_str().context("invite")?.into(),
                v["name"].as_str().context("name")?.into(),
            )?;
            owner.verify(&me.room()?)?;
            let sig = me.sign(&pairing("request", &me.room()?, &owner.id)?)?;
            let request = json!({"member": me.member()?, "sig": sig});
            self.me = Some(me);
            self.peer = Some(owner);
            return Ok(request);
        }
        let me = self.me.as_ref().context("closed")?;
        let room = me.room()?;
        if matches!(op, "inspect" | "request") {
            ensure!(self.owner && self.peer.is_none());
            let peer: Member = serde_json::from_value(v["member"].clone())?;
            peer.verify(&room)?;
            ensure!(peer.id != me.id()?);
            peer.verify_sig(
                &pairing("request", &room, &me.id()?)?,
                v["sig"].as_str().context("signature")?,
            )?;
            let identity = json!({"name": peer.label, "id": peer.id});
            if op == "request" {
                self.peer = Some(peer);
            }
            return Ok(identity);
        }
        let peer = self.peer.as_ref().context("no peer")?;
        match op {
            "approve" if self.owner && !self.active => {
                let sig = me.sign(&pairing("approve", &room, &peer.id)?)?;
                self.active = true;
                Ok(json!({"sig":sig,"id":peer.id}))
            }
            "accept" if !self.owner && !self.active => {
                ensure!(v["id"] == me.id()?);
                peer.verify_sig(
                    &pairing("approve", &room, &me.id()?)?,
                    v["sig"].as_str().context("signature")?,
                )?;
                self.active = true;
                Ok(Value::Null)
            }
            "send" if self.active => {
                let text = v["text"].as_str().context("text")?;
                Ok(serde_json::to_value(Message::encrypt(
                    me,
                    &[me.member()?, peer.clone()],
                    text.as_bytes(),
                )?)?)
            }
            "receive" if self.active => {
                let msg: Message = serde_json::from_value(v["message"].clone())?;
                ensure!(!self.seen.contains(&msg.id) && self.seen.len() < 256);
                let text = msg
                    .decrypt(me, peer)?
                    .context("not addressed to this profile")?;
                self.seen.insert(msg.id);
                Ok(json!(text))
            }
            _ => anyhow::bail!("not authorized"),
        }
    }
}

thread_local! {
    static ROOM: RefCell<Room> = RefCell::new(Room::default());
    static BUFFER: RefCell<[u8; 65536]> = const { RefCell::new([0; 65536]) };
}

// A single synchronous call consumes and overwrites the shared JSON buffer.
#[unsafe(no_mangle)]
pub extern "C" fn buffer() -> *mut u8 {
    BUFFER.with(|b| b.borrow_mut().as_mut_ptr())
}

#[unsafe(no_mangle)]
pub extern "C" fn invoke(size: usize) -> usize {
    BUFFER.with(|b| {
        let mut bytes = b.borrow_mut();
        let Some(input) = bytes.get(..size) else {
            return 0;
        };
        let Ok(v) = serde_json::from_slice(input) else {
            return 0;
        };
        let Ok(result) = ROOM.with(|r| r.borrow_mut().call(v)) else {
            return 0;
        };
        let output = result.to_string();
        let Some(dest) = bytes.get_mut(..output.len()) else {
            return 0;
        };
        dest.copy_from_slice(output.as_bytes());
        output.len()
    })
}
