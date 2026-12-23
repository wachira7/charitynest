//! Transactions: money in (income) and out (expenses), and the approval rule.
//!
//! - Amounts are whole numbers of the organisation's currency's smallest unit.
//!   Money that arrived in another currency (USD, ETH, ...) also keeps the original
//!   amount and currency, exactly.
//! - If the organisation's approval threshold applies (`amount > threshold`), a new
//!   transaction is `pending` until an admin or treasurer other than the person who
//!   recorded it approves or rejects it. The recorder or an admin can withdraw it.
//!   Otherwise it is `approved` straight away.
//! - Approved transactions never change. A mistake is fixed by recording a reversal,
//!   which cancels the original in every total.
//! - Only approved transactions count in the summary.
//!
//! The database enforces the same rules (see the migration), so a bug here can't
//! bypass them.

use axum::{
    Router,
    extract::{Path, State},
    http::StatusCode,
    routing::{get, post},
};
use chrono::{DateTime, Days, NaiveDate, Utc};
use serde::{Deserialize, Serialize};
use serde_json::json;
use sqlx::PgConnection;
use utoipa::{IntoParams, ToSchema};
use uuid::Uuid;

// The submodule lives in `transactions/notify.rs`, next to this file.
mod notify;

use crate::{
    audit::{self, AuditAction},
    auth::OrgMember,
    currency,
    email::Email,
    error::{AppError, ErrorBody},
    json::Json,
    query::Query,
    roles::{Action, TenantRole},
    state::AppState,
    validate,
};

const DEFAULT_LIMIT: i64 = 50;
const MAX_LIMIT: i64 = 200;
/// Enough for ETH (18 decimal places, the most of any common currency or token).
const MAX_ORIGINAL_DECIMALS: usize = 18;

pub fn router() -> Router<AppState> {
    Router::new()
        .route(
            "/orgs/{org_id}/transactions",
            get(list_transactions).post(record_transaction),
        )
        .route(
            "/orgs/{org_id}/transactions/{transaction_id}",
            get(get_transaction),
        )
        .route(
            "/orgs/{org_id}/transactions/{transaction_id}/approve",
            post(approve_transaction),
        )
        .route(
            "/orgs/{org_id}/transactions/{transaction_id}/reject",
            post(reject_transaction),
        )
        .route(
            "/orgs/{org_id}/transactions/{transaction_id}/withdraw",
            post(withdraw_transaction),
        )
        .route(
            "/orgs/{org_id}/transactions/{transaction_id}/reverse",
            post(reverse_transaction),
        )
        .route("/orgs/{org_id}/summary", get(summary))
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, ToSchema, sqlx::Type)]
#[sqlx(type_name = "transaction_direction", rename_all = "snake_case")]
#[serde(rename_all = "snake_case")]
pub enum Direction {
    /// Money received.
    Income,
    /// Money spent.
    Expense,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, ToSchema, sqlx::Type)]
#[sqlx(type_name = "transaction_status", rename_all = "snake_case")]
#[serde(rename_all = "snake_case")]
pub enum Status {
    /// Waiting for a second person's approval. Doesn't count yet.
    Pending,
    /// Counts in balances and reports. Final.
    Approved,
    /// Refused by an approver, with a reason. Never counts.
    Rejected,
    /// Taken back before a decision. Never counts.
    Withdrawn,
}

impl Status {
    pub fn as_str(self) -> &'static str {
        match self {
            Status::Pending => "pending",
            Status::Approved => "approved",
            Status::Rejected => "rejected",
            Status::Withdrawn => "withdrawn",
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, ToSchema, sqlx::Type)]
#[sqlx(type_name = "payment_method", rename_all = "snake_case")]
#[serde(rename_all = "snake_case")]
pub enum PaymentMethod {
    Cash,
    /// M-Pesa, Airtel Money, ...
    MobileMoney,
    Bank,
    Card,
    Cheque,
    /// ETH, USDC, ... (put the token in `original_currency`).
    Crypto,
    Other,
}

#[derive(Debug, Serialize, ToSchema, sqlx::FromRow)]
pub struct Transaction {
    pub id: Uuid,
    /// Recording order; pass as `before` to page through the list.
    pub seq: i64,
    pub direction: Direction,
    /// In `currency`'s smallest unit: `250000` is KES 2,500.00.
    #[schema(example = 250000)]
    pub amount: i64,
    #[schema(example = "KES")]
    pub currency: String,
    pub occurred_on: NaiveDate,
    pub funder_id: Option<Uuid>,
    pub funder_name: Option<String>,
    pub payee: Option<String>,
    pub method: PaymentMethod,
    pub reference: Option<String>,
    pub description: String,
    /// What was actually sent, if not in the organisation's currency, e.g. `"0.25"`.
    #[schema(example = "0.25")]
    pub original_amount: Option<String>,
    #[schema(example = "ETH")]
    pub original_currency: Option<String>,
    pub fx_rate: Option<String>,
    pub status: Status,
    /// Whether this needed a second person's approval when it was recorded.
    pub needs_approval: bool,
    pub recorded_by: Uuid,
    pub recorded_by_email: Option<String>,
    pub reviewed_by: Option<Uuid>,
    pub reviewed_by_email: Option<String>,
    pub reviewed_at: Option<DateTime<Utc>>,
    pub review_note: Option<String>,
    /// Set on a reversal: the transaction it cancels.
    pub reverses_id: Option<Uuid>,
    /// Set on a reversed transaction: its (pending or approved) reversal.
    pub reversed_by_id: Option<Uuid>,
    pub created_at: DateTime<Utc>,
}

