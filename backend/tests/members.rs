//! Members module: list members, change a member's role, remove a member, leave.
//! Run alone with `cargo test --test members`. Needs Postgres.

mod common;

use axum::{
    Router,
    http::{Method, StatusCode},
};
use common::{api, create_org, get, register, send};
use serde_json::{Value, json};
use sqlx::PgPool;

/// Registers `email` and adds them to `org_id` with `role`, straight in the database
/// (joining through an invitation is covered by `tests/invitations.rs`).
/// Returns their session token and user id.
async fn add_member(
    app: &Router,
    pool: &PgPool,
    org_id: &str,
    email: &str,
    role: &str,
) -> (String, String) {
    let token = register(app, email).await;
    let (_, me) = get(app, "/auth/me", Some(&token)).await;
    let user_id = me["user"]["id"].as_str().unwrap().to_string();
    sqlx::query(
        "INSERT INTO memberships (tenant_id, user_id, role)
         VALUES ($1::uuid, $2::uuid, $3::tenant_role)",
    )
    .bind(org_id)
    .bind(&user_id)
    .bind(role)
    .execute(pool)
    .await
    .unwrap();
    (token, user_id)
}

async fn my_user_id(app: &Router, token: &str) -> String {
    let (_, me) = get(app, "/auth/me", Some(token)).await;
    me["user"]["id"].as_str().unwrap().to_string()
}

async fn change_role(
    app: &Router,
    token: &str,
    org_id: &str,
    user_id: &str,
    role: &str,
) -> (StatusCode, Value) {
    send(
        app,
        Method::PATCH,
        &format!("/orgs/{org_id}/members/{user_id}"),
        Some(token),
        Some(json!({ "role": role })),
    )
    .await
}

async fn remove(app: &Router, token: &str, org_id: &str, user_id: &str) -> StatusCode {
    send(
        app,
        Method::DELETE,
        &format!("/orgs/{org_id}/members/{user_id}"),
        Some(token),
        None,
    )
    .await
    .0
}

async fn role_in(app: &Router, token: &str, org_id: &str, user_id: &str) -> Option<String> {
    let (_, members) = get(app, &format!("/orgs/{org_id}/members"), Some(token)).await;
    members
        .as_array()
        .unwrap()
        .iter()
        .find(|m| m["user_id"] == user_id)
        .map(|m| m["role"].as_str().unwrap().to_string())
}

#[sqlx::test]
async fn admin_changes_a_members_role(pool: PgPool) {
    let app = api(pool.clone());
    let alice = register(&app, "alice@example.org").await;
    let org_id = create_org(&app, &alice, "st-mark-parish").await;
    let (bob, bob_id) = add_member(&app, &pool, &org_id, "bob@example.org", "member").await;

    let (status, member) = change_role(&app, &alice, &org_id, &bob_id, "treasurer").await;
    assert_eq!(status, StatusCode::OK, "{member}");
    assert_eq!(member["role"], "treasurer");
    assert_eq!(member["email"], "bob@example.org");

    // Bob sees his new role straight away.
    let (_, me) = get(&app, "/auth/me", Some(&bob)).await;
    assert_eq!(me["organisations"][0]["role"], "treasurer");

    let (status, _) = change_role(&app, &alice, &org_id, &bob_id, "owner").await;
    assert_eq!(status, StatusCode::UNPROCESSABLE_ENTITY, "no such role");
}

#[sqlx::test]
async fn only_admins_change_roles_or_remove_others(pool: PgPool) {
    let app = api(pool.clone());
    let alice = register(&app, "alice@example.org").await;
    let org_id = create_org(&app, &alice, "st-mark-parish").await;
    let (bob, bob_id) = add_member(&app, &pool, &org_id, "bob@example.org", "treasurer").await;
    let (_, carol_id) = add_member(&app, &pool, &org_id, "carol@example.org", "member").await;

    // A treasurer can't promote someone else, or themselves.
    for user_id in [&carol_id, &bob_id] {
        let (status, _) = change_role(&app, &bob, &org_id, user_id, "admin").await;
        assert_eq!(status, StatusCode::FORBIDDEN);
    }
    assert_eq!(
        remove(&app, &bob, &org_id, &carol_id).await,
        StatusCode::FORBIDDEN
    );
    assert_eq!(
        role_in(&app, &alice, &org_id, &carol_id).await.as_deref(),
        Some("member")
    );
}

