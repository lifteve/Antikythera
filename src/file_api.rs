use super::*;
use crate::attachment::{
    self as a, ChunkSpec, Editor, Epoch, Notice, Plan, Publication, Publish, Started, UploadUrl,
};
use axum::extract::Path as RoutePath;
use futures_util::{StreamExt, TryStreamExt, stream};

const UPLOAD_TTL: i64 = 24 * 3600;
const MAX_PENDING: i64 = 20;
fn bad() -> Error {
    Error(
        StatusCode::BAD_REQUEST,
        "invalid attachment or membership request",
    )
}
fn missing() -> Error {
    Error(StatusCode::NOT_FOUND, "attachment or epoch not available")
}
fn forbidden() -> Error {
    Error(
        StatusCode::FORBIDDEN,
        "not authorized for this room membership",
    )
}
fn storage() -> Error {
    Error(
        StatusCode::BAD_GATEWAY,
        "object storage check failed or object does not match",
    )
}
fn incomplete() -> Error {
    Error(StatusCode::CONFLICT, "one or more chunks are missing")
}
fn disabled() -> Error {
    Error(
        StatusCode::SERVICE_UNAVAILABLE,
        "object storage not configured",
    )
}
fn changed() -> Error {
    Error(
        StatusCode::CONFLICT,
        "active epoch changed; retry publication",
    )
}
fn now() -> i64 {
    time::OffsetDateTime::now_utc().unix_timestamp()
}
fn json<T: serde::de::DeserializeOwned>(s: String) -> Web<T> {
    serde_json::from_str(&s).map_err(db_err)
}
fn encoded(v: &impl Serialize) -> Web<String> {
    serde_json::to_string(v).map_err(db_err)
}

