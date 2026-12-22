//! Transactions module: recording, approval (four eyes), withdrawing, reversals,
//! foreign currency and crypto, listing and the summary.
//! Run alone with `cargo test --test transactions`. Needs Postgres.

mod common;

use axum::{
    Router,
    http::{Method, StatusCode},
};
use common::{add_member, api, create_org, get, post, register, send};
use serde_json::{Value, json};
use sqlx::PgPool;

/// An organisation with Alice (admin), Tess (treasurer), Sam (secretary) and Mo (member).
struct Org {
    app: Router,
    id: String,
    alice: String,
    tess: String,
    sam: String,
    mo: String,
    own_funds: String,
}

async fn setup(pool: PgPool) -> Org {
    let app = api(pool.clone());
    let alice = register(&app, "alice@example.org").await;
    let id = create_org(&app, &alice, "st-mark-parish").await;
    let (tess, _) = add_member(&app, &pool, &id, "tess@example.org", "treasurer").await;
    let (sam, _) = add_member(&app, &pool, &id, "sam@example.org", "secretary").await;
    let (mo, _) = add_member(&app, &pool, &id, "mo@example.org", "member").await;
    let (_, funders) = get(&app, &format!("/orgs/{id}/funders"), Some(&alice)).await;
    let own_funds = funders[0]["id"].as_str().unwrap().to_string();
    Org {
        app,
        id,
        alice,
        tess,
        sam,
        mo,
        own_funds,
    }
}

impl Org {
    async fn record(&self, token: &str, body: Value) -> (StatusCode, Value) {
        post(
            &self.app,
            &format!("/orgs/{}/transactions", self.id),
            Some(token),
            Some(body),
        )
        .await
    }

    /// Records income of `amount` (smallest units) and returns the transaction.
    async fn income(&self, token: &str, amount: i64) -> Value {
        let body = json!({
            "direction": "income", "amount": amount, "occurred_on": "2026-12-20",
            "method": "mobile_money", "description": "Sunday offering"
        });
        let (status, transaction) = self.record(token, body).await;
        assert_eq!(status, StatusCode::CREATED, "{transaction}");
        transaction
    }

    async fn act(&self, token: &str, id: &Value, action: &str, body: Value) -> (StatusCode, Value) {
        let id = id.as_str().unwrap();
        let uri = format!("/orgs/{}/transactions/{id}/{action}", self.id);
        post(&self.app, &uri, Some(token), Some(body)).await
    }

    async fn set_threshold(&self, threshold: Value) {
        let uri = format!("/orgs/{}/approval-threshold", self.id);
        let (status, body) = send(
            &self.app,
            Method::PUT,
            &uri,
            Some(&self.alice),
            Some(json!({ "threshold": threshold })),
        )
        .await;
        assert_eq!(status, StatusCode::OK, "{body}");
    }

    async fn summary(&self, query: &str) -> Value {
        let (status, summary) = get(
            &self.app,
            &format!("/orgs/{}/summary{query}", self.id),
            Some(&self.alice),
        )
        .await;
        assert_eq!(status, StatusCode::OK, "{summary}");
        summary
    }

    async fn list(&self, query: &str) -> Value {
        let (status, list) = get(
            &self.app,
            &format!("/orgs/{}/transactions{query}", self.id),
            Some(&self.alice),
        )
        .await;
        assert_eq!(status, StatusCode::OK, "{list}");
        list
    }
}

#[sqlx::test]
async fn without_a_threshold_transactions_count_at_once(pool: PgPool) {
    let org = setup(pool).await;
    let body = json!({
        "direction": "income", "amount": 250000, "occurred_on": "2026-12-20",
        "funder_id": org.own_funds, "method": "mobile_money", "reference": "SLK4H7Q2XP",
        "description": "Sunday offering"
    });
    let (status, t) = org.record(&org.tess, body).await;
    assert_eq!(status, StatusCode::CREATED, "{t}");
    assert_eq!(t["status"], "approved");
    assert_eq!(t["needs_approval"], false);
    assert_eq!(t["currency"], "KES");
    assert_eq!(t["funder_name"], "Own funds");
    assert_eq!(t["recorded_by_email"], "tess@example.org");

    let summary = org.summary("").await;
    assert_eq!(summary["income"], 250000);
    assert_eq!(summary["balance"], 250000);
}

