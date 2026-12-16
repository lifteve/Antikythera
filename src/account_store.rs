//! SQLite persistence for the account preview. It is separate from legacy room state.
use crate::account_protocol::{Account, Approval, Registration, RegistrationStatus, Session};
use anyhow::{Context, Result, ensure};
use rand::{RngCore, rngs::OsRng};
use rusqlite::{Connection, OpenFlags, OptionalExtension, TransactionBehavior, params};
use sha2::{Digest, Sha256};
use std::{path::Path, sync::Mutex, time::Duration};

const SESSION_TTL: i64 = 24 * 60 * 60;
const MAX_PENDING: i64 = 4096;
const MAX_SESSIONS: i64 = 64;

pub(crate) struct AccountStore(Mutex<Connection>);

pub(crate) enum StoreError {
    Authentication,
    Pending,
    NotFound,
    KeyUnavailable,
    Capacity,
    Persistence,
}
type StoreResult<T> = std::result::Result<T, StoreError>;

fn db_error(_: impl std::fmt::Display) -> StoreError {
    // SQLite errors may include SQL values or paths. Do not log request data.
    StoreError::Persistence
}

pub(crate) fn random_hex() -> String {
    let mut bytes = [0; 32];
    OsRng.fill_bytes(&mut bytes);
    hex::encode(bytes)
}
pub(crate) fn canonical<const N: usize>(s: &str) -> Option<[u8; N]> {
    if s.len() != N * 2
        || !s
            .bytes()
            .all(|c| c.is_ascii_digit() || (b'a'..=b'f').contains(&c))
    {
        return None;
    }
    let mut bytes = [0; N];
    hex::decode_to_slice(s, &mut bytes).ok()?;
    Some(bytes)
}
fn now() -> i64 {
    time::OffsetDateTime::now_utc().unix_timestamp()
}
pub(crate) fn token_hash(token: &str) -> StoreResult<[u8; 32]> {
    Ok(Sha256::digest(canonical::<32>(token).ok_or(StoreError::Authentication)?).into())
}

fn open(path: &Path, create: bool) -> Result<Connection> {
    let flags = if create {
        OpenFlags::SQLITE_OPEN_READ_WRITE | OpenFlags::SQLITE_OPEN_CREATE
    } else {
        OpenFlags::SQLITE_OPEN_READ_WRITE
    };
    let db = Connection::open_with_flags(path, flags)?;
    db.busy_timeout(Duration::from_secs(5))?;
    db.execute_batch("PRAGMA foreign_keys=ON;")?;
    Ok(db)
}

impl AccountStore {
    pub(crate) fn open(path: &Path) -> Result<Self> {
        let db = open(path, true)?;
        db.execute_batch(
            "PRAGMA journal_mode=WAL;
             CREATE TABLE IF NOT EXISTS v2_accounts (
                id TEXT PRIMARY KEY NOT NULL,
                registration_id TEXT NOT NULL UNIQUE,
                approved INTEGER NOT NULL DEFAULT 0 CHECK(approved IN (0, 1))
             );
             CREATE TABLE IF NOT EXISTS v2_account_keys (
                signing_key TEXT PRIMARY KEY NOT NULL,
                user_id TEXT NOT NULL REFERENCES v2_accounts(id),
                active INTEGER NOT NULL CHECK(active IN (0, 1))
             );
             CREATE UNIQUE INDEX IF NOT EXISTS v2_one_active_key
                ON v2_account_keys(user_id) WHERE active=1;
             CREATE TABLE IF NOT EXISTS v2_sessions (
                token_hash BLOB PRIMARY KEY NOT NULL,
                signing_key TEXT NOT NULL REFERENCES v2_account_keys(signing_key),
                user_id TEXT NOT NULL REFERENCES v2_accounts(id),
                expires INTEGER NOT NULL
             );
             CREATE INDEX IF NOT EXISTS v2_sessions_by_user ON v2_sessions(user_id);",
        )?;
        Ok(Self(Mutex::new(db)))
    }

