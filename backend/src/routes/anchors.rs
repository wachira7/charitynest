//! Reading sealed months and proofs. Sealing and publishing happen in the
//! background (see [`crate::anchoring`]), never through the API.

use axum::{
    Router,
    extract::{Path, State},
    routing::get,
};
use chrono::{DateTime, Utc};
use serde::Serialize;
use sqlx::PgConnection;
use utoipa::ToSchema;
use uuid::Uuid;

use crate::{
    anchoring::{self, registry::org_bytes},
    auth::OrgMember,
    error::{AppError, ErrorBody},
    json::Json,
    roles::Action,
    state::AppState,
};

pub fn router() -> Router<AppState> {
    Router::new()
        .route("/orgs/{org_id}/anchors", get(list_anchors))
        .route(
            "/orgs/{org_id}/transactions/{transaction_id}/proof",
            get(transaction_proof),
        )
}

/// A month whose approved transactions have been reduced to one fingerprint.
#[derive(Debug, Serialize, ToSchema)]
pub struct SealedMonth {
    /// YYYYMM, Nairobi time. Transactions belong to the month they were approved in.
    #[schema(example = 202612)]
    pub period: i32,
    /// The fingerprint (Merkle root).
    pub root: String,
    /// How many transactions it covers.
    pub records: i32,
    pub sealed_at: DateTime<Utc>,
    /// Where it's published; empty until it is.
    pub publications: Vec<Publication>,
}

#[derive(Debug, Clone, Serialize, ToSchema, sqlx::FromRow)]
pub struct Publication {
    /// Which blockchain: 11155111 is Sepolia, 31337 a local test chain.
    #[schema(example = 11155111)]
    pub chain_id: i64,
    /// The `CharityRegistry` contract's address.
    pub contract: String,
    /// The blockchain transaction that published it, if known.
    pub tx_hash: Option<String>,
    pub published_at: DateTime<Utc>,
}

/// Everything needed to check one transaction without trusting CharityNest.
#[derive(Debug, Serialize, ToSchema)]
pub struct TransactionProof {
    /// The organisation's id as the contract takes it (`orgId`).
    pub org_id: String,
    #[schema(example = 202612)]
    pub period: i32,
    /// The exact text that was hashed. `record_hash` is
    /// `keccak256(salt bytes ++ this text in UTF-8)`.
    pub record: String,
    pub salt: String,
    pub record_hash: String,
    /// Pass to the contract's `verify(orgId, period, recordHash, proof)`.
    pub proof: Vec<String>,
    pub root: String,
    /// CharityNest's own check: the transaction is exactly as it was when sealed.
    pub unchanged: bool,
    /// Where the fingerprint is published. Until it is, this proves nothing to
    /// an outsider.
    pub publications: Vec<Publication>,
}

async fn publications(
    conn: &mut PgConnection,
    period: i32,
) -> Result<Vec<Publication>, sqlx::Error> {
    sqlx::query_as(
        "SELECT chain_id, contract, tx_hash, published_at FROM anchor_publications
         WHERE period = $1 ORDER BY published_at",
    )
    .bind(period)
    .fetch_all(conn)
    .await
}

/// Sealed months, newest first. Admins, treasurers and secretaries.
#[utoipa::path(
    get, path = "/orgs/{org_id}/anchors", tag = "anchoring",
    security(("bearer" = [])),
    params(("org_id" = Uuid, Path, description = "Organisation id")),
    responses(
        (status = 200, body = [SealedMonth]),
        (status = 401, description = "Not logged in", body = ErrorBody),
        (status = 403, description = "Members can't see the books", body = ErrorBody),
        (status = 404, description = "No such organisation, or not a member", body = ErrorBody),
    )
)]
pub async fn list_anchors(
    State(state): State<AppState>,
    member: OrgMember,
) -> Result<Json<Vec<SealedMonth>>, AppError> {
    member.require(Action::ViewFinances)?;
    let mut tx = member.begin(&state.db).await?;
    let rows: Vec<(i32, String, i32, DateTime<Utc>)> = sqlx::query_as(
        "SELECT period, '0x' || encode(root, 'hex'), records, created_at
         FROM anchors ORDER BY period DESC",
    )
    .fetch_all(&mut *tx)
    .await?;
    let mut months = Vec::with_capacity(rows.len());
    for (period, root, records, sealed_at) in rows {
        months.push(SealedMonth {
            period,
            root,
            records,
            sealed_at,
            publications: publications(&mut tx, period).await?,
        });
    }
    tx.commit().await?;
    Ok(Json(months))
}

/// Proof that a transaction hasn't changed since its month was sealed. Admins,
/// treasurers and secretaries, who can pass it on, e.g. to a donor.
///
/// It reveals this transaction's details, and nothing about the others. To check it,
/// call `verify` on the contract, for example on a block explorer.
#[utoipa::path(
    get, path = "/orgs/{org_id}/transactions/{transaction_id}/proof", tag = "anchoring",
    security(("bearer" = [])),
    params(
        ("org_id" = Uuid, Path, description = "Organisation id"),
        ("transaction_id" = Uuid, Path, description = "Transaction id"),
    ),
    responses(
        (status = 200, body = TransactionProof),
        (status = 401, description = "Not logged in", body = ErrorBody),
        (status = 403, description = "Members can't see the books", body = ErrorBody),
        (status = 404, description = "No such transaction in this organisation", body = ErrorBody),
        (status = 409, description = "Not approved, or its month isn't sealed yet", body = ErrorBody),
    )
)]
pub async fn transaction_proof(
    State(state): State<AppState>,
    member: OrgMember,
    Path((_org_id, transaction_id)): Path<(String, String)>,
) -> Result<Json<TransactionProof>, AppError> {
    member.require(Action::ViewFinances)?;
    let id: Uuid = transaction_id.parse().map_err(|_| AppError::NotFound)?;

    let mut tx = member.begin(&state.db).await?;
    let approved: bool =
        sqlx::query_scalar("SELECT status = 'approved' FROM transactions WHERE id = $1")
            .bind(id)
            .fetch_optional(&mut *tx)
            .await?
            .ok_or(AppError::NotFound)?;
    if !approved {
        return Err(AppError::Conflict(
            "only approved transactions have a proof".into(),
        ));
    }
    let proof = anchoring::proof_for(&mut tx, member.tenant_id, id)
        .await
        .map_err(|e| AppError::Internal(e.to_string()))?
        .ok_or_else(|| {
            AppError::Conflict(
                "this transaction's month isn't sealed yet; that happens shortly after the \
                 month it was approved in ends"
                    .into(),
            )
        })?;
    if !proof.unchanged {
        tracing::error!(tenant_id = %member.tenant_id, transaction_id = %id,
            "a sealed transaction no longer matches its fingerprint");
    }
    let publications = publications(&mut tx, proof.period).await?;
    tx.commit().await?;

    Ok(Json(TransactionProof {
        org_id: org_bytes(member.tenant_id).to_string(),
        period: proof.period,
        record: proof.record,
        salt: proof.salt.to_string(),
        record_hash: proof.record_hash.to_string(),
        proof: proof.proof.iter().map(ToString::to_string).collect(),
        root: proof.root.to_string(),
        unchanged: proof.unchanged,
        publications,
    }))
}
