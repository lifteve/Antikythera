mod account_cli;
mod attachment;
mod chat;
mod contact;
mod contact_cli;
mod file_cli;
mod group_text;
mod objects;
mod protocol;
mod room_admin;
mod room_cli;
mod server;

use antikythera::{account::AccountClient, account_protocol::room_grant_transcript};
use anyhow::{Context, Result, bail, ensure};
use clap::{Parser, Subcommand};
use eventsource_stream::Eventsource;
use futures_util::StreamExt;
use protocol::*;
use reqwest::{Client, Response, Url, redirect::Policy};
use serde::de::DeserializeOwned;
use std::{
    fs::{self, OpenOptions},
    io::{Read, Write},
    net::SocketAddr,
    path::{Path, PathBuf},
    time::Duration,
};

#[derive(Parser)]
#[command(about = "Antikythera encrypted rooms: relay server and headless CLI")]
struct Cli {
    /// Relay base URL. Use HTTPS except for a loopback development server.
    #[arg(long, global = true, default_value = "http://127.0.0.1:7878")]
    relay: String,
    /// Use this macOS Keychain account for approved v2 managed-room operations.
    #[arg(long, global = true)]
    account_slot: Option<String>,
    #[command(subcommand)]
    action: Action,
}
#[derive(Subcommand)]
enum Action {
    /// Inspect or administer a group room.
    Room {
        #[arg(long, global = true)]
        profile: Option<PathBuf>,
        #[arg(long, global = true)]
        room: Option<String>,
        #[command(subcommand)]
        operation: room_cli::Operation,
    },
    /// Manage a macOS Keychain identity against the separate v2 account relay.
    Account {
        #[arg(long, default_value = "default", global = true)]
        slot: String,
        #[command(subcommand)]
        action: account_cli::AccountAction,
    },
    /// Open contact requests and approve or connect a two-person room.
    Contact {
        #[command(subcommand)]
        action: contact_cli::ContactAction,
    },
    /// Run the SQLite/SSE relay.
    Serve {
        #[arg(long, default_value = "127.0.0.1:7878")]
        bind: SocketAddr,
        #[arg(long, default_value = "antikythera.sqlite")]
        db: PathBuf,
        /// Trace HTTP and room events to stdout without logging message contents or credentials.
        #[arg(long)]
        log_stdout: bool,
    },
    /// Run the isolated approved-account API (not the legacy chat relay).
    ServeAccount {
        #[arg(long, default_value = "127.0.0.1:7879")]
        bind: SocketAddr,
        #[arg(long, default_value = "antikythera-accounts.sqlite")]
        db: PathBuf,
        /// Trace account HTTP requests to stdout without logging credentials.
        #[arg(long)]
        log_stdout: bool,
    },
    /// Run account enrollment and owner-approved group rooms on one listener.
    ServeAccountRooms {
        #[arg(long, default_value = "127.0.0.1:7878")]
        bind: SocketAddr,
        #[arg(long, default_value = "antikythera-account-rooms.sqlite")]
        db: PathBuf,
        /// Trace HTTP and room events to stdout without logging message contents or credentials.
        #[arg(long)]
        log_stdout: bool,
    },
    /// Manage account enrollment locally without exposing an HTTP admin API.
    AccountAdmin {
        #[command(subcommand)]
        action: AccountAdminAction,
    },
    /// Generate a new room's secret invitation file (share privately).
    Invite {
        #[arg(long)]
        output: PathBuf,
    },
    /// Make an identity from an invitation and register it on the relay.
    Join {
        #[arg(long)]
        invite: PathBuf,
        #[arg(long)]
        profile: PathBuf,
        #[arg(long)]
        name: String,
    },
    /// Open a private loopback web UI for one room profile.
    Chat {
        #[arg(long)]
        profile: PathBuf,
    },
    /// Encrypt the UTF-8 message on stdin and send it to current room members.
    Send {
        #[arg(long)]
        profile: PathBuf,
        /// Explicit room ID; must match the profile.
        #[arg(long)]
        room: Option<String>,
    },
    /// Receive decrypted NDJSON, resuming from the last event after reconnect.
    Listen {
        #[arg(long)]
        profile: PathBuf,
        /// Explicit room ID; must match the profile.
        #[arg(long)]
        room: Option<String>,
        #[arg(long, default_value_t = 0)]
        after: i64,
        /// Stop after this many messages addressed to this profile.
        #[arg(long)]
        limit: Option<usize>,
    },
    /// List identities waiting for the room owner to admit them.
    EpochCandidates {
        #[arg(long)]
        profile: PathBuf,
    },
    /// Install a fresh room key for the owner plus exactly these members.
    EpochRotate {
        #[arg(long)]
        profile: PathBuf,
        #[arg(long)]
        member: Vec<String>,
    },
    /// Encrypt and send a file. Keep the private state file for safe resumption.
    Attach {
        #[arg(long)]
        profile: PathBuf,
        #[arg(long)]
        file: PathBuf,
        #[arg(long)]
        resume: PathBuf,
    },
    /// Download or resume in the same directory. Authenticate before saving without overwriting.
    Download {
        #[arg(long)]
        profile: PathBuf,
        #[arg(long)]
        id: String,
        #[arg(long)]
        output: PathBuf,
    },
    /// List verified members and key fingerprints.
    Members {
        #[arg(long)]
        profile: PathBuf,
    },
}