/// `concat!` joins string literals at compile time, so each query below is still a
/// fixed `&'static str` (SQLx refuses SQL built at run time), while the long column
/// list is written once. A `macro_rules!` macro is needed because `concat!` only
/// accepts literals, and a macro call expands to one.
macro_rules! select_transactions {
    () => {
        "SELECT t.id, t.seq, t.direction, t.amount, t.currency, t.occurred_on, t.funder_id,
                f.name AS funder_name, t.payee, t.method, t.reference, t.description,
                t.original_amount::text AS original_amount, t.original_currency,
                t.fx_rate::text AS fx_rate, t.status, t.needs_approval,
                t.recorded_by, recorder.email AS recorded_by_email,
                t.reviewed_by, reviewer.email AS reviewed_by_email, t.reviewed_at,
                t.review_note, t.reverses_id,
                (SELECT r.id FROM transactions r
                 WHERE r.reverses_id = t.id AND r.status IN ('pending', 'approved'))
                    AS reversed_by_id,
                t.created_at
         FROM transactions t
         LEFT JOIN funders f ON f.id = t.funder_id
         LEFT JOIN users recorder ON recorder.id = t.recorded_by
         LEFT JOIN users reviewer ON reviewer.id = t.reviewed_by"
    };
}

#[derive(Debug, Deserialize, ToSchema)]
pub struct RecordTransactionRequest {
    pub direction: Direction,
    /// In the organisation's currency's smallest unit: KES 2,500.00 is `250000`.
    #[schema(example = 250000)]
    pub amount: i64,
    /// The day the money moved. Not in the future.
    #[schema(example = "2026-12-20")]
    pub occurred_on: NaiveDate,
    /// Income: who gave it. Expense: whose money paid for it. Leave out if neither
    /// applies (e.g. an anonymous gift).
    pub funder_id: Option<Uuid>,
    /// Expenses only: who was paid.
    #[schema(example = "Nakuru Hardware Ltd")]
    pub payee: Option<String>,
    pub method: PaymentMethod,
    /// Receipt number, M-Pesa code, cheque number or blockchain transaction hash.
    #[schema(example = "SLK4H7Q2XP")]
    pub reference: Option<String>,
    #[schema(example = "Sunday offering")]
    pub description: String,
    /// If the money was sent in another currency: the amount sent, as a string.
    #[schema(example = "0.25")]
    pub original_amount: Option<String>,
    /// Its currency or token, e.g. `USD`, `ETH`, `USDC`.
    #[schema(example = "ETH")]
    pub original_currency: Option<String>,
    /// The exchange rate used, as a string, if known.
    pub fx_rate: Option<String>,
}

#[derive(Debug, Deserialize, ToSchema)]
pub struct DecisionRequest {
    /// Optional for approving and withdrawing; required for rejecting.
    pub note: Option<String>,
}

#[derive(Debug, Deserialize, ToSchema)]
pub struct ReverseRequest {
    /// Why the original was wrong.
    #[schema(example = "Recorded twice")]
    pub reason: String,
    /// Date of the reversal. Defaults to today.
    pub occurred_on: Option<NaiveDate>,
}

#[derive(Debug, Deserialize, IntoParams)]
pub struct ListParams {
    pub status: Option<Status>,
    pub direction: Option<Direction>,
    pub funder_id: Option<Uuid>,
    /// Only transactions recorded before this `seq` (the last one of the previous page).
    pub before: Option<i64>,
    /// 1 to 200, default 50.
    pub limit: Option<i64>,
}

#[derive(Debug, Deserialize, IntoParams)]
pub struct SummaryParams {
    /// First day to include (by `occurred_on`).
    pub from: Option<NaiveDate>,
    /// Last day to include.
    pub to: Option<NaiveDate>,
}

#[derive(Debug, Serialize, ToSchema)]
pub struct Summary {
    pub currency: String,
    /// Approved income minus its reversals.
    pub income: i64,
    /// Approved expenses minus their reversals.
    pub expenses: i64,
    /// `income - expenses`.
    pub balance: i64,
    pub pending: PendingTotals,
    /// Approved money with no funder (anonymous gifts, general expenses).
    pub unattributed: FlowTotals,
    /// Active funders, and archived ones with money in the period.
    pub by_funder: Vec<FunderTotals>,
}