#[sqlx::test]
async fn above_the_threshold_a_second_person_approves(pool: PgPool) {
    let org = setup(pool).await;
    org.set_threshold(json!(1_000_000)).await;

    let small = org.income(&org.tess, 500_000).await;
    assert_eq!(small["status"], "approved", "at or below the threshold");
    let big = org.income(&org.tess, 2_000_000).await;
    assert_eq!(big["status"], "pending");
    assert_eq!(big["needs_approval"], true);

    // Pending money doesn't count yet.
    let summary = org.summary("").await;
    assert_eq!(summary["income"], 500_000);
    assert_eq!(
        summary["pending"],
        json!({ "count": 1, "income": 2_000_000, "expenses": 0 })
    );

    // Not by the recorder, and not by a secretary.
    let (status, body) = org.act(&org.tess, &big["id"], "approve", json!({})).await;
    assert_eq!(status, StatusCode::FORBIDDEN);
    assert!(
        body["error"].as_str().unwrap().contains("someone else"),
        "{body}"
    );
    assert_eq!(
        org.act(&org.sam, &big["id"], "approve", json!({})).await.0,
        StatusCode::FORBIDDEN
    );

    let (status, approved) = org
        .act(
            &org.alice,
            &big["id"],
            "approve",
            json!({ "note": "Checked the M-Pesa statement" }),
        )
        .await;
    assert_eq!(status, StatusCode::OK, "{approved}");
    assert_eq!(approved["status"], "approved");
    assert_eq!(approved["reviewed_by_email"], "alice@example.org");
    assert_eq!(approved["review_note"], "Checked the M-Pesa statement");
    assert_eq!(org.summary("").await["income"], 2_500_000);

    // Decided once, for good.
    let (status, body) = org.act(&org.alice, &big["id"], "approve", json!({})).await;
    assert_eq!(status, StatusCode::CONFLICT);
    assert_eq!(body["error"], "this transaction is already approved");
}

#[sqlx::test]
async fn threshold_zero_means_every_transaction(pool: PgPool) {
    let org = setup(pool).await;
    org.set_threshold(json!(0)).await;
    assert_eq!(org.income(&org.alice, 1).await["status"], "pending");
}

#[sqlx::test]
async fn rejecting_needs_a_reason(pool: PgPool) {
    let org = setup(pool).await;
    org.set_threshold(json!(0)).await;
    let t = org.income(&org.tess, 100_000).await;

    assert_eq!(
        org.act(&org.alice, &t["id"], "reject", json!({})).await.0,
        StatusCode::BAD_REQUEST
    );
    assert_eq!(
        org.act(&org.alice, &t["id"], "reject", json!({ "note": "  " }))
            .await
            .0,
        StatusCode::BAD_REQUEST
    );
    let (status, rejected) = org
        .act(
            &org.alice,
            &t["id"],
            "reject",
            json!({ "note": "No receipt" }),
        )
        .await;
    assert_eq!(status, StatusCode::OK);
    assert_eq!(rejected["status"], "rejected");
    assert_eq!(rejected["review_note"], "No receipt");

    assert_eq!(
        org.act(&org.tess, &t["id"], "withdraw", json!({})).await.0,
        StatusCode::CONFLICT
    );
    let summary = org.summary("").await;
    assert_eq!(summary["income"], 0);
    assert_eq!(summary["pending"]["count"], 0);
}