#[derive(Subcommand)]
enum AccountAdminAction {
    /// Approve a pending registration by its request ID.
    Approve {
        #[arg(long)]
        db: PathBuf,
        #[arg(long)]
        registration_id: String,
    },
}

struct Relay {
    base: Url,
    http: Client,
    account: Option<AccountClient>,
}
impl Relay {
    fn new(base: &str) -> Result<Self> {
        Self::for_room(base, None)
    }
    fn for_room(base: &str, account_slot: Option<&str>) -> Result<Self> {
        let base = Url::parse(base)?;
        let loopback = matches!(base.host_str(), Some("localhost" | "127.0.0.1" | "[::1]"));
        ensure!(
            base.scheme() == "https" || (base.scheme() == "http" && loopback),
            "use https except on loopback"
        );
        ensure!(
            base.username().is_empty()
                && base.password().is_none()
                && base.query().is_none()
                && base.fragment().is_none()
                && base.path() == "/",
            "relay must be a base URL with no credentials, path, query, or fragment"
        );
        let account = account_slot
            .map(|slot| AccountClient::new(base.as_str(), slot))
            .transpose()?;
        let http = Client::builder()
            .connect_timeout(Duration::from_secs(8))
            .read_timeout(Duration::from_secs(40))
            .redirect(Policy::none());
        let http = if account.is_some() {
            http.no_proxy()
        } else {
            http
        };
        Ok(Self {
            base,
            http: http.build()?,
            account,
        })
    }

    fn managed(&self) -> bool {
        self.account.is_some()
    }

