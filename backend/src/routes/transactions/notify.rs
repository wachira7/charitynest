//! Emails about transactions:
//! - when one goes `pending`, to everyone who could approve it (admins and
//!   treasurers, except whoever recorded it);
//! - when one is approved or rejected, to whoever recorded it.
//!
//! The emails are built inside the database transaction (recipients are read with
//! the tenant's row-level security) but sent only after it commits, so nobody is
//! told about a change that was rolled back. Sending happens in the background: a
//! slow or broken mail server never fails or slows the request.

use sqlx::PgConnection;

use super::{Direction, PaymentMethod, Status, Transaction};
use crate::{
    auth::OrgMember,
    currency,
    email::Email,
    error::AppError,
    roles::{Action, TenantRole},
};

/// Emails for the approvers of `t`, or none if it doesn't need approval.
pub(super) async fn pending(
    conn: &mut PgConnection,
    member: &OrgMember,
    t: &Transaction,
    app_url: &str,
) -> Result<Vec<Email>, AppError> {
    if t.status != Status::Pending {
        return Ok(Vec::new());
    }
    let org = org_name(conn, member).await?;
    // The roles come from `roles.rs`, so the emails follow the permission rules.
    let roles: Vec<&str> = TenantRole::allowed_to(Action::ApproveFinances)
        .into_iter()
        .map(TenantRole::as_str)
        .collect();
    let approvers: Vec<String> = sqlx::query_scalar(
        "SELECT u.email FROM memberships m JOIN users u ON u.id = m.user_id
         WHERE m.tenant_id = $1 AND m.role::text = ANY($2) AND m.user_id <> $3
         ORDER BY u.email",
    )
    .bind(member.tenant_id)
    .bind(&roles)
    .bind(t.recorded_by)
    .fetch_all(&mut *conn)
    .await?;

    let recorder = t.recorded_by_email.as_deref().unwrap_or("Someone");
    let subject = format!(
        "{org}: {} {} waiting for approval",
        currency::display(t.amount, &t.currency),
        kind(t),
    );
    let body = format!(
        "Hello,\n\n\
         {recorder} recorded a transaction in {org} that needs a second person to \
         approve it:\n\n\
         {details}\n\
         Approve or reject it here:\n{link}\n\n\
         You're receiving this because you're an admin or treasurer of {org}, and \
         someone other than the person who recorded it has to decide.\n",
        details = details(t),
        link = link(app_url, member, t),
    );
    Ok(approvers
        .into_iter()
        .map(|to| Email {
            to,
            subject: subject.clone(),
            body: body.clone(),
        })
        .collect())
}

/// The email telling the recorder of `t` that it was approved or rejected.
pub(super) async fn decided(
    conn: &mut PgConnection,
    member: &OrgMember,
    t: &Transaction,
    app_url: &str,
) -> Result<Option<Email>, AppError> {
    let verdict = match t.status {
        Status::Approved => "approved",
        Status::Rejected => "rejected",
        Status::Pending | Status::Withdrawn => return Ok(None),
    };
    let Some(to) = t.recorded_by_email.clone() else {
        return Ok(None);
    };
    let org = org_name(conn, member).await?;
    let reviewer = t.reviewed_by_email.as_deref().unwrap_or("An approver");
    // `map_or` turns the optional note into a line, or nothing.
    let note = t
        .review_note
        .as_deref()
        .map_or(String::new(), |note| format!("Their note: {note}\n\n"));
    let next = if t.status == Status::Rejected {
        "It doesn't count in any totals. If it should, record it again with the \
         missing details.\n\n"
    } else {
        ""
    };
    Ok(Some(Email {
        to,
        subject: format!(
            "{org}: your {} {} was {verdict}",
            currency::display(t.amount, &t.currency),
            kind(t),
        ),
        body: format!(
            "Hello,\n\n\
             {reviewer} {verdict} the transaction you recorded in {org}:\n\n\
             {details}\n\
             {note}{next}{link}\n",
            details = details(t),
            link = link(app_url, member, t),
        ),
    }))
}

async fn org_name(conn: &mut PgConnection, member: &OrgMember) -> Result<String, AppError> {
    Ok(sqlx::query_scalar("SELECT name FROM tenants WHERE id = $1")
        .bind(member.tenant_id)
        .fetch_one(conn)
        .await?)
}

/// "income", "expense", "reversal of income" or "reversal of an expense".
fn kind(t: &Transaction) -> &'static str {
    match (t.direction, t.reverses_id.is_some()) {
        (Direction::Income, false) => "income",
        (Direction::Expense, false) => "expense",
        (Direction::Income, true) => "reversal of income",
        (Direction::Expense, true) => "reversal of an expense",
    }
}

fn link(app_url: &str, member: &OrgMember, t: &Transaction) -> String {
    format!("{app_url}/orgs/{}/transactions/{}", member.tenant_id, t.id)
}

/// The transaction as a small aligned table, one line per known detail.
fn details(t: &Transaction) -> String {
    let amount = currency::display(t.amount, &t.currency);
    let date = t.occurred_on.format("%-d %b %Y").to_string();
    let original = t
        .original_amount
        .as_ref()
        .zip(t.original_currency.as_ref())
        .map(|(amount, code)| format!("{amount} {code}"));
    let funder_label = match t.direction {
        Direction::Income => "From",
        Direction::Expense => "Paid from",
    };

    // (label, value) pairs; `None` values are skipped.
    let rows: [(&str, Option<String>); 9] = [
        ("Type", Some(capitalise(kind(t)))),
        ("Amount", Some(amount)),
        ("Sent as", original),
        (funder_label, t.funder_name.clone()),
        ("Paid to", t.payee.clone()),
        ("Date", Some(date)),
        ("Method", Some(method(t.method).to_string())),
        ("Reference", t.reference.clone()),
        ("Description", Some(t.description.clone())),
    ];
    rows.into_iter()
        .filter_map(|(label, value)| value.map(|value| format!("  {label:<12} {value}\n")))
        .collect()
}

fn method(method: PaymentMethod) -> &'static str {
    match method {
        PaymentMethod::Cash => "Cash",
        PaymentMethod::MobileMoney => "Mobile money",
        PaymentMethod::Bank => "Bank",
        PaymentMethod::Card => "Card",
        PaymentMethod::Cheque => "Cheque",
        PaymentMethod::Crypto => "Crypto",
        PaymentMethod::Other => "Other",
    }
}

fn capitalise(text: &str) -> String {
    let mut chars = text.chars();
    match chars.next() {
        Some(first) => first.to_uppercase().chain(chars).collect(),
        None => String::new(),
    }
}
