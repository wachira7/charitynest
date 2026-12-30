//! Platform module: CharityNest staff. Stats, organisations, suspensions, staff
//! management, the platform audit log and the `make-super-admin` command.
//! Run alone with `cargo test --test platform`. Needs Postgres.

mod common;

use axum::{
    Router,
    http::{Method, StatusCode},
};
use charitynest_api::{routes::platform::make_super_admin, state::AppState};
use common::{api_with_state, create_org, get, post, register, send, wait_for_email};
use serde_json::{Value, json};
use sqlx::PgPool;

/// Wanja (super admin), Paul (platform admin) and Alice, an ordinary user who runs
/// "Test Org" (slug `st-mark-parish`).
struct Platform {
    app: Router,
    state: AppState,
    pool: PgPool,
    wanja: String,
    paul: String,
    alice: String,
    org_id: String,
}

async fn setup(pool: PgPool) -> Platform {
    let (app, state) = api_with_state(pool.clone());
    let wanja = register(&app, "wanja@charitynest.org").await;
    make_super_admin(&pool, "wanja@charitynest.org")
        .await
        .unwrap();
    let paul = register(&app, "paul@charitynest.org").await;
    let (status, body) = post(
        &app,
        "/platform/staff",
        Some(&wanja),
        Some(json!({ "email": "paul@charitynest.org" })),
    )
    .await;
    assert_eq!(status, StatusCode::CREATED, "{body}");
    let alice = register(&app, "alice@example.org").await;
    let org_id = create_org(&app, &alice, "st-mark-parish").await;
    Platform {
        app,
        state,
        pool,
        wanja,
        paul,
        alice,
        org_id,
    }
}

impl Platform {
    async fn get(&self, token: &str, uri: &str) -> (StatusCode, Value) {
        get(&self.app, uri, Some(token)).await
    }

    async fn post(&self, token: &str, uri: &str, body: Value) -> (StatusCode, Value) {
        post(&self.app, uri, Some(token), Some(body)).await
    }

    async fn suspend(&self, token: &str, reason: &str) -> (StatusCode, Value) {
        let uri = format!("/platform/orgs/{}/suspend", self.org_id);
        self.post(token, &uri, json!({ "reason": reason })).await
    }

    async fn restore(&self, token: &str) -> (StatusCode, Value) {
        let uri = format!("/platform/orgs/{}/restore", self.org_id);
        self.post(token, &uri, json!({})).await
    }
}

#[sqlx::test]
async fn only_staff_can_use_the_platform_routes(pool: PgPool) {
    let p = setup(pool).await;
    let org = format!("/platform/orgs/{}", p.org_id);
    for uri in [
        "/platform/stats",
        "/platform/orgs",
        org.as_str(),
        "/platform/staff",
        "/platform/audit-log",
    ] {
        assert_eq!(
            get(&p.app, uri, None).await.0,
            StatusCode::UNAUTHORIZED,
            "{uri}"
        );
        assert_eq!(p.get(&p.alice, uri).await.0, StatusCode::FORBIDDEN, "{uri}");
        assert_eq!(p.get(&p.paul, uri).await.0, StatusCode::OK, "{uri}");
        assert_eq!(p.get(&p.wanja, uri).await.0, StatusCode::OK, "{uri}");
    }
    // An organisation admin can't suspend anything, not even their own.
    assert_eq!(p.suspend(&p.alice, "x").await.0, StatusCode::FORBIDDEN);
}

#[sqlx::test]
async fn stats_are_counts_not_money(pool: PgPool) {
    let p = setup(pool).await;
    create_org(&p.app, &p.alice, "nakuru-chama").await;
    let body = json!({ "direction": "income", "amount": 7_000_000, "occurred_on": "2026-12-20", "method": "bank", "description": "Grant" });
    let uri = format!("/orgs/{}/transactions", p.org_id);
    assert_eq!(p.post(&p.alice, &uri, body).await.0, StatusCode::CREATED);
    p.suspend(&p.paul, "Under review").await;

    let (_, stats) = p.get(&p.paul, "/platform/stats").await;
    assert_eq!(
        stats,
        json!({
            "organisations": { "total": 2, "active": 1, "suspended": 1, "new_last_30_days": 2 },
            "by_kind": [{ "kind": "religious", "count": 2 }],
            "users": { "total": 3, "new_last_30_days": 3 },
            "transactions_last_30_days": 1,
        })
    );
}

