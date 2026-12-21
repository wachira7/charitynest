//! Organisation settings: currency, name and kind, and the approval threshold.
//! Run alone with `cargo test --test settings`. Needs Postgres.

mod common;

use axum::{
    Router,
    http::{Method, StatusCode},
};
use common::{add_member, api, create_org, get, post, register, send};
use serde_json::{Value, json};
use sqlx::PgPool;

async fn set_threshold(
    app: &Router,
    token: &str,
    org_id: &str,
    body: Value,
) -> (StatusCode, Value) {
    send(
        app,
        Method::PUT,
        &format!("/orgs/{org_id}/approval-threshold"),
        Some(token),
        Some(body),
    )
    .await
}

async fn update_org(app: &Router, token: &str, org_id: &str, body: Value) -> (StatusCode, Value) {
    send(
        app,
        Method::PATCH,
        &format!("/orgs/{org_id}"),
        Some(token),
        Some(body),
    )
    .await
}

#[sqlx::test]
async fn organisations_keep_books_in_one_chosen_currency(pool: PgPool) {
    let app = api(pool);
    let alice = register(&app, "alice@example.org").await;

    // Default: KES, approval off.
    let org_id = create_org(&app, &alice, "st-mark-parish").await;
    let (_, org) = get(&app, &format!("/orgs/{org_id}"), Some(&alice)).await;
    assert_eq!(org["currency"], "KES");
    assert_eq!(org["approval_threshold"], Value::Null);

    // Chosen at registration, any letter case.
    let body = json!({ "name": "Kampala Youth", "slug": "kampala-youth", "kind": "community", "currency": "ugx" });
    let (status, org) = post(&app, "/orgs", Some(&alice), Some(body)).await;
    assert_eq!(status, StatusCode::CREATED, "{org}");
    assert_eq!(org["currency"], "UGX");

    // Crypto is recorded on transactions, not used as the book currency.
    for currency in ["ETH", "KESS", ""] {
        let body = json!({ "name": "X", "slug": "x-org", "kind": "ngo", "currency": currency });
        let (status, _) = post(&app, "/orgs", Some(&alice), Some(body)).await;
        assert_eq!(status, StatusCode::BAD_REQUEST, "{currency:?}");
    }

    // The list for the registration form, no login needed.
    let (status, currencies) = get(&app, "/currencies", None).await;
    assert_eq!(status, StatusCode::OK);
    assert_eq!(
        currencies[0],
        json!({ "code": "KES", "name": "Kenyan shilling", "minor_units": 2 })
    );
    let ugx = currencies
        .as_array()
        .unwrap()
        .iter()
        .find(|c| c["code"] == "UGX")
        .unwrap();
    assert_eq!(ugx["minor_units"], 0);
}

#[sqlx::test]
async fn admins_rename_and_recategorise(pool: PgPool) {
    let app = api(pool.clone());
    let alice = register(&app, "alice@example.org").await;
    let org_id = create_org(&app, &alice, "st-mark-parish").await;

    let (status, org) = update_org(
        &app,
        &alice,
        &org_id,
        json!({ "name": "St. Mark Catholic Parish" }),
    )
    .await;
    assert_eq!(status, StatusCode::OK, "{org}");
    assert_eq!(org["name"], "St. Mark Catholic Parish");
    assert_eq!(org["kind"], "religious", "left out, so unchanged");

    let (_, org) = update_org(&app, &alice, &org_id, json!({ "kind": "education" })).await;
    assert_eq!(org["kind"], "education");
    assert_eq!(org["name"], "St. Mark Catholic Parish");

    let (status, _) = update_org(&app, &alice, &org_id, json!({ "name": "  " })).await;
    assert_eq!(status, StatusCode::BAD_REQUEST);

    let (secretary, _) = add_member(&app, &pool, &org_id, "sam@example.org", "secretary").await;
    let (status, _) = update_org(&app, &secretary, &org_id, json!({ "name": "Hijacked" })).await;
    assert_eq!(status, StatusCode::FORBIDDEN);
}