pub(super) fn migrate(db: &Connection) -> anyhow::Result<()> {
    db.execute_batch(
        "
        CREATE TABLE IF NOT EXISTS room_epochs (
            room TEXT NOT NULL, number INTEGER NOT NULL, data TEXT NOT NULL,
            PRIMARY KEY(room,number)
        );
        CREATE TABLE IF NOT EXISTS attachments (
            id TEXT PRIMARY KEY, room TEXT NOT NULL, sender TEXT NOT NULL,
            plan TEXT NOT NULL, created INTEGER NOT NULL,
            publication TEXT, cursor INTEGER
        );
        CREATE INDEX IF NOT EXISTS pending_attachments ON attachments(room,sender,created);
    ",
    )?;
    Ok(())
}
pub(super) fn routes() -> Router<App> {
    Router::new()
        .route("/v1/epochs/editor", get(editor).post(rotate))
        .route("/v1/epochs/active", get(active_epoch))
        .route("/v1/epochs/{number}", get(historical_epoch))
        .route("/v1/attachments", post(start))
        .route("/v1/attachments/{id}", get(info))
        .route("/v1/attachments/{id}/publish", post(publish))
        .route(
            "/v1/attachments/{id}/chunks/{index}",
            get(download_url).post(upload_url),
        )
}
fn epoch(db: &Connection, room: &str, number: Option<i64>) -> Web<Option<Epoch>> {
    let value: Option<String> = match number {
        Some(n) => db.query_row(
            "SELECT data FROM room_epochs WHERE room=?1 AND number=?2",
            params![room, n],
            |r| r.get(0),
        ),
        None => db.query_row(
            "SELECT data FROM room_epochs WHERE room=?1 ORDER BY number DESC LIMIT 1",
            [room],
            |r| r.get(0),
        ),
    }
    .optional()
    .map_err(db_err)?;
    value.map(json).transpose()
}
pub(super) fn current_epoch_if_allowed(db: &Connection, g: &Grant) -> Web<Option<Epoch>> {
    verify_account_link(db, g)?;
    let e = epoch(db, &g.room, None)?;
    if g.account.is_some() && e.is_none() {
        return Err(forbidden());
    }
    if e.as_ref()
        .is_some_and(|v| !v.envelopes.boxes.contains_key(&g.member))
    {
        return Err(forbidden());
    }
    Ok(e)
}
fn require_active(db: &Connection, g: &Grant) -> Web<Epoch> {
    current_epoch_if_allowed(db, g)?
        .ok_or(Error(StatusCode::CONFLICT, "enable room key epochs first"))
}
pub(super) fn epoch_member(db: &Connection, g: &Grant, number: i64) -> Web<bool> {
    Ok(
        epoch(db, &g.room, Some(number))?
            .is_some_and(|e| e.envelopes.boxes.contains_key(&g.member)),
    )
}
pub(super) fn current_members(db: &Connection, g: &Grant) -> Web<Vec<Member>> {
    let e = current_epoch_if_allowed(db, g)?;
    let members = members(db, &g.room)?;
    Ok(if let Some(e) = e {
        members
            .into_iter()
            .filter(|m| e.envelopes.boxes.contains_key(&m.id))
            .collect()
    } else {
        members
    })
}
pub(super) fn editor_grant(db: &Connection, g: &Grant) -> Web<()> {
    verify_account_link(db, g)?;
    let first: String = db
        .query_row(
            "SELECT id FROM members WHERE room=?1 ORDER BY rowid LIMIT 1",
            [&g.room],
            |r| r.get(0),
        )
        .map_err(db_err)?;
    if first != g.member {
        return Err(forbidden());
    }
    Ok(())
}
async fn editor(State(app): State<App>, head: HeaderMap) -> Web<Json<Editor>> {
    let g = auth(&app, &head)?;
    let db = app.0.db.lock().map_err(db_err)?;
    super::contacts::require_group(&db, &g.room)?;
    editor_grant(&db, &g)?;
    let active = epoch(&db, &g.room, None)?.map_or(0, |e| e.number);
    Ok(Json(Editor {
        active,
        candidates: members(&db, &g.room)?,
        account_user_ids: super::managed::account_user_ids(&db, &g)?,
    }))
}
async fn rotate(State(app): State<App>, head: HeaderMap, Json(e): Json<Epoch>) -> Web<Json<Epoch>> {
    let g = auth(&app, &head)?;
    e.verify(&g.room).map_err(|_| bad())?;
    if e.owner.id != g.member {
        return Err(forbidden());
    }
    {
        let mut db = app.0.db.lock().map_err(db_err)?;
        super::contacts::require_group(&db, &g.room)?;
        let tx = db
            .transaction_with_behavior(rusqlite::TransactionBehavior::Immediate)
            .map_err(db_err)?;
        editor_grant(&tx, &g)?;
        let active = epoch(&tx, &g.room, None)?.map_or(0, |e| e.number);
        if active.checked_add(1) != Some(e.number) {
            return Err(changed());
        }
        let candidates = members(&tx, &g.room)?;
        if e.envelopes
            .boxes
            .keys()
            .any(|id| !candidates.iter().any(|m| &m.id == id))
        {
            return Err(bad());
        }
        tx.execute(
            "INSERT INTO room_epochs (room,number,data) VALUES (?1,?2,?3)",
            params![g.room, e.number, encoded(&e)?],
        )
        .map_err(db_err)?;
        tx.commit().map_err(db_err)?;
    }
    terminal_log::emit(
        app.0.log_stdout,
        format_args!("relay room_epoch_committed epoch={}", e.number),
    );
    let _ = app.0.updates.send(());
    Ok(Json(e))
}
async fn active_epoch(State(app): State<App>, head: HeaderMap) -> Web<Json<Epoch>> {
    let g = auth(&app, &head)?;
    let db = app.0.db.lock().map_err(db_err)?;
    Ok(Json(require_active(&db, &g)?))
}
async fn historical_epoch(
    State(app): State<App>,
    head: HeaderMap,
    RoutePath(number): RoutePath<i64>,
) -> Web<Json<Epoch>> {
    let g = auth(&app, &head)?;
    let db = app.0.db.lock().map_err(db_err)?;
    require_active(&db, &g)?;
    let e = epoch(&db, &g.room, Some(number))?.ok_or_else(missing)?;
    if !e.envelopes.boxes.contains_key(&g.member) {
        return Err(missing());
    }
    Ok(Json(e))
}
struct Record {
    sender: String,
    plan: Plan,
    created: i64,
    publication: Option<Publication>,
    cursor: Option<i64>,
}
fn record(db: &Connection, g: &Grant, id: &str) -> Web<Record> {
    bytes::<32>(id).map_err(|_| bad())?;
    type Row = (String, String, i64, Option<String>, Option<i64>);
    let raw:Row=db.query_row("SELECT sender,plan,created,publication,cursor FROM attachments WHERE room=?1 AND id=?2",params![g.room,id],|r|Ok((r.get(0)?,r.get(1)?,r.get(2)?,r.get(3)?,r.get(4)?))).optional().map_err(db_err)?.ok_or_else(missing)?;
    Ok(Record {
        sender: raw.0,
        plan: json(raw.1)?,
        created: raw.2,
        publication: raw.3.map(json).transpose()?,
        cursor: raw.4,
    })
}
fn uploader(rec: &Record, g: &Grant) -> Web<()> {
    if rec.sender != g.member {
        return Err(missing());
    }
    if rec.cursor.is_none() && rec.created < now() - UPLOAD_TTL {
        return Err(Error(
            StatusCode::GONE,
            "unfinished upload expired; start with a new transfer",
        ));
    }
    Ok(())
}
async fn start(
    State(app): State<App>,
    head: HeaderMap,
    Json(plan): Json<Plan>,
) -> Web<Json<Started>> {
    let g = auth(&app, &head)?;
    plan.validate().map_err(|_| bad())?;
    let mut conn = app.0.db.lock().map_err(db_err)?;
    let db = conn
        .transaction_with_behavior(rusqlite::TransactionBehavior::Immediate)
        .map_err(db_err)?;
    require_active(&db, &g)?;
    app.0.objects.as_ref().ok_or_else(disabled)?;
    if db
        .query_row(
            "SELECT EXISTS(SELECT 1 FROM object_cleanup WHERE id=?1)",
            [&plan.id],
            |r| r.get(0),
        )
        .map_err(db_err)?
    {
        return Err(missing());
    }
    match record(&db, &g, &plan.id) {
        Ok(rec) => {
            uploader(&rec, &g)?;
            if rec.plan != plan {
                return Err(bad());
            }
            return Ok(Json(Started { cursor: rec.cursor }));
        }
        Err(Error(StatusCode::NOT_FOUND, _)) => {}
        Err(e) => return Err(e),
    }
    let pending:i64=db.query_row("SELECT count(*) FROM attachments WHERE room=?1 AND sender=?2 AND cursor IS NULL AND created>=?3",params![g.room,g.member,now()-UPLOAD_TTL],|r|r.get(0)).map_err(db_err)?;
    if pending >= MAX_PENDING {
        return Err(busy());
    }
    let written=db.execute("INSERT INTO attachments (id,room,sender,plan,created) VALUES (?1,?2,?3,?4,?5) ON CONFLICT(id) DO NOTHING",params![plan.id,g.room,g.member,encoded(&plan)?,now()]).map_err(db_err)?;
    if written == 0 {
        return Err(missing());
    }
    db.commit().map_err(db_err)?;
    Ok(Json(Started { cursor: None }))
}
fn downloadable(db: &Connection, g: &Grant, id: &str) -> Web<Publication> {
    require_active(db, g)?;
    let rec = record(db, g, id)?;
    let p = rec.publication.ok_or_else(missing)?;
    if !epoch_member(db, g, p.epoch)? {
        return Err(missing());
    }
    Ok(p)
}
async fn info(
    State(app): State<App>,
    head: HeaderMap,
    RoutePath(id): RoutePath<String>,
) -> Web<Json<Publication>> {
    let g = auth(&app, &head)?;
    let db = app.0.db.lock().map_err(db_err)?;
    Ok(Json(downloadable(&db, &g, &id)?))
}
async fn download_url(
    State(app): State<App>,
    head: HeaderMap,
    RoutePath((id, index)): RoutePath<(String, usize)>,
) -> Web<Json<a::SignedObject>> {
    let g = auth(&app, &head)?;
    let db = app.0.db.lock().map_err(db_err)?;
    let p = downloadable(&db, &g, &id)?;
    Ok(Json(
        app.0
            .objects
            .as_ref()
            .ok_or_else(disabled)?
            .get(&p.plan, index)
            .map_err(|_| bad())?,
    ))
}
async fn upload_url(
    State(app): State<App>,
    head: HeaderMap,
    RoutePath((id, index)): RoutePath<(String, usize)>,
    Json(spec): Json<ChunkSpec>,
) -> Web<Json<UploadUrl>> {
    let g = auth(&app, &head)?;
    spec.validate().map_err(|_| bad())?;
    let plan = {
        let db = app.0.db.lock().map_err(db_err)?;
        require_active(&db, &g)?;
        let rec = record(&db, &g, &id)?;
        uploader(&rec, &g)?;
        if rec.cursor.is_some() {
            return Err(changed());
        }
        rec.plan
    };
    plan.length(index).map_err(|_| bad())?;
    let objects = app.0.objects.as_ref().ok_or_else(disabled)?;
    let exists = objects
        .check(&plan, index, &spec)
        .await
        .map_err(|_| storage())?;
    let put = if exists {
        None
    } else {
        let db = app.0.db.lock().map_err(db_err)?;
        require_active(&db, &g)?;
        let rec = record(&db, &g, &id)?;
        uploader(&rec, &g)?;
        if rec.cursor.is_some() {
            return Err(changed());
        }
        Some(objects.put(&plan, index, &spec).map_err(|_| bad())?)
    };
    Ok(Json(UploadUrl { put }))
}
async fn publish(
    State(app): State<App>,
    head: HeaderMap,
    RoutePath(id): RoutePath<String>,
    Json(req): Json<Publish>,
) -> Web<Json<Posted>> {
    let g = auth(&app, &head)?;
    let p = req.publication;
    p.verify(&g.room).map_err(|_| bad())?;
    if p.plan.id != id || p.sender.id != g.member || p.plan.count != req.chunks.len() {
        return Err(bad());
    }
    for s in &req.chunks {
        s.validate().map_err(|_| bad())?
    }
    if p.stored_digest != a::sha(encoded(&req.chunks)?.as_bytes()) {
        return Err(bad());
    }
    {
        let db = app.0.db.lock().map_err(db_err)?;
        let e = require_active(&db, &g)?;
        let rec = record(&db, &g, &id)?;
        uploader(&rec, &g)?;
        if let Some(c) = rec.cursor {
            return Ok(Json(Posted { cursor: c }));
        }
        if rec.plan != p.plan {
            return Err(bad());
        }
        if e.number != p.epoch {
            return Err(changed());
        }
    }
    let objects = app.0.objects.as_ref().ok_or_else(disabled)?;
    stream::iter(req.chunks.into_iter().enumerate().map(|(i, s)| {
        let plan = &p.plan;
        async move {
            if !objects.check(plan, i, &s).await.map_err(|_| storage())? {
                return Err(incomplete());
            }
            Ok(())
        }
    }))
    .buffer_unordered(4)
    .try_collect::<Vec<_>>()
    .await?;
    let cursor = {
        let mut db = app.0.db.lock().map_err(db_err)?;
        let tx = db
            .transaction_with_behavior(rusqlite::TransactionBehavior::Immediate)
            .map_err(db_err)?;
        let e = require_active(&tx, &g)?;
        let rec = record(&tx, &g, &id)?;
        uploader(&rec, &g)?;
        if let Some(c) = rec.cursor {
            return Ok(Json(Posted { cursor: c }));
        }
        if e.number != p.epoch {
            return Err(changed());
        }
        let notice = Notice {
            cursor: 0,
            attachment: id.clone(),
            epoch: p.epoch,
            sender: g.member.clone(),
        };
        tx.execute(
            "INSERT INTO messages (room,id,entry) VALUES (?1,?2,?3)",
            params![g.room, format!("attachment:{id}"), encoded(&notice)?],
        )
        .map_err(db_err)?;
        let c = tx.last_insert_rowid();
        tx.execute(
            "UPDATE attachments SET publication=?2,cursor=?3 WHERE id=?1",
            params![id, encoded(&p)?, c],
        )
        .map_err(db_err)?;
        tx.commit().map_err(db_err)?;
        c
    };
    let _ = app.0.updates.send(());
    Ok(Json(Posted { cursor }))
}
