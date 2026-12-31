use super::*;
use crate::room_admin::{DeleteRoom, DeletedRoom};

#[derive(Subcommand)]
pub(super) enum Operation {
    /// List current group members (excludes pending profiles).
    Members,
    /// Remove one active fingerprint and give the remaining members a fresh key.
    Remove {
        #[arg(long)]
        member: String,
    },
    /// Replace the group key without admitting pending profiles.
    Rotate,
    /// Permanently retire this group on the relay. Repeat the full room ID.
    Delete {
        #[arg(long)]
        confirm: String,
    },
}

pub(super) async fn run(
    relay: &Relay,
    p: &Profile,
    selected: Option<String>,
    operation: Operation,
) -> Result<()> {
    let room = p.room()?;
    ensure!(p.dm_peer.is_none(), "group rooms only");
    ensure!(
        selected.is_none_or(|id| id == room),
        "selected room does not match the profile"
    );
    if let Operation::Delete { confirm } = &operation {
        ensure!(confirm == &room, "confirm the full room ID");
    }
    let session = relay.session(p).await?;
    if matches!(operation, Operation::Members) {
        let members: Vec<_> = relay
            .members(p, &session)
            .await?
            .iter()
            .map(|m| serde_json::json!({"id":m.id,"name":m.label}))
            .collect();
        return print_json(&serde_json::json!({"room":room,"members":members}));
    }
    let state = file_cli::editor(relay, &session).await?;
    if matches!(operation, Operation::Delete { .. }) {
        let request = DeleteRoom::new(p, state.active, &session.token)?;
        let receipt: DeletedRoom = decode(
            relay
                .http
                .post(relay.endpoint("/v1/rooms/delete")?)
                .bearer_auth(&session.token)
                .json(&request)
                .timeout(Duration::from_secs(15))
                .send()
                .await?,
        )
        .await?;
        ensure!(
            receipt.room == room && receipt.deleted,
            "room deletion not confirmed"
        );
        return print_json(&receipt);
    }
    let own = p.id()?;
    // Use the signed member set for exactly the editor revision we will replace.
    // The relay rejects a stale next epoch instead of overwriting a concurrent edit.
    let mut ids = if state.active == 0 {
        ensure!(
            !relay.managed(),
            "use epoch-rotate to select the initial managed roster"
        );
        state
            .candidates
            .iter()
            .map(|m| m.id.clone())
            .collect::<std::collections::BTreeSet<_>>()
    } else {
        let current = relay
            .text_epoch(&session, Some(state.active))
            .await?
            .context("missing active epoch")?;
        current.verify(&room)?;
        ensure!(
            current.number == state.active && current.owner.id == own,
            "epoch owner or version mismatch"
        );
        current.envelopes.boxes.into_keys().collect()
    };
    if let Operation::Remove { member } = operation {
        ensure!(member != own, "cannot remove the owner");
        ensure!(ids.remove(&member), "not an active member");
    }
    let next = file_cli::install(relay, p, &session, state, &ids).await?;
    print_json(&serde_json::json!({"room":room,"epoch":next,"members":ids}))
}
