//! Anchoring: proving later that an organisation's books weren't changed.
//!
//! Every hour a background task does two things:
//! 1. **Seal** ([`seal_finished_months`]): for each month that's over, hash every
//!    transaction approved in it, with a random salt, and combine the hashes into one
//!    fingerprint (a Merkle root).
//! 2. **Publish** ([`publish_sealed_months`]): send each new fingerprint to the
//!    `CharityRegistry` contract. Skipped if no blockchain is configured.
//!
//! [`proof_for`] then gives what someone needs to check one transaction themselves.
//!
//! Only the fingerprint goes on the blockchain: no amounts, names or counts.

pub mod merkle;
pub mod record;
pub mod registry;

use std::time::Duration;

use alloy::primitives::B256;
use chrono::{DateTime, TimeDelta, Utc};
use sqlx::{PgConnection, PgPool};
use uuid::Uuid;

use record::Record;
use registry::{ChainConfig, Registry, RegistryError};

/// Months end at midnight in Nairobi.
const TIME_ZONE: &str = "Africa/Nairobi";

/// Wait this long after a month ends before sealing it, so that an approval which
/// started just before midnight has certainly been saved.
const GRACE: TimeDelta = TimeDelta::hours(1);

/// Advisory lock keys: only one server at a time seals, and one publishes.
const SEAL_LOCK: i64 = 0x616e_6368_0001;
const PUBLISH_LOCK: i64 = 0x616e_6368_0002;

