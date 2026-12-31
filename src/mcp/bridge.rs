use super::config::{Config, is_hex_id};
use anyhow::{Context, Result, ensure};
use serde_json::Value;
use std::{process::Stdio, time::Duration};
use tokio::{
    io::{AsyncBufReadExt, AsyncReadExt, AsyncWriteExt, BufReader},
    process::{Child, Command},
    time::{Instant, timeout, timeout_at},
};

const MAX_EVENT_BYTES: usize = 32 * 1024;
const READ_WINDOW: Duration = Duration::from_secs(3);
const SEND_WINDOW: Duration = Duration::from_secs(12);

fn command(config: &Config, action: &str) -> Command {
    let mut command = Command::new(&config.cli);
    command.env_clear().arg("--relay").arg(&config.relay);
    if let Some(slot) = &config.account_slot {
        // The profile and slot are operator configuration. The CLI opens Keychain
        // and authenticates directly; MCP never receives the account credential.
        command.arg(format!("--account-slot={slot}"));
    }
    command
        .arg(action)
        .arg("--profile")
        .arg(&config.profile)
        .arg("--room")
        .arg(&config.room)
        .stdin(Stdio::null())
        .stdout(Stdio::piped())
        .stderr(Stdio::null())
        .kill_on_drop(true);
    command
}

async fn finish(child: &mut Child, deadline: Instant) -> Result<()> {
    ensure!(
        timeout_at(deadline, child.wait()).await??.success(),
        "CLI failed"
    );
    Ok(())
}

pub async fn read(config: &Config, after: i64, limit: usize) -> Result<(Vec<Value>, i64)> {
    let deadline = Instant::now() + READ_WINDOW;
    let mut child = command(config, "listen")
        .arg("--after")
        .arg(after.to_string())
        .arg("--limit")
        .arg(limit.to_string())
        .spawn()?;
    let mut stdout = BufReader::new(child.stdout.take().context("CLI output unavailable")?);
    let mut events = Vec::with_capacity(limit);
    let mut cursor = after;
    while events.len() < limit {
        let mut line = Vec::new();
        let mut limited = (&mut stdout).take((MAX_EVENT_BYTES + 1) as u64);
        let read = match timeout_at(deadline, limited.read_until(b'\n', &mut line)).await {
            Ok(read) => read?,
            Err(_) => {
                // Preserve already parsed complete events. A partial event never advances the cursor.
                if let Ok(Some(status)) = child.try_wait() {
                    ensure!(status.success(), "CLI failed");
                } else {
                    child.start_kill()?;
                    let _ = timeout(Duration::from_secs(1), child.wait()).await;
                }
                return Ok((events, cursor));
            }
        };
        if read == 0 {
            break;
        }
        ensure!(
            read <= MAX_EVENT_BYTES && line.last() == Some(&b'\n'),
            "invalid CLI event"
        );
        let event: Value = serde_json::from_slice(&line)?;
        let next = event
            .get("cursor")
            .and_then(Value::as_i64)
            .context("missing cursor")?;
        ensure!(
            next > cursor && event.get("room").and_then(Value::as_str) == Some(&config.room),
            "CLI event does not belong to this room/cursor"
        );
        cursor = next;
        events.push(event);
    }
    finish(&mut child, deadline + Duration::from_millis(500)).await?;
    Ok((events, cursor))
}

pub async fn send(config: &Config, text: &str) -> Result<Value> {
    ensure!(config.allow_send, "connector is read-only");
    let mut child = command(config, "send").stdin(Stdio::piped()).spawn()?;
    let deadline = Instant::now() + SEND_WINDOW;
    timeout_at(deadline, async {
        let mut stdin = child.stdin.take().context("CLI input unavailable")?;
        stdin.write_all(text.as_bytes()).await?;
        drop(stdin);
        let mut receipt = Vec::new();
        child
            .stdout
            .take()
            .context("CLI output unavailable")?
            .take(2049)
            .read_to_end(&mut receipt)
            .await?;
        ensure!(receipt.len() <= 2048, "invalid CLI receipt");
        finish(&mut child, deadline).await?;
        let receipt: Value = serde_json::from_slice(&receipt)?;
        let id = receipt
            .get("message_id")
            .and_then(Value::as_str)
            .context("missing message ID")?;
        let cursor = receipt
            .get("cursor")
            .and_then(Value::as_i64)
            .context("missing cursor")?;
        ensure!(cursor > 0 && is_hex_id(id), "invalid CLI receipt");
        Ok(serde_json::json!({"message_id": id, "cursor": cursor}))
    })
    .await?
}

pub enum RoomAction {
    Members,
    Remove(String),
    Rotate,
    Delete(String),
}

pub async fn manage(config: &Config, action: RoomAction) -> Result<Value> {
    ensure!(config.allow_room_admin, "room management disabled");
    let mut cmd = command(config, "room");
    match action {
        RoomAction::Members => {
            cmd.arg("members");
        }
        RoomAction::Rotate => {
            cmd.arg("rotate");
        }
        RoomAction::Remove(member) => {
            ensure!(is_hex_id(&member), "invalid member");
            cmd.args(["remove", "--member", &member]);
        }
        RoomAction::Delete(confirm) => {
            ensure!(confirm == config.room, "invalid room confirmation");
            cmd.args(["delete", "--confirm", &confirm]);
        }
    }
    let mut child = cmd.spawn()?;
    let deadline = Instant::now() + Duration::from_secs(45);
    let mut buf = Vec::new();
    timeout_at(
        deadline,
        child
            .stdout
            .take()
            .context("missing output")?
            .take(32769)
            .read_to_end(&mut buf),
    )
    .await??;
    ensure!(buf.len() <= 32768, "oversized room response");
    finish(&mut child, deadline).await?;
    let result: Value = serde_json::from_slice(&buf)?;
    ensure!(result["room"].as_str() == Some(&config.room), "wrong room");
    Ok(result)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn approved_slot_is_only_an_operator_set_cli_label() {
        let mut config = Config {
            relay: "http://127.0.0.1:7879".into(),
            cli: "/trusted/antikythera".into(),
            profile: "/trusted/agent.json".into(),
            account_slot: None,
            room: "01".repeat(32),
            allow_send: false,
            allow_room_admin: false,
            digest: [0; 32],
        };
        let legacy = command(&config, "listen");
        assert!(!legacy.as_std().get_args().any(|s| s == "--account-slot"));
        config.account_slot = Some("-synthetic_slot".into());
        let approved = command(&config, "listen");
        let mut args = approved.as_std().get_args();
        assert_eq!(args.next().unwrap(), "--relay");
        assert_eq!(args.next().unwrap(), config.relay.as_str());
        assert_eq!(args.next().unwrap(), "--account-slot=-synthetic_slot");
        assert_eq!(args.next().unwrap(), "listen");
        assert_eq!(approved.as_std().get_envs().count(), 0);
    }
}
