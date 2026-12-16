use super::*;
use std::{cell::RefCell, rc::Rc};
use zeroize::Zeroizing;

#[derive(Default)]
struct Saved {
    data: Option<Zeroizing<Vec<u8>>>,
    deny_pending: bool,
    deny_final: bool,
}
#[derive(Clone, Default)]
struct Memory(Rc<RefCell<Saved>>);

impl Storage for Memory {
    type Guard = ();
    fn lock(&self) -> Result<()> {
        Ok(())
    }
    fn load(&self) -> Result<Option<Local>> {
        Ok(self
            .0
            .borrow()
            .data
            .as_ref()
            .map(|x| serde_json::from_slice(x))
            .transpose()?)
    }
    fn save(&self, state: &Local) -> Result<()> {
        let mut db = self.0.borrow_mut();
        ensure!(
            !(db.deny_pending && state.pending_auth.is_some()),
            "simulated durable stage failure"
        );
        ensure!(
            !(db.deny_final && state.pending_auth.is_none()),
            "simulated durable finalize failure"
        );
        db.data = Some(Zeroizing::new(serde_json::to_vec(state)?));
        Ok(())
    }
}

#[derive(Default)]
struct Server {
    accepted: Option<String>,
    approved: bool,
    dropped_registration: bool,
    dropped_ack: bool,
    block_postcommit_verification: bool,
    offline: bool,
    reject_rotation: bool,
    rotate_count: usize,
    override_user: Option<String>,
}
#[derive(Clone, Default)]
struct FakeRelay(Rc<RefCell<Server>>);

fn user() -> String {
    "a1".repeat(32)
}
fn id() -> String {
    "b2".repeat(32)
}
fn ready(key: &Seed) -> Account {
    Account {
        user_id: user(),
        signing_key: key.signing_public(),
    }
}

impl RelayOps for FakeRelay {
    async fn register(&self, auth: &Seed) -> Result<Registration> {
        {
            let mut s = self.0.borrow_mut();
            s.accepted.get_or_insert(auth.signing_public());
            if std::mem::take(&mut s.dropped_registration) {
                anyhow::bail!("simulated connection failure after creating registration");
            }
        }
        self.registration_status(auth).await
    }
    async fn registration_status(&self, auth: &Seed) -> Result<Registration> {
        let s = self.0.borrow();
        ensure!(
            s.accepted.as_deref() == Some(auth.signing_public().as_str()),
            "unregistered seed"
        );
        Ok(Registration {
            registration_id: id(),
            status: if s.approved {
                RegistrationStatus::Approved
            } else {
                RegistrationStatus::Pending
            },
        })
    }
    async fn authenticate(&self, auth: &Seed) -> Result<Option<Authenticated>> {
        let s = self.0.borrow();
        ensure!(!s.offline, "simulated transport outage");
        if s.accepted.as_deref() != Some(auth.signing_public().as_str()) {
            return Ok(None);
        }
        ensure!(s.approved, "account registration is awaiting approval");
        let mut account = ready(auth);
        if let Some(other) = &s.override_user {
            account.user_id = other.clone();
        }
        Ok(Some(Authenticated {
            account,
            token: Zeroizing::new("fake-test-only".into()),
        }))
    }
    async fn rotate(&self, auth: &Seed, current: &Authenticated, next: &Seed) -> Result<Account> {
        let mut s = self.0.borrow_mut();
        ensure!(!s.reject_rotation, "simulated old relay state");
        ensure!(current.account.user_id == user(), "wrong user");
        ensure!(
            s.accepted.as_deref() == Some(auth.signing_public().as_str()),
            "old key invalid"
        );
        s.rotate_count += 1;
        s.accepted = Some(next.signing_public());
        if s.block_postcommit_verification {
            s.offline = true;
        }
        ensure!(
            !s.dropped_ack,
            "simulated response lost after account database commit"
        );
        Ok(ready(next))
    }
}

fn new_machine() -> Machine<Memory, FakeRelay> {
    Machine {
        storage: Memory::default(),
        relay: FakeRelay::default(),
    }
}
fn restart(m: &Machine<Memory, FakeRelay>) -> Machine<Memory, FakeRelay> {
    Machine {
        storage: m.storage.clone(),
        relay: m.relay.clone(),
    }
}
async fn enroll(m: &Machine<Memory, FakeRelay>) -> Result<AccountInfo> {
    assert_eq!(m.register().await?.status, RegistrationStatus::Pending);
    assert!(m.login().await.is_err());
    m.relay.0.borrow_mut().approved = true;
    m.login().await
}

