//! Axum HTTP layer for the account preview. No legacy room routes are mounted.
use crate::{
    account_protocol::{
        Approval, Challenge, ChallengeRequest, Proof, ProofRole, Purpose, Registration,
        RegistrationStatus, Rotation, transcript,
    },
    account_store::{
        self, AccountStore, StoreError, active_room_key, canonical, consume_exchange,
        exchange_record, random_hex, token_hash,
    },
    terminal_log::Stage,
};
use anyhow::{Context, Result, ensure};
use axum::{
    Json, Router,
    extract::{DefaultBodyLimit, State},
    http::{HeaderMap, StatusCode, header},
    response::{IntoResponse, Response},
    routing::{get, post},
};
use ed25519_dalek::{Signature, VerifyingKey};
use std::{
    collections::HashMap,
    net::SocketAddr,
    path::Path,
    sync::{Arc, Mutex},
    time::{Duration, Instant},
};

const CHALLENGE_TTL: Duration = Duration::from_secs(60);
const MAX_CHALLENGES: usize = 4096;
#[derive(Clone)]
struct App(Arc<Store>);
struct Store {
    db: AccountStore,
    challenges: Mutex<HashMap<String, PendingChallenge>>,
}
struct PendingChallenge {
    purpose: Purpose,
    key: String,
    new_key: Option<String>,
    expires: Instant,
}

