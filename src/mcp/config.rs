use anyhow::{Context, Result, ensure};
use clap::Parser;
use sha2::{Digest, Sha256};
use std::{
    fs::{self, File},
    io::Read,
    net::SocketAddr,
    path::{Path, PathBuf},
};
use subtle::ConstantTimeEq;

#[derive(Parser)]
#[command(about = "Local-only authenticated MCP bridge to one Antikythera room")]
pub struct Args {
    #[arg(long, default_value = "127.0.0.1:7880")]
    pub bind: SocketAddr,
    #[arg(long, default_value = "http://127.0.0.1:7878")]
    pub relay: String,
    /// Trusted Antikythera executable, supplied by the operator.
    #[arg(long)]
    pub cli: PathBuf,
    /// Agent's existing private room profile.
    #[arg(long)]
    pub profile: PathBuf,
    /// Use an approved account slot from the macOS CLI for an account-gated relay.
    #[arg(long)]
    pub account_slot: Option<String>,
    #[arg(long)]
    pub room: String,
    /// Private file containing a 32-byte random token as lowercase hex.
    #[arg(long)]
    pub token_file: PathBuf,
    /// Opt in to exposing the send tool independently of room management.
    #[arg(long)]
    pub allow_send: bool,
    /// Expose member listing, removal, key rotation and permanent group deletion.
    #[arg(long)]
    pub allow_room_admin: bool,
    /// Trace MCP requests and tool outcomes to stdout without logging arguments or results.
    #[arg(long)]
    pub log_stdout: bool,
}

pub struct Config {
    pub relay: String,
    pub cli: PathBuf,
    pub profile: PathBuf,
    pub account_slot: Option<String>,
    pub room: String,
    pub allow_send: bool,
    pub allow_room_admin: bool,
    pub(super) digest: [u8; 32],
}

pub fn is_hex_id(value: &str) -> bool {
    value.len() == 64
        && value
            .bytes()
            .all(|b| b.is_ascii_digit() || (b'a'..=b'f').contains(&b))
}

impl Config {
    pub fn load(args: Args) -> Result<Self> {
        ensure!(
            args.bind.ip().is_loopback(),
            "MCP must bind to a loopback IP"
        );
        ensure!(is_hex_id(&args.room), "invalid room ID");
        if let Some(slot) = &args.account_slot {
            ensure!(
                (1..=64).contains(&slot.len())
                    && slot
                        .bytes()
                        .all(|b| b.is_ascii_alphanumeric() || matches!(b, b'-' | b'_')),
                "account slot must be 1–64 letters, digits, hyphens or underscores"
            );
        }
        let relay = reqwest::Url::parse(&args.relay).context("invalid relay URL")?;
        let local = matches!(relay.host_str(), Some("localhost" | "127.0.0.1" | "[::1]"));
        ensure!(
            (relay.scheme() == "https" || (relay.scheme() == "http" && local))
                && relay.port_or_known_default().is_some()
                && relay.username().is_empty()
                && relay.password().is_none()
                && relay.query().is_none()
                && relay.fragment().is_none()
                && relay.path() == "/",
            "relay must be an HTTPS origin or a loopback HTTP origin"
        );
        let cli = fs::canonicalize(&args.cli).context("invalid CLI path")?;
        ensure!(cli.is_file(), "CLI must be a regular file");
        let profile = fs::canonicalize(&args.profile).context("invalid profile path")?;
        private_file(&profile).context("invalid private room profile")?;
        let mut bytes = Vec::new();
        private_file(&args.token_file)?
            .take(67)
            .read_to_end(&mut bytes)?;
        let value = std::str::from_utf8(&bytes)?.trim_end_matches(['\r', '\n']);
        ensure!(
            bytes.len() <= 66 && is_hex_id(value),
            "invalid MCP token format"
        );
        Ok(Self {
            relay: relay.into(),
            cli,
            profile,
            account_slot: args.account_slot,
            room: args.room,
            allow_send: args.allow_send,
            allow_room_admin: args.allow_room_admin,
            digest: Sha256::digest(value.as_bytes()).into(),
        })
    }

    pub fn accepts(&self, auth: &str) -> bool {
        let Some((scheme, value)) = auth.split_once(' ') else {
            return false;
        };
        if !scheme.eq_ignore_ascii_case("bearer") || !is_hex_id(value) {
            return false;
        }
        let digest: [u8; 32] = Sha256::digest(value.as_bytes()).into();
        self.digest.ct_eq(&digest).into()
    }
}

fn private_file(path: &Path) -> Result<File> {
    let before = fs::symlink_metadata(path)?;
    ensure!(before.is_file(), "private path must be a regular file");
    let file = File::open(path)?;
    let after = file.metadata()?;
    ensure!(after.is_file(), "private path must be a regular file");
    #[cfg(unix)]
    {
        use std::os::unix::fs::MetadataExt;
        ensure!(
            before.ino() == after.ino() && before.dev() == after.dev(),
            "private path changed"
        );
        ensure!(
            after.mode() & 0o077 == 0,
            "private file must not grant group or other access"
        );
    }
    Ok(file)
}
