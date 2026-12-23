//! Notifications module: approvers are emailed when a transaction needs them, and
//! the recorder is emailed when it's approved or rejected.
//! Run alone with `cargo test --test notifications`. Needs Postgres.

mod common;

use std::time::Duration;

use axum::{
    Router,
    http::{Method, StatusCode},
};
use charitynest_api::{email::Email, state::AppState};
use common::{add_member, api_with_state, create_org, post, register, send, wait_for_email};
use serde_json::{Value, json};
use sqlx::PgPool;

/// "Test Org" with Alice (admin), Tess and Tom (treasurers) and Sam (secretary).
struct Org {
    app: Router,
    state: AppState,
    id: String,
    alice: String,
    tess: String,
    funder_id: String,
}

async fn setup(pool: PgPool) -> Org {
    let (app, state) = api_with_state(pool.clone());
    let alice = register(&app, "alice@example.org").await;
    let id = create_org(&app, &alice, "test-org").await;
    let (tess, _) = add_member(&app, &pool, &id, "tess@example.org", "treasurer").await;
    add_member(&app, &pool, &id, "tom@example.org", "treasurer").await;
    add_member(&app, &pool, &id, "sam@example.org", "secretary").await;
    let (_, funder) = post(
        &app,
        &format!("/orgs/{id}/funders"),
        Some(&alice),
        Some(json!({ "name": "The Lounge Foundation", "kind": "organisation" })),
    )
    .await;
    let funder_id = funder["id"].as_str().unwrap().to_string();
    Org {
        app,
        state,
        id,
        alice,
        tess,
        funder_id,
    }
}

impl Org {
    async fn set_threshold(&self, threshold: Value) {
        let uri = format!("/orgs/{}/approval-threshold", self.id);
        let body = json!({ "threshold": threshold });
        let (status, body) =
            send(&self.app, Method::PUT, &uri, Some(&self.alice), Some(body)).await;
        assert_eq!(status, StatusCode::OK, "{body}");
    }

    /// Tess records KES 70,000 from the foundation.
    async fn record_grant(&self) -> Value {
        let body = json!({
            "direction": "income", "amount": 7_000_000, "occurred_on": "2026-12-21",
            "funder_id": self.funder_id, "method": "bank", "reference": "LNG-2026-001",
            "description": "Grant for school feeding"
        });
        let uri = format!("/orgs/{}/transactions", self.id);
        let (status, t) = post(&self.app, &uri, Some(&self.tess), Some(body)).await;
        assert_eq!(status, StatusCode::CREATED, "{t}");
        t
    }

    async fn act(&self, token: &str, t: &Value, action: &str, body: Value) -> Value {
        let uri = format!(
            "/orgs/{}/transactions/{}/{action}",
            self.id,
            t["id"].as_str().unwrap()
        );
        let (status, body) = post(&self.app, &uri, Some(token), Some(body)).await;
        assert!(status.is_success(), "{action}: {status} {body}");
        body
    }

    /// Waits for `n` emails in total, then returns them all.
    async fn emails(&self, n: usize) -> Vec<Email> {
        wait_for_email(&self.state, n).await;
        self.state.mailer.sent()
    }

    /// Gives background sends a moment, then checks that exactly `n` were sent.
    async fn assert_sent(&self, n: usize) {
        tokio::time::sleep(Duration::from_millis(200)).await;
        assert_eq!(
            self.state.mailer.sent().len(),
            n,
            "{:?}",
            self.state.mailer.sent()
        );
    }
}

#[sqlx::test]
async fn pending_transactions_email_the_other_approvers(pool: PgPool) {
    let org = setup(pool).await;
    org.set_threshold(json!(3_000_000)).await;
    let t = org.record_grant().await;
    assert_eq!(t["status"], "pending");

    // Alice (admin) and Tom (treasurer); not Tess, who recorded it, nor Sam, who
    // can't approve.
    let emails = org.emails(2).await;
    org.assert_sent(2).await;
    let mut to: Vec<_> = emails.iter().map(|e| e.to.as_str()).collect();
    to.sort();
    assert_eq!(to, ["alice@example.org", "tom@example.org"]);

    let email = &emails[0];
    assert_eq!(
        email.subject,
        "Test Org: KES 70,000.00 income waiting for approval"
    );
    for expected in [
        "tess@example.org recorded a transaction in Test Org",
        "  Amount       KES 70,000.00\n",
        "  From         The Lounge Foundation\n",
        "  Date         21 Dec 2026\n",
        "  Method       Bank\n",
        "  Reference    LNG-2026-001\n",
        "  Description  Grant for school feeding\n",
        &format!(
            "http://app.test/orgs/{}/transactions/{}",
            org.id,
            t["id"].as_str().unwrap()
        ),
    ] {
        assert!(
            email.body.contains(expected),
            "{expected:?} in:\n{}",
            email.body
        );
    }
}

#[sqlx::test]
async fn transactions_approved_at_once_send_nothing(pool: PgPool) {
    let org = setup(pool).await;
    org.record_grant().await; // no threshold
    org.set_threshold(json!(10_000_000)).await;
    org.record_grant().await; // below the threshold
    org.assert_sent(0).await;
}

#[sqlx::test]
async fn decisions_email_the_recorder(pool: PgPool) {
    let org = setup(pool).await;
    org.set_threshold(json!(0)).await;

    // Emails go out in the background, so wait for each batch before the next step
    // to keep their order predictable.
    let rejected = org.record_grant().await;
    org.emails(2).await; // to Alice and Tom
    org.act(
        &org.alice,
        &rejected,
        "reject",
        json!({ "note": "No receipt attached" }),
    )
    .await;
    let emails = org.emails(3).await;
    let email = &emails[2];
    assert_eq!(email.to, "tess@example.org");
    assert_eq!(
        email.subject,
        "Test Org: your KES 70,000.00 income was rejected"
    );
    assert!(
        email
            .body
            .contains("alice@example.org rejected the transaction"),
        "{}",
        email.body
    );
    assert!(
        email.body.contains("Their note: No receipt attached"),
        "{}",
        email.body
    );

    let approved = org.record_grant().await;
    org.emails(5).await;
    org.act(&org.alice, &approved, "approve", json!({})).await;
    let emails = org.emails(6).await;
    assert_eq!(emails[5].to, "tess@example.org");
    assert_eq!(
        emails[5].subject,
        "Test Org: your KES 70,000.00 income was approved"
    );

    // Withdrawing your own transaction tells nobody.
    let withdrawn = org.record_grant().await;
    org.emails(8).await;
    org.act(&org.tess, &withdrawn, "withdraw", json!({})).await;
    org.assert_sent(8).await;
}

#[sqlx::test]
async fn reversals_needing_approval_email_the_approvers(pool: PgPool) {
    let org = setup(pool).await;
    let grant = org.record_grant().await; // approved: no threshold yet
    org.set_threshold(json!(0)).await;

    org.act(
        &org.tess,
        &grant,
        "reverse",
        json!({ "reason": "Recorded twice" }),
    )
    .await;
    let emails = org.emails(2).await;
    assert_eq!(
        emails[0].subject,
        "Test Org: KES 70,000.00 reversal of income waiting for approval"
    );
    assert!(
        emails[0]
            .body
            .contains("  Description  Reversal: Recorded twice\n"),
        "{}",
        emails[0].body
    );
}