struct Error(StatusCode, &'static str);
type Web<T> = std::result::Result<T, Error>;

impl IntoResponse for Error {
    fn into_response(self) -> Response {
        let mut response = (self.0, Json(serde_json::json!({"error": self.1}))).into_response();
        response.headers_mut().insert(
            header::CACHE_CONTROL,
            header::HeaderValue::from_static("no-store"),
        );
        response
    }
}
fn invalid() -> Error {
    Error(StatusCode::BAD_REQUEST, "invalid_request")
}
fn unauthorized() -> Error {
    Error(StatusCode::UNAUTHORIZED, "authentication_failed")
}
fn busy() -> Error {
    Error(StatusCode::TOO_MANY_REQUESTS, "capacity_exceeded")
}
impl From<StoreError> for Error {
    fn from(e: StoreError) -> Self {
        match e {
            StoreError::Authentication => unauthorized(),
            StoreError::Pending => Error(StatusCode::FORBIDDEN, "registration_pending"),
            StoreError::NotFound => Error(StatusCode::NOT_FOUND, "registration_not_found"),
            StoreError::KeyUnavailable => Error(StatusCode::CONFLICT, "signing_key_unavailable"),
            StoreError::Capacity => busy(),
            StoreError::Persistence => {
                Error(StatusCode::INTERNAL_SERVER_ERROR, "persistence_error")
            }
        }
    }
}
fn mutex_error<T>(_: std::sync::PoisonError<T>) -> Error {
    Error(StatusCode::INTERNAL_SERVER_ERROR, "persistence_error")
}
fn key(s: &str) -> Web<VerifyingKey> {
    let k = VerifyingKey::from_bytes(&canonical(s).ok_or_else(invalid)?).map_err(|_| invalid())?;
    if k.is_weak() {
        return Err(invalid());
    }
    Ok(k)
}
fn verified_signature(k: &str, sig: &str, message: &[u8]) -> Web<()> {
    let signature = Signature::from_bytes(&canonical(sig).ok_or_else(invalid)?);
    key(k)?
        .verify_strict(message, &signature)
        .map_err(|_| unauthorized())
}

fn app(db: AccountStore) -> App {
    App(Arc::new(Store {
        db,
        challenges: Mutex::new(HashMap::new()),
    }))
}
fn router(state: App) -> Router {
    Router::new()
        .route("/v2/auth/challenges", post(challenge))
        .route("/v2/registrations", post(register))
        .route("/v2/registrations/status", post(registration_status))
        .route("/v2/sessions", post(login))
        .route("/v2/me", get(me))
        .route("/v2/account/keys/rotate", post(rotate))
        .layer(DefaultBodyLimit::max(8 * 1024))
        .with_state(state)
}

pub async fn run(bind: SocketAddr, db: &Path) -> Result<()> {
    run_with_logs(bind, db, false).await
}

pub async fn run_with_logs(bind: SocketAddr, db: &Path, log_stdout: bool) -> Result<()> {
    ensure!(
        bind.ip().is_loopback(),
        "account preview must bind to loopback; use a trusted HTTPS reverse proxy for remote access"
    );
    crate::listener_db::claim(db, crate::listener_db::ListenerMode::AccountOnly)?;
    let listener = tokio::net::TcpListener::bind(bind)
        .await
        .context("bind account listener")?;
    let app = router(app(AccountStore::open(db)?)).route("/health", get(|| async { "ok" }));
    let app = crate::terminal_log::with_http(app, log_stdout, "account");
    let addr = listener.local_addr()?;
    if log_stdout {
        crate::terminal_log::emit(true, format_args!("account listening addr={addr}"));
    } else {
        eprintln!("Antikythera account preview listening on {addr}");
    }
    axum::serve(listener, app)
        .with_graceful_shutdown(async {
            let _ = tokio::signal::ctrl_c().await;
        })
        .await?;
    Ok(())
}

/// Local operator action. This function is not reachable from any HTTP route.
pub fn approve(path: &Path, registration_id: &str) -> Result<Approval> {
    account_store::approve(path, registration_id)
}
fn private<T: serde::Serialize>(body: T) -> impl IntoResponse {
    ([(header::CACHE_CONTROL, "no-store")], Json(body))
}

fn registration_response(registration: Registration) -> Response {
    let stage = match registration.status {
        RegistrationStatus::Pending => "registration_pending",
        RegistrationStatus::Approved => "registration_approved",
    };
    let mut response = private(registration).into_response();
    response.extensions_mut().insert(Stage(stage));
    response
}

async fn challenge(
    State(app): State<App>,
    Json(req): Json<ChallengeRequest>,
) -> Web<impl IntoResponse> {
    key(&req.signing_key)?;
    match (&req.purpose, &req.new_signing_key) {
        (Purpose::Rotate, Some(new_key)) if new_key != &req.signing_key => {
            key(new_key)?;
        }
        (Purpose::Rotate, _) | (_, Some(_)) => return Err(invalid()),
        _ => {}
    }
    let mut challenges = app.0.challenges.lock().map_err(mutex_error)?;
    let now = Instant::now();
    challenges.retain(|_, c| c.expires > now);
    if challenges.len() >= MAX_CHALLENGES {
        return Err(busy());
    }
    let nonce = random_hex();
    challenges.insert(
        nonce.clone(),
        PendingChallenge {
            purpose: req.purpose,
            key: req.signing_key,
            new_key: req.new_signing_key,
            expires: now + CHALLENGE_TTL,
        },
    );
    Ok(private(Challenge { nonce }))
}

fn consume(app: &App, purpose: Purpose, key: &str, nonce: &str, new_key: Option<&str>) -> Web<()> {
    canonical::<32>(nonce).ok_or_else(invalid)?;
    let mut challenges = app.0.challenges.lock().map_err(mutex_error)?;
    let item = challenges.get(nonce).ok_or_else(unauthorized)?;
    if item.expires <= Instant::now() {
        challenges.remove(nonce);
        return Err(unauthorized());
    }
    if item.purpose != purpose || item.key != key || item.new_key.as_deref() != new_key {
        return Err(unauthorized());
    }
    challenges.remove(nonce);
    Ok(())
}

fn verify(app: &App, purpose: Purpose, req: &Proof) -> Web<()> {
    let message = transcript(
        purpose,
        &req.signing_key,
        &req.nonce,
        None,
        ProofRole::Current,
    )
    .map_err(|_| invalid())?;
    verified_signature(&req.signing_key, &req.signature, &message)?;
    consume(app, purpose, &req.signing_key, &req.nonce, None)
}

async fn register(State(app): State<App>, Json(req): Json<Proof>) -> Web<impl IntoResponse> {
    verify(&app, Purpose::Register, &req)?;
    Ok(registration_response(app.0.db.register(&req.signing_key)?))
}
async fn registration_status(
    State(app): State<App>,
    Json(req): Json<Proof>,
) -> Web<impl IntoResponse> {
    verify(&app, Purpose::RegistrationStatus, &req)?;
    Ok(registration_response(app.0.db.status(&req.signing_key)?))
}
async fn login(State(app): State<App>, Json(req): Json<Proof>) -> Web<impl IntoResponse> {
    verify(&app, Purpose::Login, &req)?;
    Ok(private(app.0.db.login(&req.signing_key)?))
}
fn bearer(headers: &HeaderMap) -> Web<&str> {
    headers
        .get(header::AUTHORIZATION)
        .and_then(|h| h.to_str().ok())
        .and_then(|h| h.strip_prefix("Bearer "))
        .ok_or_else(unauthorized)
}
async fn me(State(app): State<App>, headers: HeaderMap) -> Web<impl IntoResponse> {
    Ok(private(app.0.db.account(bearer(&headers)?)?))
}
async fn rotate(
    State(app): State<App>,
    headers: HeaderMap,
    Json(req): Json<Rotation>,
) -> Web<impl IntoResponse> {
    let token = bearer(&headers)?;
    if app.0.db.account(token)?.signing_key != req.signing_key {
        return Err(unauthorized());
    }
    for (signer, sig, role) in [
        (&req.signing_key, &req.signature, ProofRole::Current),
        (&req.new_signing_key, &req.new_signature, ProofRole::New),
    ] {
        let msg = transcript(
            Purpose::Rotate,
            &req.signing_key,
            &req.nonce,
            Some(&req.new_signing_key),
            role,
        )
        .map_err(|_| invalid())?;
        verified_signature(signer, sig, &msg)?;
    }
    consume(
        &app,
        Purpose::Rotate,
        &req.signing_key,
        &req.nonce,
        Some(&req.new_signing_key),
    )?;
    Ok(private(app.0.db.rotate(
        token,
        &req.signing_key,
        &req.new_signing_key,
    )?))
}

#[cfg(test)]
#[path = "account_server_test.rs"]
mod tests;

/// Build account endpoints for a combined listener. The caller has already
/// claimed this database for managed rooms and provides the health route.
pub fn managed_account_routes(db: &Path) -> Result<Router> {
    Ok(router(app(AccountStore::open(db)?)))
}

/// Link held by a room grant after exchanging its one-use account bearer.
/// Account key rotation, account approval and original expiry still govern it.
#[derive(Clone)]
pub struct RoomAccountSession {
    user_id: String,
    signing_key: String,
    expires: i64,
}
impl RoomAccountSession {
    pub fn is_active(&self, db: &rusqlite::Connection) -> Result<bool> {
        active_room_key(db, &self.user_id, &self.signing_key, self.expires)
            .map_err(|_| anyhow::anyhow!("could not verify account session"))
    }
}

/// Validated account bearer ready for transactionally binding a room profile
/// and deleting its hashed login record. Never retained in a room grant.
pub struct RoomAccountClaim {
    hash: [u8; 32],
    link: RoomAccountSession,
}
impl RoomAccountClaim {
    pub fn user_id(&self) -> &str {
        &self.link.user_id
    }

    /// A new authenticated exchange can reuse this narrower room grant, but
    /// cannot extend its lifetime or cross a key generation.
    pub fn covers(&self, issued: &RoomAccountSession) -> bool {
        self.link.user_id == issued.user_id
            && self.link.signing_key == issued.signing_key
            && self.link.expires >= issued.expires
    }

    /// Must be called inside the same SQLite write transaction as room binding.
    pub fn exchange(self, db: &rusqlite::Transaction<'_>) -> Result<Option<RoomAccountSession>> {
        match exchange_record(db, &self.hash) {
            Ok((account, expires))
                if account.user_id == self.link.user_id
                    && account.signing_key == self.link.signing_key
                    && expires == self.link.expires => {}
            Ok(_) | Err(StoreError::Authentication) => return Ok(None),
            Err(_) => anyhow::bail!("could not verify account exchange"),
        }
        match consume_exchange(db, &self.hash) {
            Ok(()) => Ok(Some(self.link)),
            Err(StoreError::Authentication) => Ok(None),
            Err(_) => anyhow::bail!("could not consume account exchange"),
        }
    }
}

pub fn room_account_session(
    db: &rusqlite::Connection,
    token: &str,
) -> Result<Option<RoomAccountClaim>> {
    let Ok(hash) = token_hash(token) else {
        return Ok(None);
    };
    match exchange_record(db, &hash) {
        Ok((account, expires)) => Ok(Some(RoomAccountClaim {
            hash,
            link: RoomAccountSession {
                user_id: account.user_id,
                signing_key: account.signing_key,
                expires,
            },
        })),
        Err(StoreError::Authentication) => Ok(None),
        Err(_) => anyhow::bail!("could not verify account session"),
    }
}
