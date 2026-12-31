use super::*;
use crate::contact::{Accepted, Call, Card, ContactRequest, Operation, Status};

const MAX_INBOX: i64 = 32;
const MAX_REQUESTS: i64 = 4096;

pub(super) fn migrate(db: &Connection) -> anyhow::Result<()> {
    db.execute_batch(
        "CREATE TABLE IF NOT EXISTS contact_cards (
            account TEXT PRIMARY KEY, card TEXT NOT NULL
         );
         CREATE TABLE IF NOT EXISTS contact_requests (
            id TEXT PRIMARY KEY, room TEXT UNIQUE NOT NULL,
            sender TEXT NOT NULL, recipient TEXT NOT NULL,
            request TEXT NOT NULL, acceptance TEXT
         );
         CREATE INDEX IF NOT EXISTS contact_inbox ON contact_requests(recipient, id);
         CREATE INDEX IF NOT EXISTS contact_outbox ON contact_requests(sender, id);",
    )?;
    Ok(())
}

pub(super) fn routes() -> Router<App> {
    Router::new().route("/v1/contacts", post(call))
}

fn missing() -> Error {
    Error(StatusCode::NOT_FOUND, "contact or request not available")
}
fn forbidden() -> Error {
    Error(StatusCode::FORBIDDEN, "contact operation not permitted")
}
fn invalid() -> Error {
    Error(StatusCode::BAD_REQUEST, "invalid signed contact request")
}
fn room_conflict() -> Error {
    Error(
        StatusCode::CONFLICT,
        "request or room conflicts with an existing record",
    )
}

pub(super) fn require_room_join(db: &Connection, room: &str, member: &str) -> Web<()> {
    let row: Option<(String, String, bool)> = db
        .query_row(
            "SELECT sender,recipient,acceptance IS NOT NULL FROM contact_requests WHERE room=?1",
            [room],
            |r| Ok((r.get(0)?, r.get(1)?, r.get(2)?)),
        )
        .optional()
        .map_err(db_err)?;
    if let Some((sender, recipient, accepted)) = row
        && (!accepted || (member != sender && member != recipient))
    {
        return Err(forbidden());
    }
    Ok(())
}

pub(super) fn is_direct(db: &Connection, room: &str) -> Web<bool> {
    db.query_row(
        "SELECT EXISTS (SELECT 1 FROM contact_requests WHERE room=?1)",
        [room],
        |r| r.get(0),
    )
    .map_err(db_err)
}

pub(super) fn require_group(db: &Connection, room: &str) -> Web<()> {
    let exists = is_direct(db, room)?;
    if exists {
        return Err(Error(
            StatusCode::FORBIDDEN,
            "direct rooms cannot activate group epochs",
        ));
    }
    Ok(())
}

fn status(row: &rusqlite::Row<'_>) -> rusqlite::Result<(String, Option<String>)> {
    Ok((row.get(0)?, row.get(1)?))
}
fn parse_status((request, acceptance): (String, Option<String>)) -> Web<Status> {
    Ok(Status {
        request: serde_json::from_str(&request).map_err(db_err)?,
        acceptance: acceptance
            .map(|data| serde_json::from_str(&data))
            .transpose()
            .map_err(db_err)?,
    })
}
fn read(db: &Connection, who: &str, id: &str) -> Web<Status> {
    bytes::<32>(id).map_err(|_| invalid())?;
    db.query_row(
        "SELECT request,acceptance FROM contact_requests
         WHERE id=?1 AND (sender=?2 OR recipient=?2)",
        params![id, who],
        status,
    )
    .optional()
    .map_err(db_err)?
    .map(parse_status)
    .transpose()?
    .ok_or_else(missing)
}