#[sqlx::test]
async fn approval_needs_two_people_who_can_approve(pool: PgPool) {
    let app = api(pool.clone());
    let alice = register(&app, "alice@example.org").await;
    let org_id = create_org(&app, &alice, "st-mark-parish").await;

    // Alone, Alice can't turn approval on: nobody could approve her transactions.
    let (status, body) = set_threshold(&app, &alice, &org_id, json!({ "threshold": 0 })).await;
    assert_eq!(status, StatusCode::CONFLICT);
    assert!(
        body["error"]
            .as_str()
            .unwrap()
            .contains("invite a treasurer"),
        "{body}"
    );

    // A secretary doesn't count as an approver.
    add_member(&app, &pool, &org_id, "sam@example.org", "secretary").await;
    let (status, _) = set_threshold(&app, &alice, &org_id, json!({ "threshold": 0 })).await;
    assert_eq!(status, StatusCode::CONFLICT);

    // A treasurer does.
    let (treasurer, _) = add_member(&app, &pool, &org_id, "tess@example.org", "treasurer").await;
    let (status, org) =
        set_threshold(&app, &alice, &org_id, json!({ "threshold": 5_000_000 })).await;
    assert_eq!(status, StatusCode::OK, "{org}");
    assert_eq!(org["approval_threshold"], 5_000_000);

    let (_, org) = set_threshold(&app, &alice, &org_id, json!({ "threshold": 0 })).await;
    assert_eq!(org["approval_threshold"], 0, "every transaction");

    // Only admins change it, even though the treasurer approves.
    let (status, _) = set_threshold(&app, &treasurer, &org_id, json!({ "threshold": null })).await;
    assert_eq!(status, StatusCode::FORBIDDEN);
}

#[sqlx::test]
async fn threshold_input_is_checked(pool: PgPool) {
    let app = api(pool.clone());
    let alice = register(&app, "alice@example.org").await;
    let org_id = create_org(&app, &alice, "st-mark-parish").await;
    add_member(&app, &pool, &org_id, "tess@example.org", "treasurer").await;

    let (status, _) = set_threshold(&app, &alice, &org_id, json!({ "threshold": -1 })).await;
    assert_eq!(status, StatusCode::BAD_REQUEST);
    // The field must be present: a typo must not silently turn approval off.
    let (status, body) = set_threshold(&app, &alice, &org_id, json!({ "treshold": 100 })).await;
    assert_eq!(status, StatusCode::UNPROCESSABLE_ENTITY, "{body}");
    let (status, _) = set_threshold(&app, &alice, &org_id, json!({ "threshold": 12.5 })).await;
    assert_eq!(
        status,
        StatusCode::UNPROCESSABLE_ENTITY,
        "whole smallest units only"
    );
}

#[sqlx::test]
async fn approval_can_always_be_turned_off(pool: PgPool) {
    let app = api(pool.clone());
    let alice = register(&app, "alice@example.org").await;
    let org_id = create_org(&app, &alice, "st-mark-parish").await;
    let (_, tess_id) = add_member(&app, &pool, &org_id, "tess@example.org", "treasurer").await;
    assert_eq!(
        set_threshold(&app, &alice, &org_id, json!({ "threshold": 0 }))
            .await
            .0,
        StatusCode::OK
    );

    // The treasurer leaves; Alice is the only approver again.
    let (status, _) = send(
        &app,
        Method::DELETE,
        &format!("/orgs/{org_id}/members/{tess_id}"),
        Some(&alice),
        None,
    )
    .await;
    assert_eq!(status, StatusCode::NO_CONTENT);

    let (status, org) = set_threshold(&app, &alice, &org_id, json!({ "threshold": null })).await;
    assert_eq!(status, StatusCode::OK);
    assert_eq!(org["approval_threshold"], Value::Null);
}