#[sqlx::test]
async fn recorder_or_admin_can_withdraw(pool: PgPool) {
    let org = setup(pool).await;
    org.set_threshold(json!(0)).await;

    let first = org.income(&org.tess, 100).await;
    assert_eq!(
        org.act(&org.sam, &first["id"], "withdraw", json!({}))
            .await
            .0,
        StatusCode::FORBIDDEN
    );
    let (status, t) = org
        .act(
            &org.tess,
            &first["id"],
            "withdraw",
            json!({ "note": "Wrong amount" }),
        )
        .await;
    assert_eq!(status, StatusCode::OK);
    assert_eq!(t["status"], "withdrawn");

    // An admin can withdraw someone else's.
    let second = org.income(&org.tess, 200).await;
    assert_eq!(
        org.act(&org.alice, &second["id"], "withdraw", json!({}))
            .await
            .0,
        StatusCode::OK
    );
}

#[sqlx::test]
async fn pending_transactions_stay_pending_when_approval_is_turned_off(pool: PgPool) {
    let org = setup(pool).await;
    org.set_threshold(json!(0)).await;
    let t = org.income(&org.tess, 5_000).await;

    // Turning approval off is no shortcut for what's already waiting.
    org.set_threshold(Value::Null).await;
    let (_, still) = get(
        &org.app,
        &format!(
            "/orgs/{}/transactions/{}",
            org.id,
            t["id"].as_str().unwrap()
        ),
        Some(&org.alice),
    )
    .await;
    assert_eq!(still["status"], "pending");
    assert_eq!(org.summary("").await["income"], 0);

    // New ones are approved at once; the old one is still decided by someone else.
    assert_eq!(org.income(&org.tess, 7_000).await["status"], "approved");
    assert_eq!(
        org.act(&org.tess, &t["id"], "approve", json!({})).await.0,
        StatusCode::FORBIDDEN
    );
    assert_eq!(
        org.act(&org.alice, &t["id"], "approve", json!({})).await.0,
        StatusCode::OK
    );
    assert_eq!(org.summary("").await["income"], 12_000);
}

#[sqlx::test]
async fn mistakes_are_reversed_not_edited(pool: PgPool) {
    let org = setup(pool).await;
    let original = org.income(&org.tess, 300_000).await;

    let (status, reversal) = org
        .act(
            &org.tess,
            &original["id"],
            "reverse",
            json!({ "reason": "Recorded twice" }),
        )
        .await;
    assert_eq!(status, StatusCode::CREATED, "{reversal}");
    assert_eq!(reversal["reverses_id"], original["id"]);
    assert_eq!(reversal["amount"], 300_000);
    assert_eq!(reversal["direction"], "income");
    assert_eq!(reversal["description"], "Reversal: Recorded twice");
    assert_eq!(reversal["status"], "approved");

    // The original stays, marked as reversed, and the totals cancel out.
    let (_, original) = get(
        &org.app,
        &format!(
            "/orgs/{}/transactions/{}",
            org.id,
            original["id"].as_str().unwrap()
        ),
        Some(&org.alice),
    )
    .await;
    assert_eq!(original["status"], "approved");
    assert_eq!(original["reversed_by_id"], reversal["id"]);
    assert_eq!(org.summary("").await["income"], 0);

    assert_eq!(
        org.act(
            &org.tess,
            &original["id"],
            "reverse",
            json!({ "reason": "Again" })
        )
        .await
        .0,
        StatusCode::CONFLICT
    );
    assert_eq!(
        org.act(
            &org.tess,
            &reversal["id"],
            "reverse",
            json!({ "reason": "Undo" })
        )
        .await
        .0,
        StatusCode::CONFLICT
    );
    assert_eq!(
        org.act(
            &org.tess,
            &original["id"],
            "reverse",
            json!({ "reason": "" })
        )
        .await
        .0,
        StatusCode::BAD_REQUEST
    );
}

