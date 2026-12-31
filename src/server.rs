#[path = "managed_rooms.rs"]
mod managed;
#[path = "room_delete.rs"]
mod room_delete;

#[path = "contact_api.rs"]
mod contacts;
#[path = "file_api.rs"]
mod file;

use crate::{
    group_text::{GroupEntry, GroupText},
    protocol::*,
};
use antikythera::{
    account_protocol::room_grant_transcript,
    account_server::{RoomAccountSession, managed_account_routes, room_account_session},
    listener_db::{self, ListenerMode},
    terminal_log,
};
use anyhow::{Context, ensure};
use axum::{
    Json, Router,
    extract::{DefaultBodyLimit, Path as RoutePath, Query, State},
    http::{HeaderMap, StatusCode, header},
    response::{
        IntoResponse, Response, Sse,
        sse::{Event, KeepAlive},
    },
    routing::{get, post},
};
use rusqlite::{Connection, OptionalExtension, params};
use serde::{Deserialize, Serialize};
use std::{
    collections::HashMap,
    convert::Infallible,
    net::SocketAddr,
    path::Path,
    sync::{Arc, Mutex},
    time::{Duration, Instant},
};
use tokio::sync::broadcast;

const NONCE_TTL: Duration = Duration::from_secs(60);
const SESSION_TTL: Duration = Duration::from_secs(24 * 3600);
const MANAGED_ROOM_TTL: Duration = Duration::from_secs(120);
const MAX_AUTH: usize = 4096;
type Web<T> = Result<T, Error>;

