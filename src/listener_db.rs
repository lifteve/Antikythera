//! Separate listener modes cannot open one another's marked databases.
use anyhow::{Result, ensure};
use rusqlite::{Connection, OptionalExtension, TransactionBehavior};
use std::{path::Path, time::Duration};

#[derive(Clone, Copy, Eq, PartialEq)]
pub enum ListenerMode {
    LegacyRooms,
    AccountOnly,
    ManagedRooms,
}
impl ListenerMode {
    fn tag(self) -> &'static str {
        match self {
            Self::LegacyRooms => "legacy_rooms",
            Self::AccountOnly => "account_only",
            Self::ManagedRooms => "managed_rooms",
        }
    }
}

pub fn claim(path: &Path, requested: ListenerMode) -> Result<()> {
    let mut db = Connection::open(path)?;
    db.busy_timeout(Duration::from_secs(5))?;
    let tx = db.transaction_with_behavior(TransactionBehavior::Immediate)?;
    tx.execute_batch(
        "CREATE TABLE IF NOT EXISTS listener_database_mode (
            singleton INTEGER PRIMARY KEY CHECK(singleton=1),
            mode TEXT NOT NULL
        );",
    )?;
    let mode: Option<String> = tx
        .query_row(
            "SELECT mode FROM listener_database_mode WHERE singleton=1",
            [],
            |row| row.get(0),
        )
        .optional()?;
    if let Some(mode) = mode {
        ensure!(
            mode == requested.tag(),
            "database belongs to {mode}; use a separate database for {}",
            requested.tag()
        );
    } else {
        // Detect state written by older, unmarked builds. Schema existence is
        // sufficient: an empty old database shouldn't silently change modes.
        let room_tables: bool = tx.query_row(
            "SELECT EXISTS(SELECT 1 FROM sqlite_schema WHERE type='table' AND
              name IN ('members','messages','room_epochs','attachments','contact_requests','contact_cards'))",
            [], |row| row.get(0),
        )?;
        let account_tables: bool = tx.query_row(
            "SELECT EXISTS(SELECT 1 FROM sqlite_schema WHERE type='table' AND name='v2_accounts')",
            [],
            |row| row.get(0),
        )?;
        let compatible = match requested {
            ListenerMode::LegacyRooms => !account_tables,
            ListenerMode::AccountOnly => !room_tables,
            ListenerMode::ManagedRooms => !account_tables && !room_tables,
        };
        ensure!(
            compatible,
            "existing unmarked database has incompatible listener tables; use a separate database"
        );
        tx.execute(
            "INSERT INTO listener_database_mode(singleton,mode) VALUES (1,?1)",
            [requested.tag()],
        )?;
    }
    tx.commit()?;
    Ok(())
}