#[sqlx::test]
async fn reversals_go_through_approval_too(pool: PgPool) {
    let org = setup(pool).await;
    org.set_threshold(json!(0)).await;
    let original = org.income(&org.alice, 100).await;
    assert_eq!(
        org.act(
            &org.tess,
            &original["id"],
            "reverse",
            json!({ "reason": "Early" })
        )
        .await
        .0,
        StatusCode::CONFLICT,
        "pending can't be reversed"
    );
    org.act(&org.tess, &original["id"], "approve", json!({}))
        .await;

    let (_, reversal) = org
        .act(
            &org.tess,
            &original["id"],
            "reverse",
            json!({ "reason": "Bounced cheque" }),
        )
        .await;
    assert_eq!(reversal["status"], "pending");
    assert_eq!(
        org.summary("").await["income"],
        100,
        "not cancelled until approved"
    );

    // A rejected reversal doesn't block a new one.
    org.act(
        &org.alice,
        &reversal["id"],
        "reject",
        json!({ "note": "Cheque cleared" }),
    )
    .await;
    let (status, second) = org
        .act(
            &org.tess,
            &original["id"],
            "reverse",
            json!({ "reason": "Bounced after all" }),
        )
        .await;
    assert_eq!(status, StatusCode::CREATED);
    org.act(&org.alice, &second["id"], "approve", json!({}))
        .await;
    assert_eq!(org.summary("").await["income"], 0);
}

#[sqlx::test]
async fn foreign_currency_and_crypto_keep_the_original_amount(pool: PgPool) {
    let org = setup(pool).await;

    // 0.25 ETH (plus one wei), worth KES 98,765.43 when it arrived.
    let eth = json!({
        "direction": "income", "amount": 9_876_543, "occurred_on": "2026-12-20",
        "method": "crypto", "description": "Donation via wallet",
        "original_amount": "0.250000000000000001", "original_currency": "eth",
        "reference": "0x5c50…e1a2"
    });
    let (status, t) = org.record(&org.tess, eth).await;
    assert_eq!(status, StatusCode::CREATED, "{t}");
    assert_eq!(
        t["original_amount"], "0.250000000000000001",
        "exact, to the wei"
    );
    assert_eq!(t["original_currency"], "ETH");
    assert_eq!(t["amount"], 9_876_543);

    // A USD grant; the bank's rate is recorded but fees mean it needn't multiply out.
    let usd = json!({
        "direction": "income", "amount": 12_800_000, "occurred_on": "2026-12-19",
        "method": "bank", "description": "Grant tranche 1",
        "original_amount": "1000", "original_currency": "USD", "fx_rate": "129.5"
    });
    let (status, t) = org.record(&org.tess, usd).await;
    assert_eq!(status, StatusCode::CREATED, "{t}");
    assert_eq!(t["fx_rate"], "129.5");

    let base = json!({ "direction": "income", "amount": 100, "occurred_on": "2026-12-20", "method": "bank", "description": "x" });
    let with = |extra: Value| {
        let mut body = base.clone();
        body.as_object_mut()
            .unwrap()
            .extend(extra.as_object().unwrap().clone());
        body
    };
    for (extra, expected) in [
        (
            json!({ "original_amount": "100", "original_currency": "KES" }),
            StatusCode::BAD_REQUEST,
        ),
        (json!({ "original_amount": "100" }), StatusCode::BAD_REQUEST),
        (json!({ "fx_rate": "129.5" }), StatusCode::BAD_REQUEST),
        (
            json!({ "original_amount": "-1", "original_currency": "USD" }),
            StatusCode::BAD_REQUEST,
        ),
        (
            json!({ "original_amount": "1", "original_currency": "US DOLLARS" }),
            StatusCode::BAD_REQUEST,
        ),
        // A JSON number would already have lost precision in most clients.
        (
            json!({ "original_amount": 0.25, "original_currency": "ETH" }),
            StatusCode::UNPROCESSABLE_ENTITY,
        ),
    ] {
        let (status, body) = org.record(&org.tess, with(extra.clone())).await;
        assert_eq!(status, expected, "{extra}: {body}");
    }
}