#[derive(Debug, Serialize, ToSchema, sqlx::FromRow)]
pub struct PendingTotals {
    pub count: i64,
    pub income: i64,
    pub expenses: i64,
}

#[derive(Debug, Serialize, ToSchema, sqlx::FromRow)]
pub struct FlowTotals {
    pub income: i64,
    pub expenses: i64,
}

#[derive(Debug, Serialize, ToSchema, sqlx::FromRow)]
pub struct FunderTotals {
    pub funder_id: Uuid,
    pub name: String,
    pub kind: crate::routes::funders::FunderKind,
    pub income: i64,
    pub expenses: i64,
}

fn parse_id(raw: &str) -> Result<Uuid, AppError> {
    raw.parse().map_err(|_| AppError::NotFound)
}

async fn fetch_transaction(conn: &mut PgConnection, id: Uuid) -> Result<Transaction, AppError> {
    sqlx::query_as(concat!(select_transactions!(), " WHERE t.id = $1"))
        .bind(id)
        .fetch_optional(conn)
        .await?
        .ok_or(AppError::NotFound)
}

/// A transaction ready to insert, already validated.
struct NewTransaction {
    direction: Direction,
    amount: i64,
    occurred_on: NaiveDate,
    funder_id: Option<Uuid>,
    payee: Option<String>,
    method: PaymentMethod,
    reference: Option<String>,
    description: String,
    original_amount: Option<String>,
    original_currency: Option<String>,
    fx_rate: Option<String>,
    reverses_id: Option<Uuid>,
}

/// Inserts `new`, applying the organisation's approval threshold, and writes the
/// audit entry. Used both for recording and for reversals.
async fn insert_transaction(
    conn: &mut PgConnection,
    member: &OrgMember,
    new: NewTransaction,
) -> Result<Transaction, AppError> {
    let (currency, threshold): (String, Option<i64>) =
        sqlx::query_as("SELECT currency, approval_threshold FROM tenants WHERE id = $1")
            .bind(member.tenant_id)
            .fetch_one(&mut *conn)
            .await?;
    let needs_approval = threshold.is_some_and(|threshold| new.amount > threshold);
    let status = if needs_approval {
        Status::Pending
    } else {
        Status::Approved
    };

    let id: Uuid = sqlx::query_scalar(
        "INSERT INTO transactions (
             tenant_id, direction, amount, currency, occurred_on, funder_id, payee, method,
             reference, description, original_amount, original_currency, fx_rate,
             reverses_id, needs_approval, status, recorded_by)
         VALUES ($1, $2, $3, $4, $5, $6, $7, $8, $9, $10, $11::numeric, $12, $13::numeric,
                 $14, $15, $16, $17)
         RETURNING id",
    )
    .bind(member.tenant_id)
    .bind(new.direction)
    .bind(new.amount)
    .bind(&currency)
    .bind(new.occurred_on)
    .bind(new.funder_id)
    .bind(&new.payee)
    .bind(new.method)
    .bind(&new.reference)
    .bind(&new.description)
    .bind(&new.original_amount)
    .bind(&new.original_currency)
    .bind(&new.fx_rate)
    .bind(new.reverses_id)
    .bind(needs_approval)
    .bind(status)
    .bind(member.user.id)
    .fetch_one(&mut *conn)
    .await
    .map_err(|e| {
        // The unique index allowing one live reversal per transaction.
        if crate::error::is_unique_violation(&e) {
            AppError::Conflict("this transaction has already been reversed".into())
        } else {
            e.into()
        }
    })?;

    audit::record(
        conn,
        member.tenant_id,
        member.user.id,
        AuditAction::TransactionRecorded,
        json!({
            "transaction_id": id,
            "direction": new.direction,
            "amount": new.amount,
            "currency": currency,
            "status": status,
            "reverses_id": new.reverses_id,
        }),
    )
    .await?;
    fetch_transaction(conn, id).await
}

/// Refuses an expense bigger than what's left in its pot: the funder's money, or
/// (no funder) money not linked to any funder. See the `available_funds` SQL function.
///
/// `reserved`: the expense is already pending, so `available_funds` has already
/// subtracted it (when approving).
async fn ensure_funds_cover(
    conn: &mut PgConnection,
    tenant_id: Uuid,
    funder_id: Option<Uuid>,
    amount: i64,
    currency: &str,
    reserved: bool,
) -> Result<(), AppError> {
    // Two expenses from the same pot recorded at the same moment would both see
    // the same balance. An advisory lock (a named lock Postgres releases at the end
    // of the transaction) makes the second one wait until the first has finished.
    sqlx::query(
        "SELECT pg_advisory_xact_lock(
                    hashtextextended($1::text || '/' || coalesce($2::text, 'none'), 0))",
    )
    .bind(tenant_id)
    .bind(funder_id)
    .execute(&mut *conn)
    .await?;

    let available: i64 = sqlx::query_scalar("SELECT available_funds($1, $2)")
        .bind(tenant_id)
        .bind(funder_id)
        .fetch_one(&mut *conn)
        .await?;
    let available = if reserved {
        available + amount
    } else {
        available
    };
    if amount <= available {
        return Ok(());
    }

    let pot = match funder_id {
        Some(id) => {
            sqlx::query_scalar("SELECT name FROM funders WHERE id = $1")
                .bind(id)
                .fetch_one(&mut *conn)
                .await?
        }
        None => "Money not linked to a funder".to_string(),
    };
    Err(AppError::Conflict(format!(
        "{pot} has {} available; this expense is {}. Record the income first, \
         or choose the funder whose money paid for it",
        currency::display(available, currency),
        currency::display(amount, currency),
    )))
}

