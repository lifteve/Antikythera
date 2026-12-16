use crate::contact::{Accepted, Account, Call, Card, Operation, Pending, Status};
use crate::protocol::{Nonce, Profile, bytes, new_invite};
use crate::{Relay, decode, print_json, profile};
use anyhow::{Context, Result, ensure};
use clap::Subcommand;
use serde::{Serialize, de::DeserializeOwned};
use std::{
    fs,
    io::Write,
    path::{Path, PathBuf},
    time::Duration,
};

#[derive(Subcommand)]
pub enum ContactAction {
    /// Create a private identity for contact requests. Does not publish it.
    Create {
        #[arg(long)]
        identity: PathBuf,
        #[arg(long)]
        name: String,
    },
    /// Opt in to requests and create a signed, shareable contact card.
    Offer {
        #[arg(long)]
        identity: PathBuf,
        #[arg(long)]
        card: PathBuf,
    },
    /// Send a contact request; keep the private retry state file.
    Request {
        #[arg(long)]
        identity: PathBuf,
        #[arg(long)]
        card: PathBuf,
        /// Receiver's verified fingerprint, obtained separately.
        #[arg(long)]
        to: String,
        #[arg(long)]
        state: PathBuf,
    },
    /// List this identity's incoming and outgoing requests.
    List {
        #[arg(long)]
        identity: PathBuf,
    },
    /// Approve an identified request and create a local DM room profile.
    Accept {
        #[arg(long)]
        identity: PathBuf,
        #[arg(long)]
        id: String,
        /// Applicant's verified fingerprint, obtained separately.
        #[arg(long)]
        from: String,
        #[arg(long)]
        profile: PathBuf,
    },
    /// After acceptance, create the requester's local DM room profile.
    Open {
        #[arg(long)]
        identity: PathBuf,
        #[arg(long)]
        state: PathBuf,
        #[arg(long)]
        profile: PathBuf,
    },
}

async fn rpc<T: DeserializeOwned>(r: &Relay, who: &Profile, op: Operation) -> Result<T> {
    let nonce: Nonce = decode(
        r.http
            .post(r.endpoint("/v1/challenge")?)
            .timeout(Duration::from_secs(15))
            .send()
            .await?,
    )
    .await?;
    bytes::<32>(&nonce.nonce)?;
    let call = Call::new(who, nonce.nonce, op)?;
    decode(
        r.http
            .post(r.endpoint("/v1/contacts")?)
            .timeout(Duration::from_secs(15))
            .json(&call)
            .send()
            .await?,
    )
    .await
}

fn secure_read<T: DeserializeOwned>(p: &Path) -> Result<T> {
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        ensure!(
            fs::metadata(p)?.permissions().mode() & 0o077 == 0,
            "private file must have mode 0600"
        );
    }
    Ok(serde_json::from_slice(&fs::read(p)?)?)
}
fn atomic_save(p: &Path, data: &impl Serialize) -> Result<()> {
    let parent = p
        .parent()
        .filter(|p| !p.as_os_str().is_empty())
        .unwrap_or_else(|| Path::new("."));
    let payload = serde_json::to_vec(data)?;
    let mut tmp = tempfile::NamedTempFile::new_in(parent)?;
    tmp.write_all(&payload)?;
    tmp.as_file().sync_all()?;
    tmp.persist_noclobber(p).map_err(|x| x.error)?;
    #[cfg(unix)]
    fs::File::open(parent)?.sync_all()?;
    Ok(())
}
fn save_profile(path: &Path, p: &Profile) -> Result<()> {
    if path.exists() {
        let existing = profile(path)?;
        ensure!(
            serde_json::to_vec(&existing)? == serde_json::to_vec(p)?,
            "refusing to overwrite a different profile"
        );
        return Ok(());
    }
    atomic_save(path, p)
}