    fn endpoint(&self, p: &str) -> Result<Url> {
        Ok(self.base.join(p)?)
    }
    async fn session(&self, profile: &Profile) -> Result<Session> {
        if let Some(account) = &self.account {
            ensure!(
                profile.dm_peer.is_none(),
                "managed account mode only supports group rooms"
            );
            let room = profile.room()?;
            let member = profile.member()?;
            let session = account
                .issue_room_session(|user_id, nonce| {
                    let sig = profile
                        .sign(&room_grant_transcript(&room, &member.id, &nonce, user_id)?)?;
                    Ok(Auth {
                        room,
                        member,
                        sig,
                        nonce,
                    })
                })
                .await?;
            return Ok(Session {
                token: session.token,
                remaining_ms: session.remaining_ms,
            });
        }
        let nonce: Nonce = decode(
            self.http
                .post(self.endpoint("/v1/challenge")?)
                .timeout(Duration::from_secs(15))
                .send()
                .await?,
        )
        .await?;
        let nonce = nonce.nonce;
        let _: [u8; 32] = bytes(&nonce)?;
        let req = Auth {
            room: profile.room()?,
            member: profile.member()?,
            sig: profile.sign_auth(&nonce)?,
            nonce,
        };
        decode(
            self.http
                .post(self.endpoint("/v1/session")?)
                .timeout(Duration::from_secs(15))
                .json(&req)
                .send()
                .await?,
        )
        .await
    }
    async fn text_epoch(
        &self,
        s: &Session,
        number: Option<i64>,
    ) -> Result<Option<attachment::Epoch>> {
        let path = match number {
            Some(n) => format!("/v1/epochs/{n}"),
            None => "/v1/epochs/active".to_string(),
        };
        let resp = self
            .http
            .get(self.endpoint(&path)?)
            .timeout(Duration::from_secs(15))
            .bearer_auth(&s.token)
            .send()
            .await?;
        if number.is_none() && resp.status() == reqwest::StatusCode::CONFLICT {
            return Ok(None);
        }
        Ok(Some(decode(resp).await?))
    }
    async fn members(&self, p: &Profile, s: &Session) -> Result<Vec<Member>> {
        let roster: Vec<Member> = decode(
            self.http
                .get(self.endpoint("/v1/roster")?)
                .timeout(Duration::from_secs(15))
                .bearer_auth(&s.token)
                .send()
                .await?,
        )
        .await?;
        let room = p.room()?;
        for member in &roster {
            member.verify(&room)?;
        }
        if let Some(peer) = &p.dm_peer {
            let own = p.id()?;
            ensure!(
                roster.len() == 2
                    && roster.iter().any(|m| m.id == *peer)
                    && roster.iter().any(|m| m.id == own),
                "waiting for both pinned DM participants"
            );
        }
        Ok(roster)
    }
}
async fn decode<T: DeserializeOwned>(response: Response) -> Result<T> {
    Ok(response.error_for_status()?.json().await?)
}
fn write_secret(path: &Path, data: &[u8]) -> Result<()> {
    let mut options = OpenOptions::new();
    options.write(true).create_new(true);
    #[cfg(unix)]
    {
        use std::os::unix::fs::OpenOptionsExt;
        options.mode(0o600);
    }
    let mut file = options.open(path)?;
    file.write_all(data)?;
    file.sync_all()?;
    Ok(())
}
fn profile(path: &Path) -> Result<Profile> {
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        ensure!(
            fs::metadata(path)?.permissions().mode() & 0o077 == 0,
            "profile file must not be accessible to group or other users (chmod 600)"
        );
    }
    Ok(serde_json::from_slice(&fs::read(path)?)?)
}
fn print_json(data: &impl serde::Serialize) -> Result<()> {
    let mut w = std::io::stdout().lock();
    serde_json::to_writer(&mut w, data)?;
    writeln!(w)?;
    w.flush()?;
    Ok(())
}
async fn send_text(relay: &Relay, p: &Profile, data: &[u8]) -> Result<serde_json::Value> {
    let ses = relay.session(p).await?;
    for attempt in 0..3 {
        let epoch = if p.dm_peer.is_some() {
            None
        } else {
            relay.text_epoch(&ses, None).await?
        };
        ensure!(
            !relay.managed() || epoch.is_some(),
            "managed group has no active room key; ask its owner to admit members"
        );
        let (id, message) = if let Some(epoch) = epoch {
            let msg = group_text::GroupText::encrypt(p, &epoch, data)?;
            (msg.id.clone(), serde_json::to_value(msg)?)
        } else {
            let roster = relay.members(p, &ses).await?;
            let msg = Message::encrypt(p, &roster, data)?;
            (msg.id.clone(), serde_json::to_value(msg)?)
        };
        let resp = relay
            .http
            .post(relay.endpoint("/v1/messages")?)
            .timeout(Duration::from_secs(15))
            .bearer_auth(&ses.token)
            .json(&message)
            .send()
            .await?;
        if resp.status() == reqwest::StatusCode::CONFLICT && attempt < 2 {
            continue;
        }
        let posted: Posted = decode(resp).await?;
        return Ok(serde_json::json!({"cursor":posted.cursor,"message_id":id}));
    }
    unreachable!()
}

