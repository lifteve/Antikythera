//! Browser-only group demo. A fresh instance owns each participant's keys.
#[allow(dead_code)]
#[path = "../../src/protocol.rs"]
mod protocol;
#[allow(dead_code)]
#[path = "../../src/attachment.rs"]
mod attachment;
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
    pending: Option<Member>,
    members: Vec<Member>,
    revision: u32,
    owner: bool,
    active: bool,
    seen: HashSet<String>,
    transfers: std::collections::HashMap<String, Transfer>,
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
            self.members.push(me.member()?);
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
            self.members.push(owner);
            return Ok(request);
        }
        let me = self.me.as_ref().context("closed")?;
        let room = me.room()?;
        if matches!(op, "inspect" | "request") {
            ensure!(self.owner && self.pending.is_none());
            let peer: Member = serde_json::from_value(v["member"].clone())?;
            peer.verify(&room)?;
            ensure!(!self.members.iter().any(|m| m.id == peer.id));
            peer.verify_sig(
                &pairing("request", &room, &me.id()?)?,
                v["sig"].as_str().context("signature")?,
            )?;
            let identity = json!({"name": peer.label, "id": peer.id});
            if op == "request" {
                ensure!(self.members.len() < protocol::MAX_MEMBERS);
                self.pending = Some(peer);
            }
            return Ok(identity);
        }
        match op {
            "approve" | "remove" if self.owner => {
                if op == "approve" {
                    self.members.push(self.pending.take().context("no request")?);
                } else {
                    let index = self.members.iter().position(|m| v["id"] == m.id)
                        .context("unknown member")?;
                    ensure!(index > 0);
                    self.members.remove(index);
                }
                self.active = self.members.len() > 1;
                self.revision += 1;
                let data = serde_json::to_vec(&("pages/roster/1", room, self.revision, &self.members))?;
                Ok(json!({"members":self.members,"revision":self.revision,"sig":me.sign(&data)?}))
            }
            "accept" if !self.owner => {
                let revision: u32 = serde_json::from_value(v["revision"].clone())?;
                let list: Vec<Member> = serde_json::from_value(v["members"].clone())?;
                ensure!(revision > self.revision && (2..=protocol::MAX_MEMBERS).contains(&list.len()));
                let owner = self.members.first().context("missing owner")?;
                ensure!(list[0].id == owner.id);
                let data = serde_json::to_vec(&("pages/roster/1", &room, revision, &list))?;
                owner.verify_sig(&data, v["sig"].as_str().context("signature")?)?;
                let mut ids = HashSet::new();
                for member in &list {
                    member.verify(&room)?;
                    ensure!(ids.insert(member.id.clone()));
                }
                ensure!(ids.contains(&me.id()?));
                self.members = list;
                self.active = true;
                self.revision = revision;
                Ok(Value::Null)
            }
            "send_file" if self.active => {
                let name = v["name"].as_str().context("filename")?;
                ensure!(!name.is_empty() && name.len() <= 1024);
                let key = protocol::random::<32>();
                let size = v["size"].as_u64().context("size")?;
                ensure!(size <= (attachment::MAX_COUNT * attachment::CHUNK) as u64);
                let size = size as usize;
                let plan = attachment::Plan {
                    id: protocol::fresh(),
                    count: size.div_ceil(attachment::CHUNK).max(1),
                    ciphertext_size: (size + 16 * size.div_ceil(attachment::CHUNK).max(1)) as u64,
                };
                plan.validate()?;
                let metadata = json!(["file", name, plan, hex::encode(key)]);
                let recipients: Vec<_> = self.members.iter()
                    .filter(|m| m.label != "Agent").cloned().collect();
                ensure!(recipients.len() >= 2);
                let message = Message::encrypt(
                    me,
                    &recipients,
                    &serde_json::to_vec(&metadata)?,
                )?;
                self.transfers.insert(message.id.clone(), Transfer {
                    plan, key, index: 0, encrypt: true,
                });
                Ok(serde_json::to_value(message)?)
            }
            "fingerprint" | "demo_key" if self.active => {
                let id = v["id"].as_str().context("id")?;
                let transfer = self.transfers.get(id).context("unknown attachment")?;
                if op == "demo_key" {
                    return Ok(json!(hex::encode(transfer.key)));
                }
                Ok(json!(attachment::sha(&transfer.key)))
            }
            "chunk" if self.active => {
                let id = v["id"].as_str().context("id")?;
                let transfer = self.transfers.get_mut(id).context("unknown attachment")?;
                ensure!(v["index"].as_u64() == Some(transfer.index as u64));
                // Keep the demo key inspectable until this room is discarded.
                ensure!(transfer.index < transfer.plan.count);
                Ok(json!(transfer.transform(&room)?))
            }
            "send" if self.active => {
                let text = v["text"].as_str().context("text")?;
                Ok(serde_json::to_value(Message::encrypt(
                    me,
                    &self.members,
                    &serde_json::to_vec(&("text", text))?,
                )?)?)
            }
            "receive" | "receive_file" if self.active => {
                let msg: Message = serde_json::from_value(v["message"].clone())?;
                ensure!(!self.seen.contains(&msg.id) && self.seen.len() < 256);
                let peer = self.members.iter().find(|m| m.id == msg.sender).context("sender not admitted")?;
                ensure!(peer.id != me.id()?);
                let text = msg
                    .decrypt(me, peer)?
                    .context("not addressed to this profile")?;
                let payload: Value = serde_json::from_str(&text)?;
                let result = if op == "receive_file" {
                    ensure!(payload[0] == "file" && payload[1].is_string());
                    let plan: attachment::Plan = serde_json::from_value(payload[2].clone())?;
                    plan.validate()?;
                    let key = protocol::bytes(payload[3].as_str().context("file key")?)?;
                    let size = plan.ciphertext_size - 16 * plan.count as u64;
                    self.transfers.insert(msg.id.clone(), Transfer {
                        plan, key, index: 0, encrypt: false,
                    });
                    json!({"name":payload[1], "size":size})
                } else {
                    ensure!(payload[0] == "text" && payload[1].is_string());
                    payload[1].clone()
                };
                self.seen.insert(msg.id);
                Ok(result)
            }
            _ => anyhow::bail!("not authorized"),
        }
    }
}

// One bounded binary buffer, separate from the small JSON control messages.
struct Transfer {
    key: [u8; 32],
    plan: attachment::Plan,
    index: usize,
    encrypt: bool,
}

impl Transfer {
    fn transform(&mut self, room: &str) -> Result<usize> {
        FILE.with(|f| {
            let mut data = f.borrow_mut();
            let overhead = if self.encrypt { 16 } else { 0 };
            ensure!(data.len() as u64 + overhead == self.plan.length(self.index)?);
            *data = attachment::chunk(
                &self.key, room, &self.plan, self.index, &data, self.encrypt,
            )?;
            self.index += 1;
            Ok(data.len())
        })
    }
}

#[unsafe(no_mangle)]
pub extern "C" fn file_buffer(size: usize) -> *mut u8 {
    if size > attachment::CHUNK + 16 {
        return std::ptr::null_mut();
    }
    FILE.with(|f| {
        let mut data = f.borrow_mut();
        data.resize(size, 0);
        data.as_mut_ptr()
    })
}

thread_local! {
    static FILE: RefCell<Vec<u8>> = const { RefCell::new(Vec::new()) };
    static ROOM: RefCell<Room> = RefCell::new(Room::default());
    static BUFFER: RefCell<[u8; 196608]> = const { RefCell::new([0; 196608]) };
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