#[sqlx::test]
async fn organisation_always_keeps_an_admin(pool: PgPool) {
    let app = api(pool.clone());
    let alice = register(&app, "alice@example.org").await;
    let alice_id = my_user_id(&app, &alice).await;
    let org_id = create_org(&app, &alice, "st-mark-parish").await;
    let (_, bob_id) = add_member(&app, &pool, &org_id, "bob@example.org", "member").await;

    // Alice is the only admin: she can neither step down nor leave.
    let (status, body) = change_role(&app, &alice, &org_id, &alice_id, "member").await;
    assert_eq!(status, StatusCode::CONFLICT);
    assert!(
        body["error"]
            .as_str()
            .unwrap()
            .contains("at least one admin"),
        "{body}"
    );
    assert_eq!(
        remove(&app, &alice, &org_id, &alice_id).await,
        StatusCode::CONFLICT
    );

    // Once Bob is an admin too, she can step down...
    assert_eq!(
        change_role(&app, &alice, &org_id, &bob_id, "admin").await.0,
        StatusCode::OK
    );
    let (status, _) = change_role(&app, &alice, &org_id, &alice_id, "secretary").await;
    assert_eq!(status, StatusCode::OK);

    // ...and as a secretary she can no longer manage members.
    let (status, _) = change_role(&app, &alice, &org_id, &bob_id, "member").await;
    assert_eq!(status, StatusCode::FORBIDDEN);
}

#[sqlx::test]
async fn members_can_leave(pool: PgPool) {
    let app = api(pool.clone());
    let alice = register(&app, "alice@example.org").await;
    let org_id = create_org(&app, &alice, "st-mark-parish").await;
    let (bob, bob_id) = add_member(&app, &pool, &org_id, "bob@example.org", "member").await;

    assert_eq!(
        remove(&app, &bob, &org_id, &bob_id).await,
        StatusCode::NO_CONTENT
    );

    let (_, me) = get(&app, "/auth/me", Some(&bob)).await;
    assert_eq!(me["organisations"], json!([]));
    let (status, _) = get(&app, &format!("/orgs/{org_id}"), Some(&bob)).await;
    assert_eq!(status, StatusCode::NOT_FOUND, "no longer a member");
}

#[sqlx::test]
async fn admin_removes_a_member(pool: PgPool) {
    let app = api(pool.clone());
    let alice = register(&app, "alice@example.org").await;
    let org_id = create_org(&app, &alice, "st-mark-parish").await;
    let (bob, bob_id) = add_member(&app, &pool, &org_id, "bob@example.org", "treasurer").await;

    assert_eq!(
        remove(&app, &alice, &org_id, &bob_id).await,
        StatusCode::NO_CONTENT
    );
    assert_eq!(role_in(&app, &alice, &org_id, &bob_id).await, None);
    let (status, _) = get(&app, &format!("/orgs/{org_id}"), Some(&bob)).await;
    assert_eq!(status, StatusCode::NOT_FOUND);

    // Gone already, or never a valid id: 404.
    assert_eq!(
        remove(&app, &alice, &org_id, &bob_id).await,
        StatusCode::NOT_FOUND
    );
    assert_eq!(
        remove(&app, &alice, &org_id, "not-a-uuid").await,
        StatusCode::NOT_FOUND
    );
    let (status, _) = change_role(&app, &alice, &org_id, &bob_id, "admin").await;
    assert_eq!(status, StatusCode::NOT_FOUND);
}

#[sqlx::test]
async fn admins_cannot_touch_other_organisations_members(pool: PgPool) {
    let app = api(pool);
    let alice = register(&app, "alice@example.org").await;
    let alice_id = my_user_id(&app, &alice).await;
    let parish = create_org(&app, &alice, "st-mark-parish").await;

    // Zara is admin of her own organisation and uses its URL with Alice's id.
    let zara = register(&app, "zara@example.org").await;
    let charity = create_org(&app, &zara, "zara-charity").await;
    let (status, _) = change_role(&app, &zara, &charity, &alice_id, "member").await;
    assert_eq!(status, StatusCode::NOT_FOUND);
    assert_eq!(
        remove(&app, &zara, &charity, &alice_id).await,
        StatusCode::NOT_FOUND
    );
    // And she can't use the parish's URL, because she isn't a member there.
    assert_eq!(
        remove(&app, &zara, &parish, &alice_id).await,
        StatusCode::NOT_FOUND
    );

    assert_eq!(
        role_in(&app, &alice, &parish, &alice_id).await.as_deref(),
        Some("admin")
    );
}