async fn stream(
    relay: &Relay,
    p: &Profile,
    selected_room: Option<&str>,
    mut cursor: i64,
    limit: Option<usize>,
    output: Option<&tokio::sync::mpsc::Sender<serde_json::Value>>,
) -> Result<()> {
    let emit = |value: serde_json::Value| async move {
        match output {
            Some(tx) => tx
                .send(value)
                .await
                .map_err(|_| anyhow::anyhow!("listener disconnected")),
            None => print_json(&value),
        }
    };
    ensure!(cursor >= 0, "cursor must be nonnegative");
    let room = p.room()?;
    if let Some(selected) = selected_room {
        let _: [u8; 32] = bytes(selected)?;
        ensure!(selected == room, "selected room does not match the profile");
    }
    let endpoint = match selected_room {
        Some(_) => relay.endpoint(&format!("/v1/rooms/{room}/events"))?,
        None => relay.endpoint("/v1/events")?,
    };
    if limit == Some(0) {
        return Ok(());
    }
    let mut count = 0;
    let mut session = relay.session(p).await?;
    let mut retry = Duration::from_secs(1);
    let mut epochs = std::collections::BTreeMap::<i64, attachment::Epoch>::new();
    loop {
        let response = relay
            .http
            .get(endpoint.clone())
            .bearer_auth(&session.token)
            .header("last-event-id", cursor.to_string())
            .send()
            .await;
        match response {
            Ok(resp) if resp.status() == reqwest::StatusCode::UNAUTHORIZED => {
                session = relay.session(p).await?;
                epochs.clear();
                if relay.managed() {
                    retry = Duration::from_secs(1);
                }
            }
            Ok(resp) if resp.status().is_success() => {
                eprintln!("listening on {room} after {cursor}");
                let mut events = resp.bytes_stream().eventsource();
                loop {
                    match events.next().await {
                        Some(Ok(e)) if e.event == "message" => {
                            ensure!(
                                !relay.managed(),
                                "managed group received an unexpected legacy message"
                            );
                            let entry: Entry = serde_json::from_str(&e.data)?;
                            ensure!(entry.cursor.to_string() == e.id, "SSE cursor mismatch");
                            if entry.cursor <= cursor {
                                continue;
                            }
                            if let Some(peer) = &p.dm_peer {
                                let own = p.id()?;
                                ensure!(
                                    entry.sender.id == *peer || entry.sender.id == own,
                                    "unexpected sender for direct room"
                                );
                                ensure!(
                                    entry.message.boxes.len() == 2
                                        && entry.message.boxes.contains_key(peer)
                                        && entry.message.boxes.contains_key(&own),
                                    "unexpected recipients for direct room"
                                );
                            }
                            if let Some(plaintext) = entry.message.decrypt(p, &entry.sender)? {
                                emit(
                                    serde_json::json!({"cursor":entry.cursor,"room":room,"message_id":entry.message.id,"sender":entry.sender.id,"name":entry.sender.label,"text":plaintext}),
                                ).await?;
                                count += 1;
                                if limit.is_some_and(|n| count >= n) {
                                    return Ok(());
                                }
                            }
                            cursor = entry.cursor;
                            retry = Duration::from_secs(1);
                        }
                        Some(Ok(e)) if e.event == "group-message" => {
                            ensure!(p.dm_peer.is_none(), "direct room cannot use a group key");
                            let entry: group_text::GroupEntry = serde_json::from_str(&e.data)?;
                            ensure!(entry.cursor.to_string() == e.id, "SSE cursor mismatch");
                            if entry.cursor <= cursor {
                                continue;
                            }
                            let n = entry.group.epoch;
                            if !epochs.contains_key(&n) {
                                let epoch = match relay.text_epoch(&session, Some(n)).await {
                                    Err(error)
                                        if relay.managed()
                                            && error
                                                .downcast_ref::<reqwest::Error>()
                                                .and_then(reqwest::Error::status)
                                                == Some(reqwest::StatusCode::UNAUTHORIZED) =>
                                    {
                                        session = relay.session(p).await?;
                                        epochs.clear();
                                        retry = Duration::from_secs(1);
                                        break; // Re-read this unconsumed event from the same cursor.
                                    }
                                    result => result?.context("missing group epoch")?,
                                };
                                ensure!(epoch.number == n, "wrong group epoch");
                                if epochs.len() >= 8 {
                                    epochs.pop_first();
                                }
                                epochs.insert(n, epoch);
                            }
                            let plaintext = entry.group.decrypt(p, &epochs[&n], &entry.sender)?;
                            emit(
                                serde_json::json!({"cursor":entry.cursor,"room":room,"message_id":entry.group.id,"sender":entry.sender.id,"name":entry.sender.label,"text":plaintext}),
                            ).await?;
                            count += 1;
                            if limit.is_some_and(|n| count >= n) {
                                return Ok(());
                            }
                            cursor = entry.cursor;
                            retry = Duration::from_secs(1);
                        }
                        Some(Ok(e)) if e.event == "attachment" => {
                            ensure!(
                                p.dm_peer.is_none(),
                                "direct room does not support attachments"
                            );
                            let notice: attachment::Notice = serde_json::from_str(&e.data)?;
                            ensure!(notice.cursor.to_string() == e.id, "SSE cursor mismatch");
                            if notice.cursor <= cursor {
                                continue;
                            }
                            emit(
                                serde_json::json!({"type":"attachment","cursor":notice.cursor,"room":room,"attachment_id":notice.attachment,"epoch":notice.epoch,"sender":notice.sender}),
                            ).await?;
                            count += 1;
                            if limit.is_some_and(|n| count >= n) {
                                return Ok(());
                            }
                            cursor = notice.cursor;
                            retry = Duration::from_secs(1);
                        }
                        // A managed account rotation can revoke a live room grant.
                        // Never refresh on a membership denial or fall back to v1.
                        Some(Ok(e))
                            if relay.managed()
                                && e.event == "error"
                                && e.data == "authentication failed" =>
                        {
                            session = relay.session(p).await?;
                            epochs.clear();
                            retry = Duration::from_secs(1);
                            break;
                        }
                        Some(Ok(e)) if e.event == "error" => bail!("relay SSE error: {}", e.data),
                        Some(Ok(_)) => {}
                        _ => break,
                    }
                }
            }
            Ok(resp) if resp.status().is_client_error() => {
                resp.error_for_status()?;
                unreachable!();
            }
            _ => {}
        }
        tokio::time::sleep(retry).await;
        retry = (retry * 2).min(Duration::from_secs(15));
    }
}