fn offer(db: &Connection, who: &str, card: Card) -> Web<serde_json::Value> {
    card.verify().map_err(|_| invalid())?;
    if card.account.id != who {
        return Err(forbidden());
    }
    db.execute(
        "INSERT INTO contact_cards(account,card) VALUES (?1,?2)
         ON CONFLICT(account) DO UPDATE SET card=excluded.card",
        params![who, serde_json::to_string(&card).map_err(db_err)?],
    )
    .map_err(db_err)?;
    Ok(serde_json::json!({"id":who}))
}
fn request(db: &Connection, who: &str, request: ContactRequest) -> Web<serde_json::Value> {
    request.verify().map_err(|_| invalid())?;
    if request.from.id != who {
        return Err(forbidden());
    }
    if let Some(existing) = db
        .query_row(
            "SELECT request,acceptance FROM contact_requests WHERE id=?1",
            [&request.id],
            status,
        )
        .optional()
        .map_err(db_err)?
    {
        let existing = parse_status(existing)?;
        if existing.request.sig != request.sig {
            return Err(room_conflict());
        }
        return serde_json::to_value(existing).map_err(db_err);
    }
    let offered: String = db
        .query_row(
            "SELECT card FROM contact_cards WHERE account=?1",
            [&request.card.account.id],
            |r| r.get(0),
        )
        .optional()
        .map_err(db_err)?
        .ok_or_else(missing)?;
    let offered: Card = serde_json::from_str(&offered).map_err(db_err)?;
    if offered != request.card {
        return Err(missing());
    }
    let occupied: bool = db
        .query_row(
            "SELECT EXISTS(SELECT 1 FROM members WHERE room=?1)
          OR EXISTS(SELECT 1 FROM deleted_rooms WHERE room=?1)
          OR EXISTS(SELECT 1 FROM contact_requests WHERE room=?1)",
            [&request.room],
            |r| r.get(0),
        )
        .map_err(db_err)?;
    if occupied {
        return Err(room_conflict());
    }
    let pending: i64 = db
        .query_row(
            "SELECT count(*) FROM contact_requests WHERE recipient=?1 AND acceptance IS NULL",
            [&request.card.account.id],
            |r| r.get(0),
        )
        .map_err(db_err)?;
    let all: i64 = db
        .query_row("SELECT count(*) FROM contact_requests", [], |r| r.get(0))
        .map_err(db_err)?;
    if pending >= MAX_INBOX || all >= MAX_REQUESTS {
        return Err(busy());
    }
    db.execute(
        "INSERT INTO contact_requests(id,room,sender,recipient,request) VALUES (?1,?2,?3,?4,?5)",
        params![
            request.id,
            request.room,
            who,
            request.card.account.id,
            serde_json::to_string(&request).map_err(db_err)?
        ],
    )
    .map_err(db_err)?;
    serde_json::to_value(Status {
        request,
        acceptance: None,
    })
    .map_err(db_err)
}
fn accept(db: &Connection, who: &str, acceptance: Accepted) -> Web<serde_json::Value> {
    let mut result = read(db, who, &acceptance.id)?;
    if result.request.card.account.id != who {
        return Err(forbidden());
    }
    acceptance.verify(&result.request).map_err(|_| invalid())?;
    if let Some(existing) = &result.acceptance {
        // Ed25519 signatures are deterministic for this exact approval.
        if existing.sig != acceptance.sig {
            return Err(room_conflict());
        }
        return serde_json::to_value(result).map_err(db_err);
    }
    db.execute(
        "UPDATE contact_requests SET acceptance=?2 WHERE id=?1 AND acceptance IS NULL",
        params![
            acceptance.id,
            serde_json::to_string(&acceptance).map_err(db_err)?
        ],
    )
    .map_err(db_err)?;
    result.acceptance = Some(acceptance);
    serde_json::to_value(result).map_err(db_err)
}

async fn call(State(app): State<App>, Json(command): Json<Call>) -> Web<Json<serde_json::Value>> {
    consume_nonce(&app, &command.nonce)?;
    command.verify().map_err(|_| unauthorized())?;
    let who = command.who.id;
    let db = app.0.db.lock().map_err(db_err)?;
    // The shared connection mutex serializes room reservation checks with room
    // registration and activation. Creating a pending reservation is one write.
    let result = match command.operation {
        Operation::Offer { card } => offer(&db, &who, card)?,
        Operation::Request { request: req } => request(&db, &who, *req)?,
        Operation::List => {
            let mut stmt = db
                .prepare(
                    "SELECT request,acceptance FROM contact_requests
                 WHERE sender=?1 OR recipient=?1 ORDER BY rowid DESC",
                )
                .map_err(db_err)?;
            let rows = stmt.query_map([&who], status).map_err(db_err)?;
            let results: Web<Vec<_>> = rows.map(|row| parse_status(row.map_err(db_err)?)).collect();
            serde_json::to_value(results?).map_err(db_err)?
        }
        Operation::Read { id } => serde_json::to_value(read(&db, &who, &id)?).map_err(db_err)?,
        Operation::Accept { acceptance } => accept(&db, &who, acceptance)?,
    };
    Ok(Json(result))
}