/// Record income or an expense. Admins and treasurers.
///
/// Approved at once, unless the amount is above the organisation's approval
/// threshold: then it's `pending` until someone else approves it.
/// The other admins and treasurers are emailed a link to decide.
///
/// An expense can't be more than its funder has left (409); for money not linked
/// to a funder, the same applies to that pot.
#[utoipa::path(
    post, path = "/orgs/{org_id}/transactions", tag = "transactions",
    security(("bearer" = [])),
    params(("org_id" = Uuid, Path, description = "Organisation id")),
    request_body(
        content = RecordTransactionRequest,
        description = "Pick an example, then add `funder_id` from `GET /orgs/{org_id}/funders` \
                       (leave it out for money not linked to a funder).",
        examples(
            ("1-income" = (summary = "Income (KES)", value = json!({
                "direction": "income",
                "amount": 250000,
                "occurred_on": "2026-12-20",
                "method": "mobile_money",
                "reference": "SLK4H7Q2XP",
                "description": "Sunday offering"
            }))),
            ("2-expense" = (summary = "Expense (KES)", value = json!({
                "direction": "expense",
                "amount": 1500000,
                "occurred_on": "2026-12-20",
                "payee": "Nakuru Hardware Ltd",
                "method": "bank",
                "reference": "INV-0042",
                "description": "Cement for the classroom block"
            }))),
            ("3-crypto" = (summary = "Crypto donation (ETH)", value = json!({
                "direction": "income",
                "amount": 9500000,
                "occurred_on": "2026-12-20",
                "method": "crypto",
                "reference": "0x5c50…(transaction hash)",
                "description": "Donation in ETH",
                "original_amount": "0.25",
                "original_currency": "ETH",
                "fx_rate": "380000"
            }))),
        )
    ),
    responses(
        (status = 201, description = "Recorded (approved, or pending approval)", body = Transaction),
        (status = 400, description = "Invalid input", body = ErrorBody),
        (status = 401, description = "Not logged in", body = ErrorBody),
        (status = 403, description = "Only admins and treasurers record transactions", body = ErrorBody),
        (status = 404, description = "No such organisation, or not a member", body = ErrorBody),
        (status = 409, description = "The expense is more than its funder has left", body = ErrorBody),
        (status = 422, description = "Body is valid JSON but the wrong shape (missing field, unknown value)", body = ErrorBody),
    )
)]
pub async fn record_transaction(
    State(state): State<AppState>,
    member: OrgMember,
    Json(req): Json<RecordTransactionRequest>,
) -> Result<(StatusCode, Json<Transaction>), AppError> {
    member.require(Action::RecordFinances)?;

    if req.amount <= 0 {
        return Err(AppError::BadRequest("amount must be more than zero".into()));
    }
    // One day's grace for time zones east of UTC (Nairobi is UTC+3).
    let latest = Utc::now().date_naive() + Days::new(1);
    if req.occurred_on > latest {
        return Err(AppError::BadRequest(
            "occurred_on can't be in the future".into(),
        ));
    }
    let description = validate::optional_text(Some(&req.description), "description", 500)?
        .ok_or_else(|| AppError::BadRequest("description is required".into()))?;
    let payee = validate::optional_text(req.payee.as_deref(), "payee", 200)?;
    if payee.is_some() && req.direction != Direction::Expense {
        return Err(AppError::BadRequest(
            "payee is for expenses; for income, choose a funder".into(),
        ));
    }
    let reference = validate::optional_text(req.reference.as_deref(), "reference", 200)?;

    let original_amount = req
        .original_amount
        .as_deref()
        .map(|a| validate::positive_decimal(a, "original_amount", MAX_ORIGINAL_DECIMALS))
        .transpose()?;
    let original_currency = req
        .original_currency
        .as_deref()
        .map(|c| c.trim().to_ascii_uppercase())
        .filter(|c| !c.is_empty());
    if let Some(code) = &original_currency
        && (!(2..=10).contains(&code.len()) || !code.chars().all(|c| c.is_ascii_alphanumeric()))
    {
        return Err(AppError::BadRequest(
            "original_currency must be a code like USD or ETH".into(),
        ));
    }
    if original_amount.is_some() != original_currency.is_some() {
        return Err(AppError::BadRequest(
            "give both original_amount and original_currency, or neither".into(),
        ));
    }
    let fx_rate = req
        .fx_rate
        .as_deref()
        .map(|r| validate::positive_decimal(r, "fx_rate", MAX_ORIGINAL_DECIMALS))
        .transpose()?;
    if fx_rate.is_some() && original_amount.is_none() {
        return Err(AppError::BadRequest(
            "fx_rate needs original_amount and original_currency".into(),
        ));
    }

    let mut tx = member.begin(&state.db).await?;

    let currency: String = sqlx::query_scalar("SELECT currency FROM tenants WHERE id = $1")
        .bind(member.tenant_id)
        .fetch_one(&mut *tx)
        .await?;
    if original_currency.as_deref() == Some(currency.as_str()) {
        return Err(AppError::BadRequest(format!(
            "the amount is already in {currency}; leave original_amount and original_currency out"
        )));
    }

    if let Some(funder_id) = req.funder_id {
        // RLS: a funder from another organisation looks the same as no funder.
        let archived: bool =
            sqlx::query_scalar("SELECT archived_at IS NOT NULL FROM funders WHERE id = $1")
                .bind(funder_id)
                .fetch_optional(&mut *tx)
                .await?
                .ok_or_else(|| {
                    AppError::BadRequest("no such funder in this organisation".into())
                })?;
        if archived {
            return Err(AppError::BadRequest(
                "this funder is archived; restore it first".into(),
            ));
        }
    }

    if req.direction == Direction::Expense {
        ensure_funds_cover(
            &mut tx,
            member.tenant_id,
            req.funder_id,
            req.amount,
            &currency,
            false,
        )
        .await?;
    }

    let transaction = insert_transaction(
        &mut tx,
        &member,
        NewTransaction {
            direction: req.direction,
            amount: req.amount,
            occurred_on: req.occurred_on,
            funder_id: req.funder_id,
            payee,
            method: req.method,
            reference,
            description,
            original_amount,
            original_currency,
            fx_rate,
            reverses_id: None,
        },
    )
    .await?;
    let emails = notify::pending(&mut tx, &member, &transaction, &state.settings.app_url).await?;
    tx.commit().await?;
    send_all(&state, emails);

    Ok((StatusCode::CREATED, Json(transaction)))
}

