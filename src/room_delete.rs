use super::*;
use crate::attachment::Plan;
use crate::room_admin::{DeleteRoom, DeletedRoom};

pub(super) fn migrate(db: &Connection) -> anyhow::Result<()> {
    db.execute_batch(
        "
        CREATE TABLE IF NOT EXISTS deleted_rooms(room TEXT PRIMARY KEY);
        CREATE TABLE IF NOT EXISTS object_cleanup(
            id TEXT PRIMARY KEY, plan TEXT NOT NULL, due INTEGER NOT NULL,
            sweep INTEGER NOT NULL
        );
        CREATE INDEX IF NOT EXISTS cleanup_due ON object_cleanup(due);
    ",
    )?;
    Ok(())
}

pub(super) fn ensure_open(db: &Connection, room: &str) -> Web<()> {
    if db
        .query_row(
            "SELECT EXISTS(SELECT 1 FROM deleted_rooms WHERE room=?1)",
            [room],
            |r| r.get(0),
        )
        .map_err(db_err)?
    {
        return Err(Error(StatusCode::GONE, "room deleted"));
    }
    Ok(())
}

pub(super) async fn delete(
    State(app): State<App>,
    headers: HeaderMap,
    Json(req): Json<DeleteRoom>,
) -> Web<Json<DeletedRoom>> {
    let g = auth(&app, &headers)?;
    if req.room != g.room {
        return Err(unauthorized());
    }
    let queued = {
        let mut db = app.0.db.lock().map_err(db_err)?;
        let tx = db
            .transaction_with_behavior(rusqlite::TransactionBehavior::Immediate)
            .map_err(db_err)?;
        contacts::require_group(&tx, &g.room)?;
        file::editor_grant(&tx, &g)?;
        let owner = members(&tx, &g.room)?
            .into_iter()
            .find(|m| m.id == g.member)
            .ok_or_else(unauthorized)?;
        req.verify(&owner, bearer(&headers)?)
            .map_err(|_| unauthorized())?;
        let active: i64 = tx
            .query_row(
                "SELECT coalesce(max(number),0) FROM room_epochs WHERE room=?1",
                [&g.room],
                |r| r.get(0),
            )
            .map_err(db_err)?;
        if req.epoch != active {
            return Err(Error(
                StatusCode::CONFLICT,
                "room changed; review membership before deletion",
            ));
        }
        tx.execute("INSERT INTO deleted_rooms VALUES (?1)", [&g.room])
            .map_err(db_err)?;
        // Queue even unfinished transfers. A second sweep covers outstanding PUT leases.
        let queued = tx
            .execute(
                "INSERT INTO object_cleanup(id,plan,due,sweep)
            SELECT id,plan,0,unixepoch()+?2 FROM attachments WHERE room=?1",
                params![g.room, crate::objects::LEASE_SECONDS + 60],
            )
            .map_err(db_err)?;
        if app.0.managed {
            tx.execute("DELETE FROM managed_room_accounts WHERE room=?1", [&g.room])
                .map_err(db_err)?;
        }
        for table in ["attachments", "messages", "room_epochs", "members"] {
            tx.execute(&format!("DELETE FROM {table} WHERE room=?1"), [&g.room])
                .map_err(db_err)?;
        }
        tx.commit().map_err(db_err)?;
        queued
    };
    // register takes the auth lock before the DB lock. Never hold both here.
    app.0
        .auth
        .lock()
        .map_err(db_err)?
        .sessions
        .retain(|_, grant| grant.room != g.room);
    let _ = app.0.updates.send(());
    Ok(Json(DeletedRoom {
        room: g.room,
        deleted: true,
        attachments_queued: queued,
    }))
}

fn pending(app: &Store) -> Web<Option<(Plan, i64)>> {
    let db = app.db.lock().map_err(db_err)?;
    let row: Option<(String, String, i64)> = db
        .query_row(
            "SELECT id,plan,sweep FROM object_cleanup WHERE due<=unixepoch() ORDER BY due LIMIT 1",
            [],
            |r| Ok((r.get(0)?, r.get(1)?, r.get(2)?)),
        )
        .optional()
        .map_err(db_err)?;
    let Some((id, raw, sweep)) = row else {
        return Ok(None);
    };
    let plan: Plan = serde_json::from_str(&raw).map_err(db_err)?;
    plan.validate().map_err(db_err)?;
    if plan.id != id {
        return Err(db_err("cleanup ID mismatch"));
    }
    Ok(Some((plan, sweep)))
}

async fn cleanup_one(app: &Store, objects: &crate::objects::Store) -> Web<bool> {
    let Some((plan, sweep)) = pending(app)? else {
        return Ok(false);
    };
    let mut failed = false;
    for i in 0..plan.count {
        if objects.delete(&plan, i).await.is_err() {
            failed = true;
            break;
        }
    }
    let db = app.db.lock().map_err(db_err)?;
    if failed {
        eprintln!("attachment cleanup failed; retrying in 60 seconds");
        db.execute(
            "UPDATE object_cleanup SET due=unixepoch()+60 WHERE id=?1",
            [plan.id],
        )
        .map_err(db_err)?;
    } else if sweep != 0 {
        db.execute(
            "UPDATE object_cleanup SET due=sweep,sweep=0 WHERE id=?1",
            [plan.id],
        )
        .map_err(db_err)?;
    } else {
        db.execute("DELETE FROM object_cleanup WHERE id=?1", [plan.id])
            .map_err(db_err)?;
    }
    Ok(true)
}

pub(super) fn start_cleanup(app: &App) {
    if app.0.objects.is_none() {
        return;
    }
    let weak = Arc::downgrade(&app.0);
    tokio::spawn(async move {
        loop {
            let Some(store) = weak.upgrade() else { break };
            let Some(objects) = store.objects.as_ref() else {
                break;
            };
            let more = cleanup_one(&store, objects).await.unwrap_or(false);
            drop(store);
            if !more {
                tokio::time::sleep(Duration::from_secs(2)).await;
            }
        }
    });
}
