//! Audit log: what gets recorded, who can read it, paging.
//! Run alone with `cargo test --test audit_log`. Needs Postgres.

mod common;

use axum::{
    Router,
    http::{Method, StatusCode},
};
use common::{
    add_member, api, api_with_state, create_org, get, post, register, send, token_in,
    wait_for_email,
};
use serde_json::{Value, json};
use sqlx::PgPool;

async fn audit_log(app: &Router, token: &str, org_id: &str, query: &str) -> (StatusCode, Value) {
    get(
        app,
        &format!("/orgs/{org_id}/audit-log{query}"),
        Some(token),
    )
    .await
}

/// Just the `action` of each entry, newest first.
fn actions(entries: &Value) -> Vec<&str> {
    entries
        .as_array()
        .unwrap()
        .iter()
        .map(|e| e["action"].as_str().unwrap())
        .collect()
}

#[sqlx::test]
async fn records_who_did_what(pool: PgPool) {
    let (app, state) = api_with_state(pool);
    let alice = register(&app, "alice@example.org").await;
    let org_id = create_org(&app, &alice, "st-mark-parish").await;

    // Invite Tess as treasurer; she accepts.
    let body = json!({ "email": "tess@example.org", "role": "treasurer" });
    let (status, _) = post(
        &app,
        &format!("/orgs/{org_id}/invitations"),
        Some(&alice),
        Some(body),
    )
    .await;
    assert_eq!(status, StatusCode::CREATED);
    let link = token_in(&wait_for_email(&state, 1).await.body);
    let tess = register(&app, "tess@example.org").await;
    let (status, _) = post(
        &app,
        "/invitations/accept",
        Some(&tess),
        Some(json!({ "token": link })),
    )
    .await;
    assert_eq!(status, StatusCode::OK);
    let (_, me) = get(&app, "/auth/me", Some(&tess)).await;
    let tess_id = me["user"]["id"].as_str().unwrap().to_string();

    // Settings and role changes.
    let threshold = json!({ "threshold": 5_000_000 });
    let (status, _) = send(
        &app,
        Method::PUT,
        &format!("/orgs/{org_id}/approval-threshold"),
        Some(&alice),
        Some(threshold),
    )
    .await;
    assert_eq!(status, StatusCode::OK);
    let rename = json!({ "name": "St. Mark Catholic Parish", "kind": "religious" });
    send(
        &app,
        Method::PATCH,
        &format!("/orgs/{org_id}"),
        Some(&alice),
        Some(rename),
    )
    .await;
    let promote = json!({ "role": "admin" });
    send(
        &app,
        Method::PATCH,
        &format!("/orgs/{org_id}/members/{tess_id}"),
        Some(&alice),
        Some(promote),
    )
    .await;
    // Tess leaves.
    let (status, _) = send(
        &app,
        Method::DELETE,
        &format!("/orgs/{org_id}/members/{tess_id}"),
        Some(&tess),
        None,
    )
    .await;
    assert_eq!(status, StatusCode::NO_CONTENT);

    let (status, entries) = audit_log(&app, &alice, &org_id, "").await;
    assert_eq!(status, StatusCode::OK, "{entries}");
    assert_eq!(
        actions(&entries),
        [
            "member_left",
            "member_role_changed",
            "organisation_updated",
            "approval_threshold_changed",
            "invitation_accepted",
            "invitation_sent",
            "organisation_created",
        ]
    );

    let by_action = |action: &str| {
        entries
            .as_array()
            .unwrap()
            .iter()
            .find(|e| e["action"] == action)
            .unwrap()
            .clone()
    };
    let threshold = by_action("approval_threshold_changed");
    assert_eq!(threshold["actor_email"], "alice@example.org");
    assert_eq!(
        threshold["details"],
        json!({ "from": null, "to": 5_000_000, "currency": "KES" })
    );

    // Only the field that changed (the kind was sent but already "religious").
    let updated = by_action("organisation_updated");
    assert_eq!(
        updated["details"],
        json!({ "name": { "from": "Test Org", "to": "St. Mark Catholic Parish" } })
    );

    let role = by_action("member_role_changed");
    assert_eq!(role["details"]["from"], "treasurer");
    assert_eq!(role["details"]["to"], "admin");
    assert_eq!(role["details"]["email"], "tess@example.org");

    let left = by_action("member_left");
    assert_eq!(left["actor_email"], "tess@example.org", "Tess left herself");

    let accepted = by_action("invitation_accepted");
    assert_eq!(accepted["actor_email"], "tess@example.org");
    assert_eq!(accepted["details"]["role"], "treasurer");
}

#[sqlx::test]
async fn nothing_is_logged_when_nothing_changes(pool: PgPool) {
    let app = api(pool.clone());
    let alice = register(&app, "alice@example.org").await;
    let org_id = create_org(&app, &alice, "st-mark-parish").await;
    let (_, bob_id) = add_member(&app, &pool, &org_id, "bob@example.org", "member").await;

    send(
        &app,
        Method::PATCH,
        &format!("/orgs/{org_id}"),
        Some(&alice),
        Some(json!({ "name": "Test Org" })),
    )
    .await;
    send(
        &app,
        Method::PUT,
        &format!("/orgs/{org_id}/approval-threshold"),
        Some(&alice),
        Some(json!({ "threshold": null })),
    )
    .await;
    send(
        &app,
        Method::PATCH,
        &format!("/orgs/{org_id}/members/{bob_id}"),
        Some(&alice),
        Some(json!({ "role": "member" })),
    )
    .await;

    let (_, entries) = audit_log(&app, &alice, &org_id, "").await;
    assert_eq!(actions(&entries), ["organisation_created"]);
}