/// Transactions, most recently recorded first. Admins, treasurers and secretaries.
#[utoipa::path(
    get, path = "/orgs/{org_id}/transactions", tag = "transactions",
    security(("bearer" = [])),
    params(("org_id" = Uuid, Path, description = "Organisation id"), ListParams),
    responses(
        (status = 200, body = [Transaction]),
        (status = 400, description = "Invalid query parameters", body = ErrorBody),
        (status = 401, description = "Not logged in", body = ErrorBody),
        (status = 403, description = "Members can't see the books", body = ErrorBody),
        (status = 404, description = "No such organisation, or not a member", body = ErrorBody),
    )
)]
pub async fn list_transactions(
    State(state): State<AppState>,
    member: OrgMember,
    Query(params): Query<ListParams>,
) -> Result<Json<Vec<Transaction>>, AppError> {
    member.require(Action::ViewFinances)?;
    let limit = params.limit.unwrap_or(DEFAULT_LIMIT).clamp(1, MAX_LIMIT);

    let mut tx = member.begin(&state.db).await?;
    let transactions: Vec<Transaction> = sqlx::query_as(concat!(
        select_transactions!(),
        " WHERE ($1::transaction_status IS NULL OR t.status = $1)
            AND ($2::transaction_direction IS NULL OR t.direction = $2)
            AND ($3::uuid IS NULL OR t.funder_id = $3)
            AND ($4::bigint IS NULL OR t.seq < $4)
          ORDER BY t.seq DESC
          LIMIT $5"
    ))
    .bind(params.status)
    .bind(params.direction)
    .bind(params.funder_id)
    .bind(params.before)
    .bind(limit)
    .fetch_all(&mut *tx)
    .await?;
    tx.commit().await?;
    Ok(Json(transactions))
}

/// One transaction. Admins, treasurers and secretaries.
#[utoipa::path(
    get, path = "/orgs/{org_id}/transactions/{transaction_id}", tag = "transactions",
    security(("bearer" = [])),
    params(
        ("org_id" = Uuid, Path, description = "Organisation id"),
        ("transaction_id" = Uuid, Path, description = "Transaction id"),
    ),
    responses(
        (status = 200, body = Transaction),
        (status = 401, description = "Not logged in", body = ErrorBody),
        (status = 403, description = "Members can't see the books", body = ErrorBody),
        (status = 404, description = "No such transaction in this organisation", body = ErrorBody),
    )
)]
pub async fn get_transaction(
    State(state): State<AppState>,
    member: OrgMember,
    Path((_org_id, id)): Path<(String, String)>,
) -> Result<Json<Transaction>, AppError> {
    member.require(Action::ViewFinances)?;
    let id = parse_id(&id)?;
    let mut tx = member.begin(&state.db).await?;
    let transaction = fetch_transaction(&mut tx, id).await?;
    tx.commit().await?;
    Ok(Json(transaction))
}