#[sqlx::test]
async fn organisations_are_listed_searched_and_paged(pool: PgPool) {
    let p = setup(pool).await;
    let chama = create_org(&p.app, &p.alice, "nakuru-chama").await;
    let school = create_org(&p.app, &p.alice, "hope-school").await;
    p.suspend(&p.paul, "Under review").await; // st-mark-parish

    let slugs = |list: &Value| -> Vec<String> {
        list.as_array()
            .unwrap()
            .iter()
            .map(|o| o["slug"].as_str().unwrap().to_string())
            .collect()
    };

    let (_, all) = p.get(&p.paul, "/platform/orgs").await;
    assert_eq!(
        slugs(&all),
        ["hope-school", "nakuru-chama", "st-mark-parish"],
        "newest first"
    );
    assert_eq!(all[0]["members"], 1);
    assert_eq!(all[2]["suspension_reason"], "Under review");

    let (_, found) = p.get(&p.paul, "/platform/orgs?q=CHAMA").await;
    assert_eq!(slugs(&found), ["nakuru-chama"]);
    // `%` is searched for literally, not as "anything".
    let (_, none) = p.get(&p.paul, "/platform/orgs?q=%25").await;
    assert_eq!(slugs(&none), Vec::<String>::new());

    let (_, suspended) = p.get(&p.paul, "/platform/orgs?status=suspended").await;
    assert_eq!(slugs(&suspended), ["st-mark-parish"]);
    let (_, active) = p.get(&p.paul, "/platform/orgs?status=active").await;
    assert_eq!(slugs(&active), ["hope-school", "nakuru-chama"]);

    let (_, page1) = p.get(&p.paul, "/platform/orgs?limit=2").await;
    assert_eq!(page1[1]["id"], chama.as_str());
    let (_, page2) = p
        .get(&p.paul, &format!("/platform/orgs?limit=2&before={chama}"))
        .await;
    assert_eq!(slugs(&page2), ["st-mark-parish"]);
    let _ = school;

    let (status, _) = p.get(&p.paul, "/platform/orgs?status=closed").await;
    assert_eq!(status, StatusCode::BAD_REQUEST);
}

#[sqlx::test]
async fn organisation_detail_shows_admins_and_activity(pool: PgPool) {
    let p = setup(pool).await;
    let uri = format!("/platform/orgs/{}", p.org_id);
    let (status, org) = p.get(&p.paul, &uri).await;
    assert_eq!(status, StatusCode::OK, "{org}");
    assert_eq!(org["slug"], "st-mark-parish");
    assert_eq!(org["admins"][0]["email"], "alice@example.org");
    assert_eq!(org["transactions"], 0);
    assert!(org["last_activity_at"].is_string(), "organisation_created");
    // Counts only: nothing about money.
    assert!(org.get("income").is_none() && org.get("balance").is_none());

    let missing = "/platform/orgs/00000000-0000-0000-0000-000000000000";
    assert_eq!(p.get(&p.paul, missing).await.0, StatusCode::NOT_FOUND);
    assert_eq!(
        p.get(&p.paul, "/platform/orgs/nope").await.0,
        StatusCode::NOT_FOUND
    );
}

#[sqlx::test]
async fn suspending_closes_an_organisation_until_restored(pool: PgPool) {
    let p = setup(pool).await;
    let org_uri = format!("/orgs/{}", p.org_id);

    assert_eq!(p.suspend(&p.paul, "  ").await.0, StatusCode::BAD_REQUEST);
    let (status, org) = p
        .suspend(&p.paul, "Reported for misleading fundraising")
        .await;
    assert_eq!(status, StatusCode::OK, "{org}");
    assert!(org["suspended_at"].is_string());
    assert_eq!(p.suspend(&p.paul, "again").await.0, StatusCode::CONFLICT);

    // Members are shut out and told why.
    let (status, body) = p.get(&p.alice, &org_uri).await;
    assert_eq!(status, StatusCode::FORBIDDEN);
    assert_eq!(
        body["error"],
        "Test Org is suspended: Reported for misleading fundraising. Contact CharityNest support"
    );
    let (_, me) = p.get(&p.alice, "/auth/me").await;
    assert_eq!(me["organisations"][0]["suspended"], true);

    // Its admins are emailed.
    let email = wait_for_email(&p.state, 1).await;
    assert_eq!(email.to, "alice@example.org");
    assert_eq!(email.subject, "Test Org has been suspended on CharityNest");
    assert!(
        email
            .body
            .contains("Reason: Reported for misleading fundraising")
    );

    let (status, org) = p.restore(&p.wanja).await;
    assert_eq!(status, StatusCode::OK, "{org}");
    assert_eq!(org["suspended_at"], Value::Null);
    assert_eq!(org["suspension_reason"], Value::Null);
    assert_eq!(p.restore(&p.wanja).await.0, StatusCode::CONFLICT);
    assert_eq!(p.get(&p.alice, &org_uri).await.0, StatusCode::OK);
    let email = wait_for_email(&p.state, 2).await;
    assert_eq!(email.subject, "Test Org is active again on CharityNest");

    // Both are in the organisation's own audit log, with who did them.
    let (_, log) = p.get(&p.alice, &format!("{org_uri}/audit-log")).await;
    assert_eq!(log[0]["action"], "organisation_restored");
    assert_eq!(log[0]["actor_email"], "wanja@charitynest.org");
    assert_eq!(log[1]["action"], "organisation_suspended");
    assert_eq!(
        log[1]["details"]["reason"],
        "Reported for misleading fundraising"
    );

    let missing = "/platform/orgs/00000000-0000-0000-0000-000000000000/suspend";
    let (status, _) = p.post(&p.paul, missing, json!({ "reason": "x" })).await;
    assert_eq!(status, StatusCode::NOT_FOUND);
}