#[sqlx::test]
async fn transaction_input_is_validated(pool: PgPool) {
    let org = setup(pool.clone()).await;
    let base = json!({ "direction": "income", "amount": 100, "occurred_on": "2026-12-20", "method": "cash", "description": "Gift" });
    let with = |extra: Value| {
        let mut body = base.clone();
        body.as_object_mut()
            .unwrap()
            .extend(extra.as_object().unwrap().clone());
        body
    };

    // An archived funder, and a funder from another organisation.
    let (_, old) = post(
        &org.app,
        &format!("/orgs/{}/funders", org.id),
        Some(&org.alice),
        Some(json!({ "name": "Old", "kind": "individual" })),
    )
    .await;
    send(
        &org.app,
        Method::PATCH,
        &format!("/orgs/{}/funders/{}", org.id, old["id"].as_str().unwrap()),
        Some(&org.alice),
        Some(json!({ "archived": true })),
    )
    .await;
    let zara = register(&org.app, "zara@example.org").await;
    let other = create_org(&org.app, &zara, "zara-charity").await;
    let (_, theirs) = get(&org.app, &format!("/orgs/{other}/funders"), Some(&zara)).await;

    for (extra, expected) in [
        (json!({ "amount": 0 }), StatusCode::BAD_REQUEST),
        (json!({ "amount": -500 }), StatusCode::BAD_REQUEST),
        (json!({ "amount": 10.5 }), StatusCode::UNPROCESSABLE_ENTITY),
        (
            json!({ "occurred_on": "2099-01-01" }),
            StatusCode::BAD_REQUEST,
        ),
        (
            json!({ "occurred_on": "yesterday" }),
            StatusCode::UNPROCESSABLE_ENTITY,
        ),
        (json!({ "description": " " }), StatusCode::BAD_REQUEST),
        (json!({ "payee": "Hardware shop" }), StatusCode::BAD_REQUEST),
        (
            json!({ "method": "barter" }),
            StatusCode::UNPROCESSABLE_ENTITY,
        ),
        (json!({ "funder_id": old["id"] }), StatusCode::BAD_REQUEST),
        (
            json!({ "funder_id": theirs[0]["id"] }),
            StatusCode::BAD_REQUEST,
        ),
    ] {
        let (status, body) = org.record(&org.tess, with(extra.clone())).await;
        assert_eq!(status, expected, "{extra}: {body}");
    }

    // Expenses can name a payee (after money has come in to pay for them).
    org.income(&org.tess, 50_000).await;
    let expense = json!({ "direction": "expense", "amount": 50_000, "occurred_on": "2026-12-20", "method": "cash", "description": "Cement", "payee": "Nakuru Hardware" });
    let (status, t) = org.record(&org.tess, expense).await;
    assert_eq!(status, StatusCode::CREATED);
    assert_eq!(t["payee"], "Nakuru Hardware");
}

#[sqlx::test]
async fn who_can_see_and_record(pool: PgPool) {
    let org = setup(pool).await;
    let t = org.income(&org.tess, 100).await;
    let base = format!("/orgs/{}", org.id);
    let one = format!("{base}/transactions/{}", t["id"].as_str().unwrap());

    // Secretaries read the books but don't write them.
    for path in [
        format!("{base}/transactions"),
        one.clone(),
        format!("{base}/summary"),
    ] {
        assert_eq!(
            get(&org.app, &path, Some(&org.sam)).await.0,
            StatusCode::OK,
            "{path}"
        );
        assert_eq!(
            get(&org.app, &path, Some(&org.mo)).await.0,
            StatusCode::FORBIDDEN,
            "{path}"
        );
    }
    let body = json!({ "direction": "income", "amount": 1, "occurred_on": "2026-12-20", "method": "cash", "description": "x" });
    assert_eq!(
        org.record(&org.sam, body.clone()).await.0,
        StatusCode::FORBIDDEN
    );
    assert_eq!(
        org.act(&org.sam, &t["id"], "reverse", json!({ "reason": "x" }))
            .await
            .0,
        StatusCode::FORBIDDEN
    );

    let outsider = register(&org.app, "zara@example.org").await;
    assert_eq!(
        get(&org.app, &one, Some(&outsider)).await.0,
        StatusCode::NOT_FOUND
    );
}