#[derive(Debug, Clone, Copy)]
enum Decision {
    Approve,
    Reject,
    Withdraw,
}

/// Approve, reject or withdraw a pending transaction.
/// The parts of a transaction `decide` needs, read with the row locked.
#[derive(sqlx::FromRow)]
struct PendingRow {
    recorded_by: Uuid,
    status: Status,
    direction: Direction,
    amount: i64,
    currency: String,
    funder_id: Option<Uuid>,
    is_reversal: bool,
}

async fn decide(
    state: &AppState,
    member: &OrgMember,
    raw_id: &str,
    decision: Decision,
    note: Option<String>,
) -> Result<Json<Transaction>, AppError> {
    if matches!(decision, Decision::Approve | Decision::Reject) {
        member.require(Action::ApproveFinances)?;
    } else {
        member.require(Action::ViewFinances)?;
    }
    let id = parse_id(raw_id)?;
    let note = validate::optional_text(note.as_deref(), "note", 1000)?;
    if matches!(decision, Decision::Reject) && note.is_none() {
        return Err(AppError::BadRequest(
            "give a reason (note) for rejecting".into(),
        ));
    }

    let mut tx = member.begin(&state.db).await?;
    // Lock the row: two approvers clicking at once can't both decide it.
    let pending: PendingRow = sqlx::query_as(
        "SELECT recorded_by, status, direction, amount, currency, funder_id,
                reverses_id IS NOT NULL AS is_reversal
         FROM transactions WHERE id = $1 FOR UPDATE",
    )
    .bind(id)
    .fetch_optional(&mut *tx)
    .await?
    .ok_or(AppError::NotFound)?;
    let PendingRow {
        recorded_by,
        status,
        ..
    } = pending;

    if status != Status::Pending {
        return Err(AppError::Conflict(format!(
            "this transaction is already {}",
            status.as_str()
        )));
    }
    let mine = recorded_by == member.user.id;
    let (new_status, action) = match decision {
        Decision::Approve | Decision::Reject if mine => {
            return Err(AppError::ForbiddenBecause(
                "you recorded this transaction, so someone else has to approve or reject it".into(),
            ));
        }
        Decision::Approve => (Status::Approved, AuditAction::TransactionApproved),
        Decision::Reject => (Status::Rejected, AuditAction::TransactionRejected),
        Decision::Withdraw if !mine && member.role != TenantRole::Admin => {
            return Err(AppError::ForbiddenBecause(
                "only the person who recorded it, or an admin, can withdraw it".into(),
            ));
        }
        Decision::Withdraw => (Status::Withdrawn, AuditAction::TransactionWithdrawn),
    };

    // Money may have gone out of the pot since this was recorded (e.g. an income
    // reversal), so check again before it's spent.
    if new_status == Status::Approved
        && pending.direction == Direction::Expense
        && !pending.is_reversal
    {
        ensure_funds_cover(
            &mut tx,
            member.tenant_id,
            pending.funder_id,
            pending.amount,
            &pending.currency,
            true,
        )
        .await?;
    }

    sqlx::query(
        "UPDATE transactions
         SET status = $1, reviewed_by = $2, reviewed_at = now(), review_note = $3
         WHERE id = $4",
    )
    .bind(new_status)
    .bind(member.user.id)
    .bind(&note)
    .bind(id)
    .execute(&mut *tx)
    .await?;
    audit::record(
        &mut tx,
        member.tenant_id,
        member.user.id,
        action,
        json!({ "transaction_id": id, "note": note }),
    )
    .await?;
    let transaction = fetch_transaction(&mut tx, id).await?;
    let email = notify::decided(&mut tx, member, &transaction, &state.settings.app_url).await?;
    tx.commit().await?;
    // `Option` is iterable (zero or one item), so it can be passed as a list.
    send_all(state, email);
    Ok(Json(transaction))
}

/// Sends emails in the background, after the database transaction has committed.
fn send_all(state: &AppState, emails: impl IntoIterator<Item = Email>) {
    for email in emails {
        state.mailer.send_in_background(email);
    }
}

/// Approve a pending transaction. Admins and treasurers, not the person who recorded it.
#[utoipa::path(
    post, path = "/orgs/{org_id}/transactions/{transaction_id}/approve", tag = "transactions",
    security(("bearer" = [])),
    params(
        ("org_id" = Uuid, Path, description = "Organisation id"),
        ("transaction_id" = Uuid, Path, description = "Transaction id"),
    ),
    request_body = DecisionRequest,
    responses(
        (status = 200, description = "Approved", body = Transaction),
        (status = 403, description = "Not an approver, or you recorded it", body = ErrorBody),
        (status = 404, description = "No such transaction in this organisation", body = ErrorBody),
        (status = 409, description = "Not pending, or an expense its funder can no longer cover", body = ErrorBody),
    )
)]
pub async fn approve_transaction(
    State(state): State<AppState>,
    member: OrgMember,
    Path((_org_id, id)): Path<(String, String)>,
    Json(req): Json<DecisionRequest>,
) -> Result<Json<Transaction>, AppError> {
    decide(&state, &member, &id, Decision::Approve, req.note).await
}