#[derive(Clone)]
struct App(Arc<Store>);
struct Store {
    db: Mutex<Connection>,
    auth: Mutex<AuthCache>,
    updates: broadcast::Sender<()>,
    objects: Option<crate::objects::Store>,
    managed: bool,
    log_stdout: bool,
}
#[derive(Default)]
struct AuthCache {
    challenges: HashMap<String, Instant>,
    sessions: HashMap<String, Grant>,
}
#[derive(Clone)]
struct Grant {
    room: String,
    member: String,
    expires: Instant,
    account: Option<RoomAccountSession>,
}
struct Error(StatusCode, &'static str);
impl IntoResponse for Error {
    fn into_response(self) -> Response {
        (self.0, Json(serde_json::json!({"error":self.1}))).into_response()
    }
}
fn db_err(err: impl std::fmt::Display) -> Error {
    eprintln!("database: {err}");
    Error(StatusCode::INTERNAL_SERVER_ERROR, "persistence error")
}
fn unauthorized() -> Error {
    Error(StatusCode::UNAUTHORIZED, "authentication failed")
}
fn busy() -> Error {
    Error(StatusCode::TOO_MANY_REQUESTS, "too many pending requests")
}
fn conflict() -> Error {
    Error(
        StatusCode::CONFLICT,
        "roster changed; retry send after refreshing",
    )
}

pub async fn run(bind: SocketAddr, db: &Path, log_stdout: bool) -> anyhow::Result<()> {
    run_mode(bind, db, false, log_stdout).await
}

pub async fn run_account_rooms(
    bind: SocketAddr,
    db: &Path,
    log_stdout: bool,
) -> anyhow::Result<()> {
    ensure!(
        bind.ip().is_loopback(),
        "managed room preview must bind to loopback; use a trusted HTTPS reverse proxy for remote access"
    );
    ensure!(
        !db.as_os_str().is_empty() && db.as_os_str() != ":memory:",
        "managed room preview requires a shared SQLite file"
    );
    run_mode(bind, db, true, log_stdout).await
}

async fn run_mode(
    bind: SocketAddr,
    path: &Path,
    managed: bool,
    log_stdout: bool,
) -> anyhow::Result<()> {
    let router = room_router(path, managed, log_stdout)?;
    let listener = tokio::net::TcpListener::bind(bind)
        .await
        .context("bind server address")?;
    let addr = listener.local_addr()?;
    if log_stdout {
        let mode = if managed { "managed" } else { "legacy" };
        terminal_log::emit(
            true,
            format_args!("relay listening addr={addr} mode={mode}"),
        );
    } else {
        eprintln!("Antikythera listening on {addr}");
    }
    axum::serve(listener, router)
        .with_graceful_shutdown(async {
            let _ = tokio::signal::ctrl_c().await;
        })
        .await?;
    Ok(())
}

fn room_router(path: &Path, managed: bool, log_stdout: bool) -> anyhow::Result<Router> {
    listener_db::claim(
        path,
        if managed {
            ListenerMode::ManagedRooms
        } else {
            ListenerMode::LegacyRooms
        },
    )?;
    let account_router = if managed {
        Some(managed_account_routes(path)?)
    } else {
        None
    };
    let db = Connection::open(path)?;
    db.busy_timeout(Duration::from_secs(5))?;
    db.execute_batch(
        "
      PRAGMA journal_mode=WAL;
      PRAGMA foreign_keys=ON;
      CREATE TABLE IF NOT EXISTS members (
        room TEXT NOT NULL, id TEXT NOT NULL, data TEXT NOT NULL, PRIMARY KEY(room,id)
      );
      CREATE TABLE IF NOT EXISTS messages (
        cursor INTEGER PRIMARY KEY AUTOINCREMENT, room TEXT NOT NULL, id TEXT NOT NULL,
        entry TEXT NOT NULL, UNIQUE(room,id)
      );
      CREATE INDEX IF NOT EXISTS room_feed ON messages(room,cursor);
    ",
    )?;
    room_delete::migrate(&db)?;
    file::migrate(&db)?;
    contacts::migrate(&db)?;
    if managed {
        managed::migrate(&db)?;
    }
    let (updates, _) = broadcast::channel(128);
    let app = App(Arc::new(Store {
        db: Mutex::new(db),
        auth: Mutex::new(AuthCache::default()),
        updates,
        objects: crate::objects::Store::from_env()?,
        managed,
        log_stdout,
    }));
    room_delete::start_cleanup(&app);
    let router = Router::new()
        .route("/v1/rooms/delete", post(room_delete::delete))
        .route("/health", get(|| async { "ok" }))
        .route("/v1/challenge", post(make_nonce))
        .route("/v1/session", post(register))
        .route("/v1/roster", get(roster))
        .route("/v1/messages", post(send_message))
        .route("/v1/events", get(feed))
        .route("/v1/rooms/{room}/events", get(room_feed))
        .merge(file::routes())
        .layer(DefaultBodyLimit::max(192 * 1024));
    let router = if managed {
        router
    } else {
        router.merge(contacts::routes())
    };
    let router = router.with_state(app);
    let router = if let Some(accounts) = account_router {
        router.merge(accounts)
    } else {
        router
    };
    Ok(terminal_log::with_http(router, log_stdout, "relay"))
}
async fn make_nonce(State(app): State<App>) -> Web<Json<Nonce>> {
    let mut a = app.0.auth.lock().map_err(db_err)?;
    a.challenges.retain(|_, t| *t > Instant::now());
    if a.challenges.len() >= MAX_AUTH {
        return Err(busy());
    }
    let nonce = fresh();
    a.challenges
        .insert(nonce.clone(), Instant::now() + NONCE_TTL);
    Ok(Json(Nonce { nonce }))
}
fn consume_nonce(app: &App, nonce: &str) -> Web<()> {
    let mut a = app.0.auth.lock().map_err(db_err)?;
    if a.challenges
        .remove(nonce)
        .is_none_or(|t| t <= Instant::now())
    {
        return Err(unauthorized());
    }
    Ok(())
}
async fn register(
    State(app): State<App>,
    headers: HeaderMap,
    Json(req): Json<Auth>,
) -> Web<Json<Session>> {
    let claim = if app.0.managed {
        let db = app.0.db.lock().map_err(db_err)?;
        Some(
            room_account_session(&db, bearer(&headers)?)
                .map_err(db_err)?
                .ok_or_else(unauthorized)?,
        )
    } else {
        consume_nonce(&app, &req.nonce)?;
        None
    };
    req.member.verify(&req.room).map_err(|_| unauthorized())?;
    let signed = match &claim {
        Some(a) => room_grant_transcript(&req.room, &req.member.id, &req.nonce, a.user_id()),
        None => auth_bytes(&req.room, &req.member.id, &req.nonce),
    }
    .map_err(|_| unauthorized())?;
    req.member
        .verify_sig(&signed, &req.sig)
        .map_err(|_| unauthorized())?;
    if claim.is_some() {
        consume_nonce(&app, &req.nonce)?;
    }
    let mut a = app.0.auth.lock().map_err(db_err)?;
    a.sessions.retain(|_, v| v.expires > Instant::now());
    let reusable = claim.as_ref().and_then(|claim| {
        a.sessions.iter().find_map(|(token, g)| {
            (g.room == req.room
                && g.member == req.member.id
                && g.account.as_ref().is_some_and(|link| claim.covers(link)))
            .then(|| token.clone())
        })
    });
    if reusable.is_none() && a.sessions.len() >= MAX_AUTH {
        return Err(busy());
    }
    let account = {
        let mut db = app.0.db.lock().map_err(db_err)?;
        let tx = db
            .transaction_with_behavior(rusqlite::TransactionBehavior::Immediate)
            .map_err(db_err)?;
        room_delete::ensure_open(&tx, &req.room)?;
        let account = if let Some(claim) = claim {
            managed::bind(&tx, &req.room, claim.user_id(), &req.member.id)?;
            Some(
                claim
                    .exchange(&tx)
                    .map_err(db_err)?
                    .ok_or_else(unauthorized)?,
            )
        } else {
            None
        };
        contacts::require_room_join(&tx, &req.room, &req.member.id)?;
        let count: i64 = tx
            .query_row(
                "SELECT count(*) FROM members WHERE room=?1",
                [&req.room],
                |r| r.get(0),
            )
            .map_err(db_err)?;
        let existing: Option<i64> = tx
            .query_row(
                "SELECT 1 FROM members WHERE room=?1 AND id=?2",
                params![req.room, req.member.id],
                |r| r.get(0),
            )
            .optional()
            .map_err(db_err)?;
        if count >= MAX_MEMBERS as i64 && existing.is_none() {
            return Err(Error(StatusCode::CONFLICT, "room is full"));
        }
        tx.execute(
            "INSERT INTO members(room,id,data) VALUES (?1,?2,?3)
            ON CONFLICT(room,id) DO UPDATE SET data=excluded.data",
            params![
                req.room,
                req.member.id,
                serde_json::to_string(&req.member).map_err(db_err)?
            ],
        )
        .map_err(db_err)?;
        tx.commit().map_err(db_err)?;
        account
    };
    if let Some(token) = reusable {
        // Report the original deadline. Reuse must never restart the clock.
        let remaining = a.sessions[&token]
            .expires
            .saturating_duration_since(Instant::now());
        return Ok(Json(Session {
            token,
            remaining_ms: Some(remaining.as_millis() as u64),
        }));
    }
    let token = fresh();
    let ttl = if account.is_some() {
        MANAGED_ROOM_TTL
    } else {
        SESSION_TTL
    };
    a.sessions.insert(
        token.clone(),
        Grant {
            room: req.room,
            member: req.member.id,
            expires: Instant::now() + ttl,
            account,
        },
    );
    Ok(Json(Session {
        token,
        remaining_ms: app.0.managed.then_some(ttl.as_millis() as u64),
    }))
}
fn bearer(headers: &HeaderMap) -> Web<&str> {
    headers
        .get(header::AUTHORIZATION)
        .and_then(|h| h.to_str().ok())
        .and_then(|v| v.strip_prefix("Bearer "))
        .ok_or_else(unauthorized)
}
fn verify_account_link(db: &Connection, g: &Grant) -> Web<()> {
    room_delete::ensure_open(db, &g.room)?;
    if g.expires <= Instant::now() {
        return Err(unauthorized());
    }
    if let Some(link) = &g.account
        && !link.is_active(db).map_err(db_err)?
    {
        return Err(unauthorized());
    }
    Ok(())
}
fn auth(app: &App, headers: &HeaderMap) -> Web<Grant> {
    let token = bearer(headers)?;
    let grant = app
        .0
        .auth
        .lock()
        .map_err(db_err)?
        .sessions
        .get(token)
        .filter(|g| g.expires > Instant::now())
        .cloned()
        .ok_or_else(unauthorized)?;
    if grant.account.is_some() {
        let db = app.0.db.lock().map_err(db_err)?;
        verify_account_link(&db, &grant)?;
    }
    Ok(grant)
}
fn members(db: &Connection, room: &str) -> Web<Vec<Member>> {
    let mut stmt = db
        .prepare("SELECT data FROM members WHERE room=?1 ORDER BY id")
        .map_err(db_err)?;
    let rows = stmt
        .query_map([room], |r| r.get::<_, String>(0))
        .map_err(db_err)?;
    rows.map(|row| serde_json::from_str(&row.map_err(db_err)?).map_err(db_err))
        .collect()
}
async fn roster(State(app): State<App>, headers: HeaderMap) -> Web<Json<Vec<Member>>> {
    let g = auth(&app, &headers)?;
    let db = app.0.db.lock().map_err(db_err)?;
    Ok(Json(file::current_members(&db, &g)?))
}
#[derive(Deserialize)]
#[serde(untagged)]
enum IncomingText {
    Group(GroupText),
    Legacy(Message),
}

async fn send_message(
    State(app): State<App>,
    headers: HeaderMap,
    Json(incoming): Json<IncomingText>,
) -> Web<Json<Posted>> {
    let g = auth(&app, &headers)?;
    let (cursor, is_new) = {
        let mut conn = app.0.db.lock().map_err(db_err)?;
        let db = conn
            .transaction_with_behavior(rusqlite::TransactionBehavior::Immediate)
            .map_err(db_err)?;
        let active = file::current_epoch_if_allowed(&db, &g)?;
        let roster = file::current_members(&db, &g)?;
        if contacts::is_direct(&db, &g.room)? && roster.len() != 2 {
            return Err(Error(
                StatusCode::CONFLICT,
                "waiting for both direct room participants",
            ));
        }
        let sender = roster
            .iter()
            .find(|m| m.id == g.member)
            .ok_or_else(unauthorized)?;
        let invalid = |_| {
            Error(
                StatusCode::BAD_REQUEST,
                "invalid message signature or envelope",
            )
        };
        let (id, entry) = match incoming {
            IncomingText::Legacy(message) => {
                if message.sender != g.member {
                    return Err(unauthorized());
                }
                if active.is_some()
                    || message.boxes.len() != roster.len()
                    || roster.iter().any(|m| !message.boxes.contains_key(&m.id))
                {
                    return Err(conflict());
                }
                message.verify(&g.room, sender).map_err(invalid)?;
                (
                    message.id.clone(),
                    WireEvent::Text(Entry {
                        cursor: 0,
                        sender: sender.clone(),
                        message,
                    }),
                )
            }
            IncomingText::Group(group) => {
                if group.sender != g.member {
                    return Err(unauthorized());
                }
                if active.is_none_or(|e| e.number != group.epoch) {
                    return Err(conflict());
                }
                group.verify(&g.room, sender).map_err(invalid)?;
                (
                    group.id.clone(),
                    WireEvent::Group(GroupEntry {
                        cursor: 0,
                        sender: sender.clone(),
                        group,
                    }),
                )
            }
        };
        let data = serde_json::to_string(&entry).map_err(db_err)?;
        let written = db.execute("INSERT INTO messages(room,id,entry) VALUES (?1,?2,?3) ON CONFLICT(room,id) DO NOTHING",
                                 params![g.room,id,data]).map_err(db_err)?;
        let cursor = if written == 0 {
            let (cursor, saved): (i64, String) = db
                .query_row(
                    "SELECT cursor,entry FROM messages WHERE room=?1 AND id=?2",
                    params![g.room, id],
                    |r| Ok((r.get(0)?, r.get(1)?)),
                )
                .map_err(db_err)?;
            let saved: WireEvent = serde_json::from_str(&saved).map_err(db_err)?;
            if saved.text_signature() != entry.text_signature() {
                return Err(Error(StatusCode::CONFLICT, "message ID reused"));
            }
            cursor
        } else {
            db.last_insert_rowid()
        };
        db.commit().map_err(db_err)?;
        (cursor, written != 0)
    };
    terminal_log::emit(
        app.0.log_stdout,
        format_args!("relay message_committed cursor={cursor} new={is_new}"),
    );
    let _ = app.0.updates.send(());
    Ok(Json(Posted { cursor }))
}
#[derive(Deserialize, Serialize)]
#[serde(untagged)]
enum WireEvent {
    Text(Entry),
    Group(GroupEntry),
    Attachment(crate::attachment::Notice),
}
impl WireEvent {
    fn cursor(&self) -> i64 {
        match self {
            Self::Text(e) => e.cursor,
            Self::Group(e) => e.cursor,
            Self::Attachment(e) => e.cursor,
        }
    }
    fn text_signature(&self) -> Option<&str> {
        match self {
            Self::Text(e) => Some(&e.message.sig),
            Self::Group(e) => Some(&e.group.sig),
            Self::Attachment(_) => None,
        }
    }
    fn event_type(&self) -> &'static str {
        match self {
            Self::Text(_) => "message",
            Self::Group(_) => "group-message",
            Self::Attachment(_) => "attachment",
        }
    }
}
fn read_batch(app: &App, grant: &Grant, after: i64) -> Web<(i64, Vec<WireEvent>)> {
    let db = app.0.db.lock().map_err(db_err)?;
    contacts::require_room_join(&db, &grant.room, &grant.member)?;
    file::current_epoch_if_allowed(&db, grant)?;
    let mut stmt=db.prepare("SELECT cursor,entry FROM messages WHERE room=?1 AND cursor>?2 ORDER BY cursor LIMIT 50").map_err(db_err)?;
    let rows = stmt
        .query_map(params![grant.room, after], |r| {
            Ok((r.get::<_, i64>(0)?, r.get::<_, String>(1)?))
        })
        .map_err(db_err)?;
    let mut cursor = after;
    let mut results = Vec::new();
    for row in rows {
        let (id, s) = row.map_err(db_err)?;
        cursor = id;
        match serde_json::from_str::<WireEvent>(&s).map_err(db_err)? {
            WireEvent::Text(mut e) => {
                if e.message.boxes.contains_key(&grant.member) {
                    e.cursor = id;
                    results.push(WireEvent::Text(e));
                }
            }
            WireEvent::Group(mut e) => {
                if file::epoch_member(&db, grant, e.group.epoch)? {
                    e.cursor = id;
                    results.push(WireEvent::Group(e));
                }
            }
            WireEvent::Attachment(mut e) => {
                if file::epoch_member(&db, grant, e.epoch)? {
                    e.cursor = id;
                    results.push(WireEvent::Attachment(e));
                }
            }
        }
    }
    Ok((cursor, results))
}
#[derive(Deserialize)]
struct Feed {
    after: Option<i64>,
}
async fn feed(
    State(app): State<App>,
    headers: HeaderMap,
    Query(q): Query<Feed>,
) -> Web<impl IntoResponse> {
    feed_for(app, headers, q, None).await
}
async fn room_feed(
    State(app): State<App>,
    RoutePath(room): RoutePath<String>,
    headers: HeaderMap,
    Query(q): Query<Feed>,
) -> Web<impl IntoResponse> {
    feed_for(app, headers, q, Some(room)).await
}
async fn feed_for(
    app: App,
    headers: HeaderMap,
    q: Feed,
    requested_room: Option<String>,
) -> Web<impl IntoResponse> {
    let g = auth(&app, &headers)?;
    check_feed_room(requested_room.as_deref(), &g)?;
    let mut cursor = if let Some(h) = headers.get("last-event-id") {
        h.to_str()
            .ok()
            .and_then(|s| s.parse::<i64>().ok())
            .ok_or(Error(StatusCode::BAD_REQUEST, "invalid cursor"))?
    } else {
        q.after.unwrap_or(0)
    };
    if cursor < 0 {
        return Err(Error(StatusCode::BAD_REQUEST, "invalid cursor"));
    }
    {
        let db = app.0.db.lock().map_err(db_err)?;
        contacts::require_room_join(&db, &g.room, &g.member)?;
        file::current_epoch_if_allowed(&db, &g)?;
    }
    let mut updates = app.0.updates.subscribe();
    let stream = async_stream::stream! {
        terminal_log::emit(app.0.log_stdout, format_args!("relay sse_open after={cursor}"));
        let _close = SseClose(app.0.log_stdout);
        while Instant::now()<g.expires {
            match read_batch(&app,&g,cursor) {
                Ok((end,rows)) if end>cursor => {
                    cursor=end;
                    for entry in rows {
                        // A slow reader may have yielded control during a rotation or deletion.
                        if !updates.is_empty() && !app.0.db.lock().is_ok_and(|db|file::current_epoch_if_allowed(&db,&g).is_ok()) {
                            yield Ok(Event::default().event("error").data("room access ended"));
                            return;
                        }
                        match Event::default().event(entry.event_type()).id(entry.cursor().to_string()).json_data(&entry) {
                            Ok(event)=>{
                                terminal_log::emit(app.0.log_stdout, format_args!("relay sse_emit cursor={}", entry.cursor()));
                                yield Ok::<Event,Infallible>(event);
                            }
                            Err(_)=>{yield Ok(Event::default().event("error").data("encode error"));return;}
                        }
                    }
                }
                Ok(_)=>{ let _=tokio::time::timeout(Duration::from_secs(5),updates.recv()).await; }
                Err(e)=>{yield Ok(Event::default().event("error").data(e.1));return;}
            }
        }
    };
    Ok((
        [
            (header::CACHE_CONTROL, "no-cache, no-transform"),
            (header::HeaderName::from_static("x-accel-buffering"), "no"),
        ],
        Sse::new(stream).keep_alive(KeepAlive::default()),
    ))
}