#[tokio::main]
async fn main() -> Result<()> {
    let cli = Cli::parse();
    let account_slot = cli.account_slot.as_deref();
    ensure!(
        account_slot.is_none()
            || matches!(
                &cli.action,
                Action::Join { .. }
                    | Action::Room { .. }
                    | Action::Chat { .. }
                    | Action::Send { .. }
                    | Action::Listen { .. }
                    | Action::EpochCandidates { .. }
                    | Action::EpochRotate { .. }
                    | Action::Attach { .. }
                    | Action::Download { .. }
                    | Action::Members { .. }
            ),
        "--account-slot is only used with room member commands; use 'account --slot' for enrollment"
    );
    let room_relay = || Relay::for_room(&cli.relay, account_slot);
    match cli.action {
        Action::Account { slot, action } => account_cli::run(&cli.relay, &slot, action).await,
        Action::Contact { action } => contact_cli::run(action, &Relay::new(&cli.relay)?).await,
        Action::Serve {
            bind,
            db,
            log_stdout,
        } => server::run(bind, &db, log_stdout).await,
        Action::ServeAccountRooms {
            bind,
            db,
            log_stdout,
        } => server::run_account_rooms(bind, &db, log_stdout).await,
        Action::ServeAccount {
            bind,
            db,
            log_stdout,
        } => antikythera::account_server::run_with_logs(bind, &db, log_stdout).await,
        Action::AccountAdmin { action } => match action {
            AccountAdminAction::Approve {
                db,
                registration_id,
            } => print_json(&antikythera::account_server::approve(
                &db,
                &registration_id,
            )?),
        },
        Action::Invite { output } => write_secret(&output, new_invite().as_bytes()),
        Action::Join {
            invite,
            profile: dest,
            name,
        } => {
            ensure!(!dest.exists(), "profile already exists");
            let p = Profile::new(fs::read_to_string(invite)?.trim().to_string(), name)?;
            // Save first: if the network fails, the generated identity stays recoverable.
            write_secret(&dest, &serde_json::to_vec(&p)?)?;
            room_relay()?.session(&p).await.with_context(|| {
                format!(
                    "relay registration failed; retry with 'members --profile {}' when available",
                    dest.display()
                )
            })?;
            print_json(&serde_json::json!({"room":p.room()?,"member":p.id()?}))
        }
        Action::Room {
            profile: path,
            room,
            operation,
        } => {
            let p = profile(&path.context("--profile is required")?)?;
            room_cli::run(&room_relay()?, &p, room, operation).await
        }
        Action::Chat { profile: path } => chat::serve(room_relay()?, profile(&path)?).await,
        Action::Send {
            profile: path,
            room,
        } => {
            let p = profile(&path)?;
            if let Some(selected) = room {
                ensure!(
                    selected == p.room()?,
                    "selected room does not match the profile"
                );
            }
            let mut data = Vec::new();
            std::io::stdin()
                .take((MAX_TEXT + 1) as u64)
                .read_to_end(&mut data)?;
            std::str::from_utf8(&data).context("message must be UTF-8")?;
            let relay = room_relay()?;
            print_json(&send_text(&relay, &p, &data).await?)
        }
        Action::Listen {
            profile: path,
            room,
            after,
            limit,
        } => {
            stream(
                &room_relay()?,
                &profile(&path)?,
                room.as_deref(),
                after,
                limit,
                None,
            )
            .await
        }
        Action::EpochCandidates { profile: path } => {
            file_cli::candidates(&room_relay()?, &profile(&path)?).await
        }
        Action::EpochRotate {
            profile: path,
            member,
        } => file_cli::rotate(&room_relay()?, &profile(&path)?, member).await,
        Action::Attach {
            profile: path,
            file,
            resume,
        } => file_cli::attach(&room_relay()?, &profile(&path)?, &file, &resume).await,
        Action::Download {
            profile: path,
            id,
            output,
        } => file_cli::download(&room_relay()?, &profile(&path)?, &id, &output).await,
        Action::Members { profile: path } => {
            let p = profile(&path)?;
            let relay = room_relay()?;
            let s = relay.session(&p).await?;
            let members: Vec<_> = relay
                .members(&p, &s)
                .await?
                .iter()
                .map(|m| serde_json::json!({"id":m.id,"name":m.label}))
                .collect();
            print_json(&members)
        }
    }
}