/// Reject a pending transaction, with a reason. Admins and treasurers, not the
/// person who recorded it.
#[utoipa::path(
    post, path = "/orgs/{org_id}/transactions/{transaction_id}/reject", tag = "transactions",
    security(("bearer" = [])),
    params(
        ("org_id" = Uuid, Path, description = "Organisation id"),
        ("transaction_id" = Uuid, Path, description = "Transaction id"),
    ),
    request_body = DecisionRequest,
    responses(
        (status = 200, description = "Rejected", body = Transaction),
        (status = 400, description = "No reason given", body = ErrorBody),
        (status = 403, description = "Not an approver, or you recorded it", body = ErrorBody),
        (status = 404, description = "No such transaction in this organisation", body = ErrorBody),
        (status = 409, description = "Not pending", body = ErrorBody),
    )
)]
pub async fn reject_transaction(
    State(state): State<AppState>,
    member: OrgMember,
    Path((_org_id, id)): Path<(String, String)>,
    Json(req): Json<DecisionRequest>,
) -> Result<Json<Transaction>, AppError> {
    decide(&state, &member, &id, Decision::Reject, req.note).await
}

/// Withdraw a pending transaction. The person who recorded it, or an admin.
#[utoipa::path(
    post, path = "/orgs/{org_id}/transactions/{transaction_id}/withdraw", tag = "transactions",
    security(("bearer" = [])),
    params(
        ("org_id" = Uuid, Path, description = "Organisation id"),
        ("transaction_id" = Uuid, Path, description = "Transaction id"),
    ),
    request_body = DecisionRequest,
    responses(
        (status = 200, description = "Withdrawn", body = Transaction),
        (status = 403, description = "Neither the recorder nor an admin", body = ErrorBody),
        (status = 404, description = "No such transaction in this organisation", body = ErrorBody),
        (status = 409, description = "Not pending", body = ErrorBody),
    )
)]
pub async fn withdraw_transaction(
    State(state): State<AppState>,
    member: OrgMember,
    Path((_org_id, id)): Path<(String, String)>,
    Json(req): Json<DecisionRequest>,
) -> Result<Json<Transaction>, AppError> {
    decide(&state, &member, &id, Decision::Withdraw, req.note).await
}

/// Cancel an approved transaction by recording its reversal. Admins and treasurers.
///
/// The reversal has the same amount, direction and funder, and counts negatively.
/// It goes through approval like any other transaction.
#[utoipa::path(
    post, path = "/orgs/{org_id}/transactions/{transaction_id}/reverse", tag = "transactions",
    security(("bearer" = [])),
    params(
        ("org_id" = Uuid, Path, description = "Organisation id"),
        ("transaction_id" = Uuid, Path, description = "The transaction to reverse"),
    ),
    request_body = ReverseRequest,
    responses(
        (status = 201, description = "The reversal (approved, or pending approval)", body = Transaction),
        (status = 400, description = "No reason given", body = ErrorBody),
        (status = 403, description = "Only admins and treasurers record transactions", body = ErrorBody),
        (status = 404, description = "No such transaction in this organisation", body = ErrorBody),
        (status = 409, description = "Not approved, is itself a reversal, or already reversed", body = ErrorBody),
    )
)]
pub async fn reverse_transaction(
    State(state): State<AppState>,
    member: OrgMember,
    Path((_org_id, id)): Path<(String, String)>,
    Json(req): Json<ReverseRequest>,
) -> Result<(StatusCode, Json<Transaction>), AppError> {
    member.require(Action::RecordFinances)?;
    let id = parse_id(&id)?;
    let reason = validate::optional_text(Some(&req.reason), "reason", 400)?
        .ok_or_else(|| AppError::BadRequest("give a reason for the reversal".into()))?;
    let today = Utc::now().date_naive();
    let occurred_on = req.occurred_on.unwrap_or(today);
    if occurred_on > today + Days::new(1) {
        return Err(AppError::BadRequest(
            "occurred_on can't be in the future".into(),
        ));
    }

    let mut tx = member.begin(&state.db).await?;
    let original = fetch_transaction(&mut tx, id).await?;
    if original.status != Status::Approved {
        return Err(AppError::Conflict(
            "only approved transactions can be reversed; withdraw or reject a pending one".into(),
        ));
    }
    if original.reverses_id.is_some() {
        return Err(AppError::Conflict(
            "this is itself a reversal; record the original transaction again instead".into(),
        ));
    }
    if original.reversed_by_id.is_some() {
        return Err(AppError::Conflict(
            "this transaction has already been reversed".into(),
        ));
    }

    let reversal = insert_transaction(
        &mut tx,
        &member,
        NewTransaction {
            direction: original.direction,
            amount: original.amount,
            occurred_on,
            funder_id: original.funder_id,
            payee: original.payee,
            method: original.method,
            reference: original.reference,
            description: format!("Reversal: {reason}"),
            original_amount: original.original_amount,
            original_currency: original.original_currency,
            fx_rate: original.fx_rate,
            reverses_id: Some(original.id),
        },
    )
    .await?;
    let emails = notify::pending(&mut tx, &member, &reversal, &state.settings.app_url).await?;
    tx.commit().await?;
    send_all(&state, emails);

    Ok((StatusCode::CREATED, Json(reversal)))
}