#[tokio::test]
async fn safely_retries_registration_after_reply_loss() -> Result<()> {
    let m = new_machine();
    m.relay.0.borrow_mut().dropped_registration = true;
    assert!(m.register().await.is_err());
    let durable = m.load()?;
    assert!(durable.registration_id.is_none());
    let next = restart(&m);
    assert_eq!(next.register().await?.registration_id, id());
    assert_eq!(
        next.load()?.auth.signing_public(),
        durable.auth.signing_public()
    );
    assert_eq!(
        next.load()?.conversation.conversation_public(),
        durable.conversation.conversation_public()
    );
    Ok(())
}

#[tokio::test]
async fn interrupted_rotation_recovers_with_same_user_and_conversation_key() -> Result<()> {
    let m = new_machine();
    let before = enroll(&m).await?;
    assert_ne!(before.signing_key, before.conversation_public_key);
    {
        let mut s = m.relay.0.borrow_mut();
        s.dropped_ack = true;
        s.block_postcommit_verification = true;
    }
    assert!(m.rotate().await.is_err());
    let staged = m.load()?;
    let pending = staged
        .pending_auth
        .context("replacement was not retained")?;
    assert_eq!(staged.auth.signing_public(), before.signing_key);
    assert_eq!(
        m.relay.0.borrow().accepted.as_deref(),
        Some(pending.signing_public().as_str())
    );
    m.relay.0.borrow_mut().offline = false;
    let again = restart(&m);
    let after = again.login().await?;
    assert_eq!(after.user_id, before.user_id);
    assert_eq!(after.signing_key, pending.signing_public());
    assert_eq!(
        after.conversation_public_key,
        before.conversation_public_key
    );
    assert_eq!(m.relay.0.borrow().rotate_count, 1);
    assert!(again.load()?.pending_auth.is_none());
    assert!(again.relay.authenticate(&staged.auth).await?.is_none());
    Ok(())
}

#[tokio::test]
async fn lost_ack_reconciles_without_rotating_again() -> Result<()> {
    let m = new_machine();
    let before = enroll(&m).await?;
    m.relay.0.borrow_mut().dropped_ack = true;
    let after = m.rotate().await?;
    assert_ne!(after.signing_key, before.signing_key);
    assert_eq!(m.relay.0.borrow().rotate_count, 1);
    assert!(m.load()?.pending_auth.is_none());
    Ok(())
}

#[tokio::test]
async fn old_key_must_verify_and_replacement_must_be_durable() -> Result<()> {
    let m = new_machine();
    let before = enroll(&m).await?;
    m.storage.0.borrow_mut().deny_pending = true;
    assert!(m.rotate().await.is_err());
    assert_eq!(m.relay.0.borrow().rotate_count, 0);
    assert!(m.load()?.pending_auth.is_none());
    assert_eq!(m.load()?.auth.signing_public(), before.signing_key);
    m.storage.0.borrow_mut().deny_pending = false;
    m.relay.0.borrow_mut().accepted = Some("c3".repeat(32));
    assert!(m.rotate().await.is_err());
    assert!(m.load()?.pending_auth.is_none());
    assert_eq!(m.relay.0.borrow().rotate_count, 0);
    Ok(())
}

#[tokio::test]
async fn pending_key_is_reused_when_server_has_not_committed() -> Result<()> {
    let m = new_machine();
    enroll(&m).await?;
    m.relay.0.borrow_mut().reject_rotation = true;
    assert!(m.rotate().await.is_err());
    let pending = m
        .load()?
        .pending_auth
        .context("no staged auth key")?
        .signing_public();
    assert_eq!(m.relay.0.borrow().rotate_count, 0);
    m.relay.0.borrow_mut().reject_rotation = false;
    assert_eq!(restart(&m).login().await?.signing_key, pending);
    assert_eq!(m.relay.0.borrow().rotate_count, 1);
    Ok(())
}

#[tokio::test]
async fn cannot_finalize_against_different_identity_or_failed_local_write() -> Result<()> {
    let m = new_machine();
    let before = enroll(&m).await?;
    m.storage.0.borrow_mut().deny_final = true;
    assert!(m.rotate().await.is_err());
    m.storage.0.borrow_mut().deny_final = false;
    let persisted = m.load()?;
    let pending = persisted.pending_auth.context("staged key not retained")?;
    assert_eq!(persisted.auth.signing_public(), before.signing_key);
    m.relay.0.borrow_mut().override_user = Some("ef".repeat(32));
    assert!(restart(&m).login().await.is_err());
    assert_eq!(
        m.load()?
            .pending_auth
            .context("staged key lost")?
            .signing_public(),
        pending.signing_public()
    );
    m.relay.0.borrow_mut().override_user = None;
    assert_eq!(restart(&m).login().await?.user_id, before.user_id);
    assert!(m.load()?.pending_auth.is_none());
    assert_eq!(m.relay.0.borrow().rotate_count, 1);
    Ok(())
}