struct SseClose(bool);

impl Drop for SseClose {
    fn drop(&mut self) {
        terminal_log::emit(self.0, format_args!("relay sse_close"));
    }
}

fn check_feed_room(room: Option<&str>, grant: &Grant) -> Web<()> {
    if let Some(room) = room {
        bytes::<32>(room).map_err(|_| Error(StatusCode::BAD_REQUEST, "invalid room id"))?;
        if room != grant.room {
            return Err(Error(
                StatusCode::FORBIDDEN,
                "token does not grant access to this room",
            ));
        }
    }
    Ok(())
}

#[cfg(test)]
mod feed_tests {
    use super::*;

    #[test]
    fn explicit_room_is_narrower_than_a_room_grant() {
        let grant = Grant {
            room: "ab".repeat(32),
            member: "01".repeat(32),
            expires: Instant::now() + SESSION_TTL,
            account: None,
        };
        assert!(check_feed_room(None, &grant).is_ok());
        assert!(check_feed_room(Some(&grant.room), &grant).is_ok());
        assert_eq!(
            check_feed_room(Some(&"cd".repeat(32)), &grant)
                .err()
                .unwrap()
                .0,
            StatusCode::FORBIDDEN
        );
        assert_eq!(
            check_feed_room(Some("anything"), &grant).err().unwrap().0,
            StatusCode::BAD_REQUEST
        );
    }
}

#[cfg(test)]
#[path = "managed_rooms_test.rs"]
mod managed_tests;