#[derive(Debug, thiserror::Error)]
pub enum AnchorError {
    #[error("database error: {0}")]
    Database(#[from] sqlx::Error),
    #[error("could not encode a record: {0}")]
    Encode(#[from] serde_json::Error),
    #[error(transparent)]
    Registry(#[from] RegistryError),
    #[error("stored hash has the wrong length")]
    BadHash,
}

fn to_hash(bytes: &[u8]) -> Result<B256, AnchorError> {
    B256::try_from(bytes).map_err(|_| AnchorError::BadHash)
}

/// The moment a transaction was approved: when it was reviewed, or when it was
/// recorded if it didn't need approval.
macro_rules! approved_at {
    () => {
        "CASE WHEN t.needs_approval THEN t.reviewed_at ELSE t.created_at END"
    };
}

/// A `SELECT` of [`Record`] columns from `transactions t`.
macro_rules! select_records {
    () => {
        concat!(
            "SELECT t.tenant_id AS organisation_id, t.id AS transaction_id,
                    t.direction::text AS direction, t.amount, t.currency::text AS currency,
                    t.occurred_on, t.funder_id, t.payee, t.method::text AS method, t.reference,
                    t.description, t.original_amount::text AS original_amount,
                    t.original_currency, t.fx_rate::text AS fx_rate, t.reverses_id,
                    t.created_at AS recorded_at, ",
            approved_at!(),
            " AS approved_at FROM transactions t "
        )
    };
}

/// Seals every finished month, as of `now`, that has approved transactions and isn't
/// sealed yet. Returns how many were sealed.
pub async fn seal_finished_months(db: &PgPool, now: DateTime<Utc>) -> Result<usize, AnchorError> {
    let months: Vec<(Uuid, i32)> = sqlx::query_as(concat!(
        "SELECT m.tenant_id, m.period
         FROM (SELECT DISTINCT t.tenant_id, to_char((",
        approved_at!(),
        ") AT TIME ZONE $1, 'YYYYMM')::int AS period
               FROM transactions t WHERE t.status = 'approved') m
         WHERE m.period < to_char($2::timestamptz AT TIME ZONE $1, 'YYYYMM')::int
           AND NOT EXISTS (SELECT 1 FROM anchors a
                           WHERE a.tenant_id = m.tenant_id AND a.period = m.period)
         ORDER BY m.period, m.tenant_id"
    ))
    .bind(TIME_ZONE)
    .bind(now - GRACE)
    .fetch_all(db)
    .await?;

    let mut sealed = 0;
    for (tenant_id, period) in months {
        if seal_month(db, tenant_id, period).await? {
            sealed += 1;
        }
    }
    Ok(sealed)
}

/// Seals one month in one database transaction: all of it is saved, or none.
async fn seal_month(db: &PgPool, tenant_id: Uuid, period: i32) -> Result<bool, AnchorError> {
    let mut tx = db.begin().await?;
    sqlx::query("SELECT pg_advisory_xact_lock($1)")
        .bind(SEAL_LOCK)
        .execute(&mut *tx)
        .await?;
    let done: bool = sqlx::query_scalar(
        "SELECT EXISTS (SELECT 1 FROM anchors WHERE tenant_id = $1 AND period = $2)",
    )
    .bind(tenant_id)
    .bind(period)
    .fetch_one(&mut *tx)
    .await?;
    if done {
        return Ok(false); // another server got here first
    }

    let records: Vec<Record> = sqlx::query_as(concat!(
        select_records!(),
        "WHERE t.tenant_id = $1 AND t.status = 'approved'
           AND to_char((",
        approved_at!(),
        ") AT TIME ZONE $3, 'YYYYMM')::int = $2"
    ))
    .bind(tenant_id)
    .bind(period)
    .bind(TIME_ZONE)
    .fetch_all(&mut *tx)
    .await?;

    let mut ids = Vec::with_capacity(records.len());
    let mut salts = Vec::with_capacity(records.len());
    let mut hashes = Vec::with_capacity(records.len());
    for record in &records {
        let mut salt = [0u8; 32];
        getrandom::fill(&mut salt).expect("operating system random number generator");
        hashes.push(record::hash(&salt, &record.to_text()?));
        salts.push(salt.to_vec());
        ids.push(record.transaction_id);
    }
    let Some(root) = merkle::root(&leaves(hashes.clone())) else {
        return Ok(false);
    };

    sqlx::query("INSERT INTO anchors (tenant_id, period, root, records) VALUES ($1, $2, $3, $4)")
        .bind(tenant_id)
        .bind(period)
        .bind(root.as_slice())
        .bind(i32::try_from(records.len()).unwrap_or(i32::MAX))
        .execute(&mut *tx)
        .await?;
    // One INSERT for all rows: `unnest` turns the arrays back into rows.
    sqlx::query(
        "INSERT INTO anchor_records (tenant_id, period, transaction_id, salt, record_hash)
         SELECT $1, $2, * FROM unnest($3::uuid[], $4::bytea[], $5::bytea[])",
    )
    .bind(tenant_id)
    .bind(period)
    .bind(&ids)
    .bind(&salts)
    .bind(hashes.iter().map(|h| h.to_vec()).collect::<Vec<_>>())
    .execute(&mut *tx)
    .await?;
    tx.commit().await?;
    tracing::info!(%tenant_id, period, records = records.len(), %root, "month sealed");
    Ok(true)
}

/// The tree's leaves, in order of record hash, so the order needn't be stored.
fn leaves(mut hashes: Vec<B256>) -> Vec<B256> {
    hashes.sort_unstable();
    hashes.into_iter().map(merkle::leaf).collect()
}

/// Publishes every sealed month that isn't on `registry` yet. One month failing
/// doesn't stop the others; it's tried again next hour. Returns how many were saved.
pub async fn publish_sealed_months(db: &PgPool, registry: &Registry) -> Result<usize, AnchorError> {
    // Held until `lock` is dropped. If another server is publishing, leave it to it.
    let mut lock = db.begin().await?;
    let free: bool = sqlx::query_scalar("SELECT pg_try_advisory_xact_lock($1)")
        .bind(PUBLISH_LOCK)
        .fetch_one(&mut *lock)
        .await?;
    if !free {
        return Ok(0);
    }

    let months: Vec<(Uuid, i32, Vec<u8>)> = sqlx::query_as(
        "SELECT a.tenant_id, a.period, a.root FROM anchors a
         WHERE NOT EXISTS (SELECT 1 FROM anchor_publications p
                           WHERE p.tenant_id = a.tenant_id AND p.period = a.period
                             AND p.chain_id = $1 AND p.contract = $2)
         ORDER BY a.period, a.tenant_id",
    )
    .bind(registry.chain_id.cast_signed())
    .bind(registry.address().to_string())
    .fetch_all(db)
    .await?;

    let mut published = 0;
    for (tenant_id, period, root) in months {
        match publish_month(db, registry, tenant_id, period, to_hash(&root)?).await {
            Ok(true) => published += 1,
            Ok(false) => {}
            Err(e) => tracing::error!(%tenant_id, period, error = %e, "publishing failed"),
        }
    }
    Ok(published)
}

async fn publish_month(
    db: &PgPool,
    registry: &Registry,
    tenant_id: Uuid,
    period: i32,
    root: B256,
) -> Result<bool, AnchorError> {
    let month = period.cast_unsigned();
    // Look first: the server may have stopped after publishing but before saving it.
    let mut tx_hash = None;
    let mut on_chain = registry.get(tenant_id, month).await?;
    if on_chain.is_none() {
        tx_hash = Some(registry.publish(tenant_id, month, root).await?);
        on_chain = registry.get(tenant_id, month).await?;
    }
    let Some((found, published_at)) = on_chain else {
        return Ok(false); // the RPC node hasn't caught up; next hour's look finds it
    };
    if found != root {
        // Permanent on the blockchain, so this needs a person.
        tracing::error!(%tenant_id, period, ours = %root, %found,
            "a different fingerprint is already published for this month");
        return Ok(false);
    }

    sqlx::query(
        "INSERT INTO anchor_publications
             (tenant_id, period, chain_id, contract, tx_hash, published_at)
         VALUES ($1, $2, $3, $4, $5, $6)",
    )
    .bind(tenant_id)
    .bind(period)
    .bind(registry.chain_id.cast_signed())
    .bind(registry.address().to_string())
    .bind(tx_hash.map(|hash| hash.to_string()))
    .bind(published_at)
    .execute(db)
    .await?;
    tracing::info!(%tenant_id, period, "month published");
    Ok(true)
}

/// What's needed to check one transaction against its month's fingerprint.
#[derive(Debug)]
pub struct Proof {
    pub period: i32,
    /// The exact text that was hashed, rebuilt from the transaction as it is now.
    pub record: String,
    pub salt: B256,
    pub record_hash: B256,
    pub proof: Vec<B256>,
    pub root: B256,
    /// The transaction still hashes to what was sealed, and leads to the root.
    pub unchanged: bool,
}

/// What was saved about a transaction when its month was sealed.
#[derive(sqlx::FromRow)]
struct SealedRecord {
    period: i32,
    salt: Vec<u8>,
    record_hash: Vec<u8>,
    root: Vec<u8>,
}

/// The proof for a transaction, or `None` if its month isn't sealed. Works in either
/// tenant or system context.
pub async fn proof_for(
    conn: &mut PgConnection,
    tenant_id: Uuid,
    transaction_id: Uuid,
) -> Result<Option<Proof>, AnchorError> {
    let sealed: Option<SealedRecord> = sqlx::query_as(
        "SELECT r.period, r.salt, r.record_hash, a.root
         FROM anchor_records r
         JOIN anchors a ON a.tenant_id = r.tenant_id AND a.period = r.period
         WHERE r.tenant_id = $1 AND r.transaction_id = $2",
    )
    .bind(tenant_id)
    .bind(transaction_id)
    .fetch_optional(&mut *conn)
    .await?;
    let Some(sealed) = sealed else {
        return Ok(None);
    };
    let period = sealed.period;
    let salt = to_hash(&sealed.salt)?;
    let record_hash = to_hash(&sealed.record_hash)?;
    let root = to_hash(&sealed.root)?;

    let record: Record = sqlx::query_as(concat!(
        select_records!(),
        "WHERE t.tenant_id = $1 AND t.id = $2"
    ))
    .bind(tenant_id)
    .bind(transaction_id)
    .fetch_one(&mut *conn)
    .await?;
    let record = record.to_text()?;

    let hashes: Vec<Vec<u8>> = sqlx::query_scalar(
        "SELECT record_hash FROM anchor_records WHERE tenant_id = $1 AND period = $2",
    )
    .bind(tenant_id)
    .bind(period)
    .fetch_all(conn)
    .await?;
    // Collecting into a Result stops at the first bad hash and returns its error.
    let hashes = hashes
        .iter()
        .map(|h| to_hash(h))
        .collect::<Result<Vec<_>, _>>()?;
    let leaves = leaves(hashes);
    let leaf = merkle::leaf(record_hash);
    let index = leaves.iter().position(|l| *l == leaf).unwrap_or_default();
    let proof = merkle::proof(&leaves, index);
    let unchanged =
        record::hash(salt.as_slice(), &record) == record_hash && merkle::verify(root, leaf, &proof);

    Ok(Some(Proof {
        period,
        record,
        salt,
        record_hash,
        proof,
        root,
        unchanged,
    }))
}

/// Seals and publishes every hour, forever. Start with `tokio::spawn`.
pub async fn run_hourly(db: PgPool, chain: Option<ChainConfig>) {
    let mut interval = tokio::time::interval(Duration::from_secs(60 * 60));
    loop {
        interval.tick().await; // the first tick completes immediately
        if let Err(e) = run_once(&db, chain.as_ref()).await {
            tracing::error!(error = %e, "anchoring failed; trying again in an hour");
        }
    }
}

async fn run_once(db: &PgPool, chain: Option<&ChainConfig>) -> Result<(), AnchorError> {
    seal_finished_months(db, Utc::now()).await?;
    if let Some(chain) = chain {
        // Connecting each time means a blockchain node that was down gets picked up.
        publish_sealed_months(db, &Registry::connect(chain).await?).await?;
    }
    Ok(())
}
