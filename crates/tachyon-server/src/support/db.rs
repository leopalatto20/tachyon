//! Audited database transaction primitives.
//!
//! `laravel-rust 0.3.0` opens SQLite transactions with a deferred `BEGIN` rather than
//! `BEGIN IMMEDIATE`. In SQLite WAL mode, two concurrent deferred transactions that read
//! before writing cannot both upgrade to a write lock, causing an immediate `SQLITE_BUSY`
//! error that bypasses `busy_timeout`.
//!
//! Feature modules must never inline no-op `UPDATE` statements to work around this; use
//! [`write_transaction`], [`write_transaction_with_attempts`], or [`lock_repository_row`]
//! from this module instead.

use std::future::Future;

use laravel::db;

/// Run `callback` inside a write transaction that acquires SQLite's write lock up front
/// (equivalent to `BEGIN IMMEDIATE`) so concurrent writers serialize under `busy_timeout`.
pub fn write_transaction<T, F>(callback: F) -> impl Future<Output = laravel::Result<T>>
where
    F: AsyncFnOnce(&mut db::Transaction<'_>) -> laravel::Result<T>,
{
    db::transaction(async move |tx| {
        acquire_sqlite_write_lock().await?;
        callback(tx).await
    })
}

/// Run `callback` inside a write transaction with up to `attempts` retries on transient
/// transaction failures, acquiring SQLite's write lock up front on each attempt.
pub fn write_transaction_with_attempts<T, F>(attempts: u32, callback: F) -> impl Future<Output = laravel::Result<T>>
where
    F: AsyncFnOnce(&mut db::Transaction<'_>) -> laravel::Result<T> + Clone,
{
    db::transaction_with_attempts(attempts, async move |tx| {
        acquire_sqlite_write_lock().await?;
        callback(tx).await
    })
}

/// Acquire an exclusive write lock on a single `repositories` row inside an active transaction.
///
/// On SQLite this upgrades the transaction to a write lock (if not already held); on PostgreSQL
/// it takes a row-level exclusive lock that serializes concurrent webhook admission against
/// repository removal.
pub async fn lock_repository_row(repository_id: i64) -> laravel::Result<()> {
    db::query!("UPDATE repositories SET updated_at = updated_at WHERE id = {repository_id}")
        .update()
        .await?;
    Ok(())
}

/// Issue a zero-row DML statement so SQLite's VM starts a write transaction (`RESERVED` lock)
/// before any subsequent `SELECT` runs. On PostgreSQL this is a no-op.
async fn acquire_sqlite_write_lock() -> laravel::Result<()> {
    if db::default_connection()?.driver() == db::Driver::Sqlite {
        db::query!("UPDATE repositories SET updated_at = updated_at WHERE 1 = 0")
            .update()
            .await?;
    }
    Ok(())
}