    pub(crate) fn register(&self, signing_key: &str) -> StoreResult<Registration> {
        let mut db = self.0.lock().map_err(db_error)?;
        let tx = db
            .transaction_with_behavior(TransactionBehavior::Immediate)
            .map_err(db_error)?;
        if let Some(record) = lookup(&tx, signing_key)? {
            if !record.active {
                return Err(StoreError::KeyUnavailable);
            }
            return Ok(record.registration());
        }
        let pending_count: i64 = tx
            .query_row(
                "SELECT count(*) FROM v2_accounts WHERE approved=0",
                [],
                |r| r.get(0),
            )
            .map_err(db_error)?;
        if pending_count >= MAX_PENDING {
            return Err(StoreError::Capacity);
        }
        let user_id = random_hex();
        let registration_id = random_hex();
        tx.execute(
            "INSERT INTO v2_accounts(id,registration_id) VALUES (?1,?2)",
            params![user_id, registration_id],
        )
        .map_err(db_error)?;
        tx.execute(
            "INSERT INTO v2_account_keys(signing_key,user_id,active) VALUES (?1,?2,1)",
            params![signing_key, user_id],
        )
        .map_err(db_error)?;
        tx.commit().map_err(db_error)?;
        Ok(Registration {
            registration_id,
            status: RegistrationStatus::Pending,
        })
    }

    pub(crate) fn status(&self, signing_key: &str) -> StoreResult<Registration> {
        let db = self.0.lock().map_err(db_error)?;
        let record = lookup(&db, signing_key)?
            .filter(|r| r.active)
            .ok_or(StoreError::NotFound)?;
        Ok(record.registration())
    }

    pub(crate) fn login(&self, signing_key: &str) -> StoreResult<Session> {
        let mut db = self.0.lock().map_err(db_error)?;
        let tx = db
            .transaction_with_behavior(TransactionBehavior::Immediate)
            .map_err(db_error)?;
        let record = lookup(&tx, signing_key)?
            .filter(|r| r.active)
            .ok_or(StoreError::Authentication)?;
        if !record.approved {
            return Err(StoreError::Pending);
        }
        let issued = now();
        tx.execute("DELETE FROM v2_sessions WHERE expires<=?1", [issued])
            .map_err(db_error)?;
        let count: i64 = tx
            .query_row(
                "SELECT count(*) FROM v2_sessions WHERE user_id=?1",
                [&record.user_id],
                |r| r.get(0),
            )
            .map_err(db_error)?;
        if count >= MAX_SESSIONS {
            return Err(StoreError::Capacity);
        }
        let token = random_hex();
        let hash = token_hash(&token)?;
        tx.execute(
            "INSERT INTO v2_sessions(token_hash,signing_key,user_id,expires) VALUES (?1,?2,?3,?4)",
            params![&hash[..], signing_key, record.user_id, issued + SESSION_TTL],
        )
        .map_err(db_error)?;
        tx.commit().map_err(db_error)?;
        Ok(Session {
            token,
            user_id: record.user_id,
        })
    }

    pub(crate) fn account(&self, token: &str) -> StoreResult<Account> {
        let db = self.0.lock().map_err(db_error)?;
        account_by_token(&db, token)
    }

    pub(crate) fn rotate(
        &self,
        token: &str,
        signing_key: &str,
        new_signing_key: &str,
    ) -> StoreResult<Account> {
        let mut db = self.0.lock().map_err(db_error)?;
        let tx = db
            .transaction_with_behavior(TransactionBehavior::Immediate)
            .map_err(db_error)?;
        // The bearer and active key are rechecked under the same transaction that
        // swaps keys. Two parallel rotations cannot both succeed.
        let prior = account_by_token(&tx, token)?;
        if prior.signing_key != signing_key {
            return Err(StoreError::Authentication);
        }
        if lookup(&tx, new_signing_key)?.is_some() {
            return Err(StoreError::KeyUnavailable);
        }
        tx.execute(
            "UPDATE v2_account_keys SET active=0 WHERE signing_key=?1",
            [&prior.signing_key],
        )
        .map_err(db_error)?;
        tx.execute(
            "INSERT INTO v2_account_keys(signing_key,user_id,active) VALUES (?1,?2,1)",
            params![new_signing_key, prior.user_id],
        )
        .map_err(db_error)?;
        tx.execute("DELETE FROM v2_sessions WHERE user_id=?1", [&prior.user_id])
            .map_err(db_error)?;
        tx.commit().map_err(db_error)?;
        Ok(Account {
            user_id: prior.user_id,
            signing_key: new_signing_key.to_owned(),
        })
    }
}