#[sqlx::test]
async fn listing_filters_and_pages(pool: PgPool) {
    let org = setup(pool).await;
    org.set_threshold(json!(1_000)).await;
    let offering = json!({ "direction": "income", "amount": 100, "occurred_on": "2026-12-20", "method": "cash", "description": "Offering", "funder_id": org.own_funds });
    assert_eq!(org.record(&org.tess, offering).await.0, StatusCode::CREATED);
    for amount in [200, 5_000, 300] {
        org.income(&org.tess, amount).await;
    }
    let expense = json!({ "direction": "expense", "amount": 50, "occurred_on": "2026-12-20", "method": "cash", "description": "Candles", "funder_id": org.own_funds });
    assert_eq!(org.record(&org.tess, expense).await.0, StatusCode::CREATED);

    let amounts = |list: &Value| {
        list.as_array()
            .unwrap()
            .iter()
            .map(|t| t["amount"].as_i64().unwrap())
            .collect::<Vec<_>>()
    };
    assert_eq!(
        amounts(&org.list("").await),
        [50, 300, 5_000, 200, 100],
        "newest first"
    );
    assert_eq!(amounts(&org.list("?status=pending").await), [5_000]);
    assert_eq!(amounts(&org.list("?direction=expense").await), [50]);
    assert_eq!(
        amounts(&org.list(&format!("?funder_id={}", org.own_funds)).await),
        [50, 100]
    );

    let page1 = org.list("?limit=2").await;
    assert_eq!(amounts(&page1), [50, 300]);
    let page2 = org
        .list(&format!("?limit=2&before={}", page1[1]["seq"]))
        .await;
    assert_eq!(amounts(&page2), [5_000, 200]);

    let (status, body) = get(
        &org.app,
        &format!("/orgs/{}/transactions?status=lost", org.id),
        Some(&org.alice),
    )
    .await;
    assert_eq!(status, StatusCode::BAD_REQUEST, "{body}");
}

#[sqlx::test]
async fn summary_by_funder_and_period(pool: PgPool) {
    let org = setup(pool).await;
    let (_, foundation) = post(
        &org.app,
        &format!("/orgs/{}/funders", org.id),
        Some(&org.alice),
        Some(json!({ "name": "Wanjiru Foundation", "kind": "organisation" })),
    )
    .await;
    let foundation_id = foundation["id"].as_str().unwrap();
    let record = |direction: &str, amount: i64, funder: Option<&str>, day: &str| json!({ "direction": direction, "amount": amount, "occurred_on": day, "method": "bank", "description": "x", "funder_id": funder });

    for body in [
        record("income", 1_000_000, Some(foundation_id), "2026-11-10"), // grant
        record("expense", 400_000, Some(foundation_id), "2026-12-05"),  // spent from the grant
        record("income", 30_000, Some(&org.own_funds), "2026-12-06"),   // offering
        record("income", 5_000, None, "2026-12-07"),                    // anonymous
        record("expense", 2_000, None, "2026-12-08"),                   // general expense
    ] {
        assert_eq!(org.record(&org.tess, body).await.0, StatusCode::CREATED);
    }

    let all = org.summary("").await;
    assert_eq!(all["income"], 1_035_000);
    assert_eq!(all["expenses"], 402_000);
    assert_eq!(all["balance"], 633_000);
    assert_eq!(
        all["unattributed"],
        json!({ "income": 5_000, "expenses": 2_000 })
    );
    assert_eq!(
        all["by_funder"],
        json!([
            { "funder_id": org.own_funds, "name": "Own funds", "kind": "internal", "income": 30_000, "expenses": 0 },
            { "funder_id": foundation_id, "name": "Wanjiru Foundation", "kind": "organisation", "income": 1_000_000, "expenses": 400_000 },
        ])
    );

    // December only: the November grant drops out.
    let december = org.summary("?from=2026-12-01&to=2026-12-31").await;
    assert_eq!(december["income"], 35_000);
    assert_eq!(december["expenses"], 402_000);
    assert_eq!(december["balance"], -367_000);
}