#[sqlx::test]
async fn only_the_super_admin_manages_staff(pool: PgPool) {
    let p = setup(pool).await;
    let sue = register(&p.app, "sue@charitynest.org").await;

    // Platform admins can't add or remove staff.
    let (status, _) = p
        .post(
            &p.paul,
            "/platform/staff",
            json!({ "email": "sue@charitynest.org" }),
        )
        .await;
    assert_eq!(status, StatusCode::FORBIDDEN);

    let (_, staff) = p.get(&p.paul, "/platform/staff").await;
    let emails: Vec<&str> = staff
        .as_array()
        .unwrap()
        .iter()
        .map(|s| s["email"].as_str().unwrap())
        .collect();
    assert_eq!(emails, ["wanja@charitynest.org", "paul@charitynest.org"]);

    for (email, expected) in [
        ("SUE@charitynest.org", StatusCode::CREATED),
        ("sue@charitynest.org", StatusCode::CONFLICT),
        ("nobody@charitynest.org", StatusCode::BAD_REQUEST),
        ("not-an-email", StatusCode::BAD_REQUEST),
    ] {
        let (status, body) = p
            .post(&p.wanja, "/platform/staff", json!({ "email": email }))
            .await;
        assert_eq!(status, expected, "{email}: {body}");
    }
    assert_eq!(p.get(&sue, "/platform/stats").await.0, StatusCode::OK);

    // Removing takes effect at once, on the session she already has.
    let (_, me) = p.get(&sue, "/auth/me").await;
    let sue_id = me["user"]["id"].as_str().unwrap();
    let uri = format!("/platform/staff/{sue_id}");
    let (status, _) = send(&p.app, Method::DELETE, &uri, Some(&p.wanja), None).await;
    assert_eq!(status, StatusCode::NO_CONTENT);
    assert_eq!(
        p.get(&sue, "/platform/stats").await.0,
        StatusCode::FORBIDDEN
    );
    let (status, _) = send(&p.app, Method::DELETE, &uri, Some(&p.wanja), None).await;
    assert_eq!(status, StatusCode::NOT_FOUND, "no longer staff");

    // The super admin can't be removed through the API, even by themselves.
    let (_, me) = p.get(&p.wanja, "/auth/me").await;
    let uri = format!("/platform/staff/{}", me["user"]["id"].as_str().unwrap());
    let (status, _) = send(&p.app, Method::DELETE, &uri, Some(&p.wanja), None).await;
    assert_eq!(status, StatusCode::CONFLICT);
}

#[sqlx::test]
async fn the_platform_log_shows_what_staff_did(pool: PgPool) {
    let p = setup(pool).await;
    p.suspend(&p.paul, "Under review").await;
    p.restore(&p.paul).await;

    let (_, log) = p.get(&p.paul, "/platform/audit-log").await;
    let actions: Vec<&str> = log
        .as_array()
        .unwrap()
        .iter()
        .map(|e| e["action"].as_str().unwrap())
        .collect();
    // Newest first. The organisation's own activity (organisation_created) isn't here.
    assert_eq!(
        actions,
        [
            "organisation_restored",
            "organisation_suspended",
            "staff_added", // Paul, by Wanja
            "staff_added", // Wanja, from the command line
        ]
    );
    assert_eq!(log[0]["organisation_name"], "Test Org");
    assert_eq!(log[2]["organisation_id"], Value::Null);
    assert_eq!(log[2]["details"]["email"], "paul@charitynest.org");
    assert_eq!(log[3]["details"]["via"], "command line");

    let (_, older) = p
        .get(
            &p.paul,
            &format!("/platform/audit-log?before={}", log[1]["id"]),
        )
        .await;
    assert_eq!(older.as_array().unwrap().len(), 2);
}

#[sqlx::test]
async fn make_super_admin_needs_an_existing_account(pool: PgPool) {
    let p = setup(pool).await;
    assert!(
        make_super_admin(&p.pool, "ghost@example.org")
            .await
            .is_err()
    );

    assert!(
        make_super_admin(&p.pool, " Alice@Example.org ")
            .await
            .is_ok()
    );
    let (_, me) = p.get(&p.alice, "/auth/me").await;
    assert_eq!(me["user"]["platform_role"], "super_admin");
}