/// Totals: income, expenses and balance from approved transactions (reversals
/// subtracted), what's pending, and per-funder totals. Admins, treasurers and
/// secretaries.
#[utoipa::path(
    get, path = "/orgs/{org_id}/summary", tag = "transactions",
    security(("bearer" = [])),
    params(("org_id" = Uuid, Path, description = "Organisation id"), SummaryParams),
    responses(
        (status = 200, body = Summary),
        (status = 400, description = "Invalid query parameters", body = ErrorBody),
        (status = 401, description = "Not logged in", body = ErrorBody),
        (status = 403, description = "Members can't see the books", body = ErrorBody),
        (status = 404, description = "No such organisation, or not a member", body = ErrorBody),
    )
)]
pub async fn summary(
    State(state): State<AppState>,
    member: OrgMember,
    Query(params): Query<SummaryParams>,
) -> Result<Json<Summary>, AppError> {
    member.require(Action::ViewFinances)?;
    let mut tx = member.begin(&state.db).await?;

    let currency: String = sqlx::query_scalar("SELECT currency FROM tenants WHERE id = $1")
        .bind(member.tenant_id)
        .fetch_one(&mut *tx)
        .await?;

    // `signed` is the amount, negative for reversals. `FILTER` sums a subset of rows,
    // so one pass over the table gives every total.
    let (income, expenses, unattributed_income, unattributed_expenses): (i64, i64, i64, i64) =
        sqlx::query_as(
            "WITH t AS (
                 SELECT direction, funder_id,
                        CASE WHEN reverses_id IS NULL THEN amount ELSE -amount END AS signed
                 FROM transactions
                 WHERE status = 'approved'
                   AND ($1::date IS NULL OR occurred_on >= $1)
                   AND ($2::date IS NULL OR occurred_on <= $2))
             SELECT coalesce(sum(signed) FILTER (WHERE direction = 'income'), 0)::bigint,
                    coalesce(sum(signed) FILTER (WHERE direction = 'expense'), 0)::bigint,
                    coalesce(sum(signed) FILTER (WHERE direction = 'income'
                                                   AND funder_id IS NULL), 0)::bigint,
                    coalesce(sum(signed) FILTER (WHERE direction = 'expense'
                                                   AND funder_id IS NULL), 0)::bigint
             FROM t",
        )
        .bind(params.from)
        .bind(params.to)
        .fetch_one(&mut *tx)
        .await?;

    let pending: PendingTotals = sqlx::query_as(
        "SELECT count(*) AS count,
                coalesce(sum(amount) FILTER (WHERE direction = 'income'), 0)::bigint AS income,
                coalesce(sum(amount) FILTER (WHERE direction = 'expense'), 0)::bigint AS expenses
         FROM transactions
         WHERE status = 'pending'
           AND ($1::date IS NULL OR occurred_on >= $1)
           AND ($2::date IS NULL OR occurred_on <= $2)",
    )
    .bind(params.from)
    .bind(params.to)
    .fetch_one(&mut *tx)
    .await?;

    let by_funder: Vec<FunderTotals> = sqlx::query_as(
        "SELECT f.id AS funder_id, f.name, f.kind,
                coalesce(sum(CASE WHEN t.reverses_id IS NULL THEN t.amount ELSE -t.amount END)
                         FILTER (WHERE t.direction = 'income'), 0)::bigint AS income,
                coalesce(sum(CASE WHEN t.reverses_id IS NULL THEN t.amount ELSE -t.amount END)
                         FILTER (WHERE t.direction = 'expense'), 0)::bigint AS expenses
         FROM funders f
         LEFT JOIN transactions t
                ON t.funder_id = f.id AND t.status = 'approved'
               AND ($1::date IS NULL OR t.occurred_on >= $1)
               AND ($2::date IS NULL OR t.occurred_on <= $2)
         GROUP BY f.id
         HAVING f.archived_at IS NULL OR count(t.id) > 0
         ORDER BY lower(f.name)",
    )
    .bind(params.from)
    .bind(params.to)
    .fetch_all(&mut *tx)
    .await?;
    tx.commit().await?;

    Ok(Json(Summary {
        currency,
        income,
        expenses,
        balance: income - expenses,
        pending,
        unattributed: FlowTotals {
            income: unattributed_income,
            expenses: unattributed_expenses,
        },
        by_funder,
    }))
}