/// Local operator action. Opening a missing path must not create a database.
pub(crate) fn approve(path: &Path, registration_id: &str) -> Result<Approval> {
    ensure!(
        canonical::<32>(registration_id).is_some(),
        "invalid registration ID"
    );
    let mut db = open(path, false)?;
    let tx = db.transaction_with_behavior(TransactionBehavior::Immediate)?;
    let user_id: String = tx
        .query_row(
            "SELECT id FROM v2_accounts WHERE registration_id=?1",
            [registration_id],
            |r| r.get(0),
        )
        .optional()?
        .context("registration not found")?;
    tx.execute("UPDATE v2_accounts SET approved=1 WHERE id=?1", [&user_id])?;
    tx.commit()?;
    Ok(Approval {
        registration_id: registration_id.to_owned(),
        user_id,
        status: RegistrationStatus::Approved,
    })
}

struct AccountRecord {
    user_id: String,
    registration_id: String,
    approved: bool,
    active: bool,
}
impl AccountRecord {
    fn registration(self) -> Registration {
        Registration {
            registration_id: self.registration_id,
            status: if self.approved {
                RegistrationStatus::Approved
            } else {
                RegistrationStatus::Pending
            },
        }
    }
}
fn lookup(db: &Connection, signing_key: &str) -> StoreResult<Option<AccountRecord>> {
    db.query_row(
        "SELECT a.id,a.registration_id,a.approved,k.active FROM v2_accounts a
         JOIN v2_account_keys k ON a.id=k.user_id WHERE k.signing_key=?1",
        [signing_key],
        |r| {
            Ok(AccountRecord {
                user_id: r.get(0)?,
                registration_id: r.get(1)?,
                approved: r.get(2)?,
                active: r.get(3)?,
            })
        },
    )
    .optional()
    .map_err(db_error)
}
fn account_by_token(db: &Connection, token: &str) -> StoreResult<Account> {
    let hash = token_hash(token)?;
    account_by_session_hash(db, &hash)
}

fn account_by_session_hash(db: &Connection, hash: &[u8; 32]) -> StoreResult<Account> {
    exchange_record(db, hash).map(|r| r.0)
}

pub(crate) fn exchange_record(db: &Connection, hash: &[u8; 32]) -> StoreResult<(Account, i64)> {
    db.query_row(
        "SELECT s.user_id,s.signing_key,s.expires FROM v2_sessions s
         JOIN v2_account_keys k ON s.signing_key=k.signing_key AND s.user_id=k.user_id
         JOIN v2_accounts a ON a.id=s.user_id
         WHERE s.token_hash=?1 AND s.expires>?2 AND k.active=1 AND a.approved=1",
        params![&hash[..], now()],
        |r| {
            Ok((
                Account {
                    user_id: r.get(0)?,
                    signing_key: r.get(1)?,
                },
                r.get(2)?,
            ))
        },
    )
    .optional()
    .map_err(db_error)?
    .ok_or(StoreError::Authentication)
}

pub(crate) fn consume_exchange(db: &Connection, hash: &[u8; 32]) -> StoreResult<()> {
    let rows = db
        .execute("DELETE FROM v2_sessions WHERE token_hash=?1", [&hash[..]])
        .map_err(db_error)?;
    if rows != 1 {
        return Err(StoreError::Authentication);
    }
    Ok(())
}

pub(crate) fn active_room_key(
    db: &Connection,
    user_id: &str,
    signing_key: &str,
    expires: i64,
) -> StoreResult<bool> {
    if expires <= now() {
        return Ok(false);
    }
    db.query_row(
        "SELECT EXISTS(SELECT 1 FROM v2_accounts a JOIN v2_account_keys k ON a.id=k.user_id
         WHERE a.id=?1 AND k.signing_key=?2 AND k.active=1 AND a.approved=1)",
        params![user_id, signing_key],
        |r| r.get(0),
    )
    .map_err(db_error)
}