fn ensure_card(r: &Relay, card: &Card) -> Result<()> {
    card.verify()?;
    ensure!(
        card.relay == r.base.as_str(),
        "contact card belongs to another relay"
    );
    Ok(())
}
fn summary(s: &Status, who: &str) -> Result<serde_json::Value> {
    s.verify()?;
    s.is_participant(who)?;
    let incoming = s.request.card.account.id == who;
    let peer = if incoming {
        &s.request.from
    } else {
        &s.request.card.account
    };
    Ok(
        serde_json::json!({"request":s.request.id,"room":s.request.room,"peer":peer.id,
        "name":peer.name,"direction":if incoming {"incoming"} else {"outgoing"},
        "accepted":s.acceptance.is_some()}),
    )
}
pub async fn run(action: ContactAction, r: &Relay) -> Result<()> {
    match action {
        ContactAction::Create { identity, name } => {
            let p = Profile::new(new_invite(), name)?;
            atomic_save(&identity, &p)?;
            print_json(&serde_json::json!({"identity":p.id()?}))
        }
        ContactAction::Offer {
            identity,
            card: path,
        } => {
            let p = profile(&identity)?;
            let card = if path.exists() {
                let saved: Card = serde_json::from_slice(&fs::read(&path)?)?;
                ensure!(
                    saved.account == Account::from_profile(&p)?,
                    "wrong identity for contact card"
                );
                ensure_card(r, &saved)?;
                saved
            } else {
                let new = Card::new(&p, r.base.as_str())?;
                atomic_save(&path, &new)?;
                new
            };
            let _: serde_json::Value = rpc(r, &p, Operation::Offer { card }).await?;
            print_json(&serde_json::json!({"identity":p.id()?}))
        }
        ContactAction::Request {
            identity,
            card: path,
            to,
            state,
        } => {
            let p = profile(&identity)?;
            let card: Card = serde_json::from_slice(&fs::read(path)?)?;
            ensure_card(r, &card)?;
            ensure!(card.account.id == to, "contact fingerprint mismatch");
            let pending = if state.exists() {
                let saved: Pending = secure_read(&state)?;
                ensure!(
                    saved.relay == r.base.as_str()
                        && saved.request.card == card
                        && saved.request.from == Account::from_profile(&p)?,
                    "retry state does not match this request"
                );
                saved.request.verify()?;
                saved
            } else {
                let new = Pending::new(r.base.as_str(), &p, card)?;
                atomic_save(&state, &new)?;
                new
            };
            let result: Status = rpc(
                r,
                &p,
                Operation::Request {
                    request: Box::new(pending.request.clone()),
                },
            )
            .await?;
            ensure!(
                result.request.sig == pending.request.sig,
                "unexpected request response"
            );
            print_json(&summary(&result, &p.id()?)?)
        }
        ContactAction::List { identity } => {
            let p = profile(&identity)?;
            let list: Vec<Status> = rpc(r, &p, Operation::List).await?;
            let mut result = Vec::with_capacity(list.len());
            for row in list {
                ensure_card(r, &row.request.card)?;
                result.push(summary(&row, &p.id()?)?);
            }
            print_json(&result)
        }
        ContactAction::Accept {
            identity,
            id,
            from,
            profile: dest,
        } => {
            let p = profile(&identity)?;
            let info: Status = rpc(r, &p, Operation::Read { id: id.clone() }).await?;
            ensure!(info.request.id == id, "unexpected request");
            ensure_card(r, &info.request.card)?;
            info.verify()?;
            let dm = info.request.recipient_profile(&p, &from)?;
            // Persist private invite and pinned peer before approving it remotely.
            // Re-running produces the same profile and deterministic approval.
            save_profile(&dest, &dm)?;
            let approval = Accepted::new(&p, &info.request)?;
            let updated: Status = rpc(
                r,
                &p,
                Operation::Accept {
                    acceptance: approval.clone(),
                },
            )
            .await?;
            ensure!(
                updated.request.sig == info.request.sig
                    && updated
                        .acceptance
                        .as_ref()
                        .is_some_and(|a| a.sig == approval.sig),
                "relay did not confirm approval"
            );
            updated.verify()?;
            r.session(&dm)
                .await
                .context("approved but not yet connected; retry contact accept")?;
            print_json(&summary(&updated, &p.id()?)?)
        }
        ContactAction::Open {
            identity,
            state,
            profile: dest,
        } => {
            let p = profile(&identity)?;
            let pending: Pending = secure_read(&state)?;
            ensure!(
                pending.relay == r.base.as_str(),
                "request was made to another relay"
            );
            let checked: Status = rpc(
                r,
                &p,
                Operation::Read {
                    id: pending.request.id.clone(),
                },
            )
            .await?;
            ensure_card(r, &checked.request.card)?;
            let dm = checked.verify_saved(&pending, &p)?;
            save_profile(&dest, &dm)?;
            r.session(&dm)
                .await
                .context("profile saved; retry contact open")?;
            print_json(&summary(&checked, &p.id()?)?)
        }
    }
}