#[sqlx::test]
async fn transactions_are_private_to_their_organisation(pool: PgPool) {
    let org = setup(pool).await;
    let t = org.income(&org.tess, 100).await;

    let zara = register(&org.app, "zara@example.org").await;
    let other = create_org(&org.app, &zara, "zara-charity").await;
    let id = t["id"].as_str().unwrap();
    assert_eq!(
        get(
            &org.app,
            &format!("/orgs/{other}/transactions/{id}"),
            Some(&zara)
        )
        .await
        .0,
        StatusCode::NOT_FOUND
    );
    let (status, _) = post(
        &org.app,
        &format!("/orgs/{other}/transactions/{id}/reverse"),
        Some(&zara),
        Some(json!({ "reason": "x" })),
    )
    .await;
    assert_eq!(status, StatusCode::NOT_FOUND);
    let (_, summary) = get(&org.app, &format!("/orgs/{other}/summary"), Some(&zara)).await;
    assert_eq!(summary["income"], 0);
}

#[sqlx::test]
async fn transactions_are_audited(pool: PgPool) {
    let org = setup(pool).await;
    org.set_threshold(json!(0)).await;
    let t = org.income(&org.tess, 100).await;
    org.act(&org.alice, &t["id"], "approve", json!({ "note": "OK" }))
        .await;

    let (_, entries) = get(
        &org.app,
        &format!("/orgs/{}/audit-log?limit=2", org.id),
        Some(&org.alice),
    )
    .await;
    assert_eq!(entries[0]["action"], "transaction_approved");
    assert_eq!(entries[0]["actor_email"], "alice@example.org");
    assert_eq!(entries[0]["details"]["note"], "OK");
    assert_eq!(entries[1]["action"], "transaction_recorded");
    assert_eq!(entries[1]["details"]["amount"], 100);
    assert_eq!(entries[1]["details"]["status"], "pending");
}

/// Records an expense from `funder` (None: money not linked to a funder).
fn expense(amount: i64, funder: Option<&str>) -> Value {
    json!({
        "direction": "expense", "amount": amount, "occurred_on": "2026-12-21",
        "method": "mobile_money", "description": "Medicine", "payee": "Nakuru Pharmacy",
        "funder_id": funder
    })
}

impl Org {
    async fn available(&self, funder_id: &str) -> i64 {
        let uri = format!("/orgs/{}/funders/{funder_id}", self.id);
        let (status, funder) = get(&self.app, &uri, Some(&self.alice)).await;
        assert_eq!(status, StatusCode::OK, "{funder}");
        funder["available"].as_i64().unwrap()
    }
}

