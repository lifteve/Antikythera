//! Account-to-room bindings. Changes to the account signing key do not change
//! the stable account ID or the independent room-member fingerprint.
use super::*;
use std::collections::BTreeMap;

pub(super) fn migrate(db: &Connection) -> anyhow::Result<()> {
    db.execute_batch(
        "CREATE TABLE IF NOT EXISTS managed_room_accounts (
            room TEXT NOT NULL,
            user_id TEXT NOT NULL REFERENCES v2_accounts(id),
            member TEXT NOT NULL,
            PRIMARY KEY(room,user_id),
            UNIQUE(room,member),
            FOREIGN KEY(room,member) REFERENCES members(room,id) DEFERRABLE INITIALLY DEFERRED
        );",
    )?;
    Ok(())
}

pub(super) fn bind(db: &Connection, room: &str, user_id: &str, member: &str) -> Web<()> {
    db.execute(
        "INSERT INTO managed_room_accounts(room,user_id,member) VALUES (?1,?2,?3)
         ON CONFLICT DO NOTHING",
        params![room, user_id, member],
    )
    .map_err(db_err)?;
    let matches: bool = db.query_row(
        "SELECT EXISTS(SELECT 1 FROM managed_room_accounts WHERE room=?1 AND user_id=?2 AND member=?3)",
        params![room,user_id,member], |r|r.get(0),
    ).map_err(db_err)?;
    if !matches {
        return Err(Error(
            StatusCode::FORBIDDEN,
            "room identity is bound to a different account or profile",
        ));
    }
    Ok(())
}

pub(super) fn account_user_ids(db: &Connection, g: &Grant) -> Web<BTreeMap<String, String>> {
    if g.account.is_none() {
        return Ok(BTreeMap::new());
    }
    let mut stmt = db
        .prepare("SELECT member,user_id FROM managed_room_accounts WHERE room=?1")
        .map_err(db_err)?;
    let rows = stmt
        .query_map([&g.room], |r| Ok((r.get(0)?, r.get(1)?)))
        .map_err(db_err)?;
    rows.map(|r| r.map_err(db_err)).collect()
}