#[sqlx::test]
async fn failed_changes_leave_no_entry(pool: PgPool) {
    let app = api(pool);
    let alice = register(&app, "alice@example.org").await;
    let alice_id = get(&app, "/auth/me", Some(&alice)).await.1["user"]["id"]
        .as_str()
        .unwrap()
        .to_string();
    let org_id = create_org(&app, &alice, "st-mark-parish").await;

    // Refused: only admin stepping down, and approval with one approver.
    let (status, _) = send(
        &app,
        Method::PATCH,
        &format!("/orgs/{org_id}/members/{alice_id}"),
        Some(&alice),
        Some(json!({ "role": "member" })),
    )
    .await;
    assert_eq!(status, StatusCode::CONFLICT);
    let (status, _) = send(
        &app,
        Method::PUT,
        &format!("/orgs/{org_id}/approval-threshold"),
        Some(&alice),
        Some(json!({ "threshold": 0 })),
    )
    .await;
    assert_eq!(status, StatusCode::CONFLICT);

    let (_, entries) = audit_log(&app, &alice, &org_id, "").await;
    assert_eq!(actions(&entries), ["organisation_created"]);
}

#[sqlx::test]
async fn admins_and_treasurers_can_read_it(pool: PgPool) {
    let app = api(pool.clone());
    let alice = register(&app, "alice@example.org").await;
    let org_id = create_org(&app, &alice, "st-mark-parish").await;
    let (treasurer, _) = add_member(&app, &pool, &org_id, "tess@example.org", "treasurer").await;
    let (secretary, _) = add_member(&app, &pool, &org_id, "sam@example.org", "secretary").await;
    let (member, _) = add_member(&app, &pool, &org_id, "mo@example.org", "member").await;
    let outsider = register(&app, "zara@example.org").await;

    assert_eq!(
        audit_log(&app, &treasurer, &org_id, "").await.0,
        StatusCode::OK
    );
    assert_eq!(
        audit_log(&app, &secretary, &org_id, "").await.0,
        StatusCode::FORBIDDEN
    );
    assert_eq!(
        audit_log(&app, &member, &org_id, "").await.0,
        StatusCode::FORBIDDEN
    );
    assert_eq!(
        audit_log(&app, &outsider, &org_id, "").await.0,
        StatusCode::NOT_FOUND
    );

    // A bad query string gets a JSON error like everything else.
    let (status, body) = audit_log(&app, &alice, &org_id, "?limit=lots").await;
    assert_eq!(status, StatusCode::BAD_REQUEST);
    assert!(body["error"].is_string(), "{body}");
}

#[sqlx::test]
async fn pages_through_older_entries(pool: PgPool) {
    let app = api(pool);
    let alice = register(&app, "alice@example.org").await;
    let org_id = create_org(&app, &alice, "st-mark-parish").await;
    for n in 1..=4 {
        let rename = json!({ "name": format!("Name {n}") });
        send(
            &app,
            Method::PATCH,
            &format!("/orgs/{org_id}"),
            Some(&alice),
            Some(rename),
        )
        .await;
    }
    // 5 entries: created, then 4 renames.

    let (_, page1) = audit_log(&app, &alice, &org_id, "?limit=2").await;
    assert_eq!(page1.as_array().unwrap().len(), 2);
    assert_eq!(page1[0]["details"]["name"]["to"], "Name 4", "newest first");

    let last = page1[1]["id"].as_i64().unwrap();
    let (_, page2) = audit_log(&app, &alice, &org_id, &format!("?limit=2&before={last}")).await;
    assert_eq!(page2[0]["details"]["name"]["to"], "Name 2");

    let last = page2[1]["id"].as_i64().unwrap();
    let (_, page3) = audit_log(&app, &alice, &org_id, &format!("?limit=2&before={last}")).await;
    assert_eq!(actions(&page3), ["organisation_created"]);

    let last = page3[0]["id"].as_i64().unwrap();
    let (_, page4) = audit_log(&app, &alice, &org_id, &format!("?before={last}")).await;
    assert_eq!(page4, json!([]), "reached the start");
}

#[sqlx::test]
async fn each_organisation_sees_only_its_own_log(pool: PgPool) {
    let app = api(pool);
    let alice = register(&app, "alice@example.org").await;
    let parish = create_org(&app, &alice, "st-mark-parish").await;
    send(
        &app,
        Method::PATCH,
        &format!("/orgs/{parish}"),
        Some(&alice),
        Some(json!({ "name": "Secret rename" })),
    )
    .await;

    let zara = register(&app, "zara@example.org").await;
    let charity = create_org(&app, &zara, "zara-charity").await;
    let (_, entries) = audit_log(&app, &zara, &charity, "").await;
    assert_eq!(actions(&entries), ["organisation_created"]);
    assert!(!entries.to_string().contains("Secret rename"));
}