#[sqlx::test]
async fn expenses_cannot_overspend_a_funder(pool: PgPool) {
    let org = setup(pool).await;
    let (_, wanjiru) = post(
        &org.app,
        &format!("/orgs/{}/funders", org.id),
        Some(&org.alice),
        Some(json!({ "name": "Wanjiru Foundation", "kind": "organisation" })),
    )
    .await;
    let wanjiru = wanjiru["id"].as_str().unwrap();
    assert_eq!(org.available(wanjiru).await, 0);

    // Nothing has come in from Wanjiru yet.
    let (status, body) = org.record(&org.tess, expense(500_000, Some(wanjiru))).await;
    assert_eq!(status, StatusCode::CONFLICT, "{body}");
    assert_eq!(
        body["error"],
        "Wanjiru Foundation has KES 0.00 available; this expense is KES 5,000.00. \
         Record the income first, or choose the funder whose money paid for it"
    );

    let grant = json!({ "direction": "income", "amount": 2_800_000, "occurred_on": "2026-12-21", "method": "bank", "description": "Grant", "funder_id": wanjiru });
    assert_eq!(org.record(&org.tess, grant).await.0, StatusCode::CREATED);
    let (status, spent) = org.record(&org.tess, expense(500_000, Some(wanjiru))).await;
    assert_eq!(status, StatusCode::CREATED, "{spent}");
    assert_eq!(org.available(wanjiru).await, 2_300_000);

    // One cent too much is refused; exactly what's left is fine.
    let (status, body) = org
        .record(&org.tess, expense(2_300_001, Some(wanjiru)))
        .await;
    assert_eq!(status, StatusCode::CONFLICT);
    assert!(
        body["error"].as_str().unwrap().starts_with(
            "Wanjiru Foundation has KES 23,000.00 available; this expense is KES 23,000.01."
        ),
        "{body}"
    );
    // Other pots are separate: Own funds and unlinked money are both empty.
    for funder in [Some(org.own_funds.as_str()), None] {
        let (status, body) = org.record(&org.tess, expense(100, funder)).await;
        assert_eq!(status, StatusCode::CONFLICT, "{body}");
    }
    let (_, last) = org
        .record(&org.tess, expense(2_300_000, Some(wanjiru)))
        .await;
    assert_eq!(last["status"], "approved");
    assert_eq!(org.available(wanjiru).await, 0);

    // Reversing an expense puts the money back.
    let (status, _) = org
        .act(
            &org.tess,
            &spent["id"],
            "reverse",
            json!({ "reason": "Refunded" }),
        )
        .await;
    assert_eq!(status, StatusCode::CREATED);
    assert_eq!(org.available(wanjiru).await, 500_000);

    // The list shows it too.
    let (_, funders) = get(
        &org.app,
        &format!("/orgs/{}/funders", org.id),
        Some(&org.sam),
    )
    .await;
    let listed = funders
        .as_array()
        .unwrap()
        .iter()
        .find(|f| f["id"] == wanjiru)
        .unwrap();
    assert_eq!(listed["available"], 500_000);
}

#[sqlx::test]
async fn pending_expenses_reserve_money_and_approval_checks_again(pool: PgPool) {
    let org = setup(pool).await;
    let gift = org.income(&org.tess, 10_000).await; // approved: no threshold yet
    org.set_threshold(json!(1_000)).await;

    // Pending income doesn't count until it's approved.
    org.income(&org.tess, 50_000).await;

    // A pending expense holds its money, so a second one can't promise it again.
    let (_, first) = org.record(&org.tess, expense(6_000, None)).await;
    assert_eq!(first["status"], "pending");
    let (status, body) = org.record(&org.tess, expense(6_000, None)).await;
    assert_eq!(status, StatusCode::CONFLICT, "{body}");
    assert!(
        body["error"]
            .as_str()
            .unwrap()
            .starts_with("Money not linked to a funder has KES 40.00 available"),
        "{body}"
    );

    // Withdrawing the first frees the money.
    assert_eq!(
        org.act(&org.tess, &first["id"], "withdraw", json!({}))
            .await
            .0,
        StatusCode::OK
    );
    let (status, second) = org.record(&org.tess, expense(6_000, None)).await;
    assert_eq!(status, StatusCode::CREATED, "{second}");

    // The gift turns out to be a mistake and is reversed (corrections are always
    // allowed). Now the pending expense can't be approved.
    let (_, reversal) = org
        .act(
            &org.tess,
            &gift["id"],
            "reverse",
            json!({ "reason": "Recorded twice" }),
        )
        .await;
    assert_eq!(
        org.act(&org.alice, &reversal["id"], "approve", json!({}))
            .await
            .0,
        StatusCode::OK
    );
    let (status, body) = org
        .act(&org.alice, &second["id"], "approve", json!({}))
        .await;
    assert_eq!(status, StatusCode::CONFLICT, "{body}");
    assert!(
        body["error"].as_str().unwrap().starts_with(
            "Money not linked to a funder has KES 0.00 available; this expense is KES 60.00."
        ),
        "{body}"
    );
    // It can still be rejected.
    assert_eq!(
        org.act(
            &org.alice,
            &second["id"],
            "reject",
            json!({ "note": "No money" })
        )
        .await
        .0,
        StatusCode::OK
    );
}
