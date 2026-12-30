//! Invitations module: inviting, listing and cancelling (admins), then previewing and
//! accepting (the invitee).
//! Run alone with `cargo test --test invitations`. Needs Postgres.

mod common;

use axum::{
    Router,
    http::{Method, StatusCode},
};
use charitynest_api::state::AppState;
use common::{
    api, api_with_state, create_org, get, post, register, send, token_in, wait_for_email,
};
use serde_json::{Value, json};
use sqlx::PgPool;

async fn invite(
    app: &Router,
    token: &str,
    org_id: &str,
    email: &str,
    role: &str,
) -> (StatusCode, Value) {
    post(
        app,
        &format!("/orgs/{org_id}/invitations"),
        Some(token),
        Some(json!({ "email": email, "role": role })),
    )
    .await
}

async fn preview(app: &Router, invite_token: &str) -> (StatusCode, Value) {
    post(
        app,
        "/invitations/preview",
        None,
        Some(json!({ "token": invite_token })),
    )
    .await
}

async fn accept(app: &Router, session: &str, invite_token: &str) -> (StatusCode, Value) {
    post(
        app,
        "/invitations/accept",
        Some(session),
        Some(json!({ "token": invite_token })),
    )
    .await
}

/// Invites `email` and returns the token from the emailed link (the `n`th email sent).
async fn invite_and_get_link(
    app: &Router,
    state: &AppState,
    admin: &str,
    org_id: &str,
    email: &str,
    role: &str,
    n: usize,
) -> String {
    let (status, body) = invite(app, admin, org_id, email, role).await;
    assert_eq!(status, StatusCode::CREATED, "{body}");
    let sent = wait_for_email(state, n).await;
    assert_eq!(sent.to, email);
    token_in(&sent.body)
}

#[sqlx::test]
async fn full_invitation_flow(pool: PgPool) {
    let (app, state) = api_with_state(pool);
    let alice = register(&app, "alice@example.org").await;
    let org_id = create_org(&app, &alice, "st-mark-parish").await;

    let (status, invitation) = invite(&app, &alice, &org_id, "Bob@Example.org", "treasurer").await;
    assert_eq!(status, StatusCode::CREATED, "{invitation}");
    assert_eq!(invitation["email"], "bob@example.org", "stored lowercased");
    assert_eq!(invitation["role"], "treasurer");
    assert_eq!(invitation["invited_by"], "Test User");
    assert_eq!(invitation["expired"], false);

    let email = wait_for_email(&state, 1).await;
    assert_eq!(email.to, "bob@example.org");
    assert!(
        email.body.contains("http://app.test/accept-invite?token="),
        "{}",
        email.body
    );
    assert!(email.body.contains("as treasurer"), "{}", email.body);
    let link = token_in(&email.body);

    // Admins see it as pending.
    let (_, pending) = get(&app, &format!("/orgs/{org_id}/invitations"), Some(&alice)).await;
    assert_eq!(pending.as_array().unwrap().len(), 1);

    // Anyone with the link can see what it's for, without logging in.
    let (status, offer) = preview(&app, &link).await;
    assert_eq!(status, StatusCode::OK, "{offer}");
    assert_eq!(offer["organisation"], "Test Org");
    assert_eq!(offer["email"], "bob@example.org");
    assert_eq!(offer["role"], "treasurer");

    // Accepting needs a login...
    let (status, _) = accept(&app, "not-a-session", &link).await;
    assert_eq!(status, StatusCode::UNAUTHORIZED);

    // ...with the invited address. Bob registers and accepts.
    let bob = register(&app, "bob@example.org").await;
    let (status, org) = accept(&app, &bob, &link).await;
    assert_eq!(status, StatusCode::OK, "{org}");
    assert_eq!(org["id"], org_id.as_str());
    assert_eq!(org["role"], "treasurer");

    let (_, me) = get(&app, "/auth/me", Some(&bob)).await;
    assert_eq!(me["organisations"][0]["id"], org_id.as_str());
    assert_eq!(me["organisations"][0]["role"], "treasurer");

    let (_, members) = get(&app, &format!("/orgs/{org_id}/members"), Some(&alice)).await;
    assert_eq!(members.as_array().unwrap().len(), 2);

    // The link is used up and no longer pending.
    let (status, _) = accept(&app, &bob, &link).await;
    assert_eq!(status, StatusCode::BAD_REQUEST);
    let (status, _) = preview(&app, &link).await;
    assert_eq!(status, StatusCode::BAD_REQUEST);
    let (_, pending) = get(&app, &format!("/orgs/{org_id}/invitations"), Some(&alice)).await;
    assert_eq!(pending, json!([]));

    // Bob is now a member, so inviting him again is a conflict.
    let (status, _) = invite(&app, &alice, &org_id, "bob@example.org", "member").await;
    assert_eq!(status, StatusCode::CONFLICT);
}

#[sqlx::test]
async fn only_admins_manage_invitations(pool: PgPool) {
    let (app, state) = api_with_state(pool);
    let alice = register(&app, "alice@example.org").await;
    let org_id = create_org(&app, &alice, "st-mark-parish").await;
    for (n, (email, role)) in [
        ("bob@example.org", "treasurer"),
        ("carol@example.org", "secretary"),
    ]
    .into_iter()
    .enumerate()
    {
        let link = invite_and_get_link(&app, &state, &alice, &org_id, email, role, n + 1).await;
        let session = register(&app, email).await;
        assert_eq!(accept(&app, &session, &link).await.0, StatusCode::OK);
    }
    let (_, pending) = invite(&app, &alice, &org_id, "dave@example.org", "member").await;
    let pending_id = pending["id"].as_str().unwrap();

    // A treasurer can't invite, list or cancel.
    let bob = post(
        &app,
        "/auth/login",
        None,
        Some(json!({ "email": "bob@example.org", "password": common::PASSWORD })),
    )
    .await
    .1;
    let bob = bob["token"].as_str().unwrap();
    let base = format!("/orgs/{org_id}/invitations");
    assert_eq!(
        invite(&app, bob, &org_id, "eve@example.org", "member")
            .await
            .0,
        StatusCode::FORBIDDEN
    );
    assert_eq!(get(&app, &base, Some(bob)).await.0, StatusCode::FORBIDDEN);
    let (status, _) = send(
        &app,
        Method::DELETE,
        &format!("{base}/{pending_id}"),
        Some(bob),
        None,
    )
    .await;
    assert_eq!(status, StatusCode::FORBIDDEN);

    // An outsider gets 404, as for any other part of the organisation.
    let mallory = register(&app, "mallory@example.org").await;
    assert_eq!(
        invite(&app, &mallory, &org_id, "eve@example.org", "admin")
            .await
            .0,
        StatusCode::NOT_FOUND
    );
    assert_eq!(
        get(&app, &base, Some(&mallory)).await.0,
        StatusCode::NOT_FOUND
    );
}

#[sqlx::test]
async fn invitation_input_is_validated(pool: PgPool) {
    let app = api(pool);
    let alice = register(&app, "alice@example.org").await;
    let org_id = create_org(&app, &alice, "st-mark-parish").await;

    assert_eq!(
        invite(&app, &alice, &org_id, "not-an-email", "member")
            .await
            .0,
        StatusCode::BAD_REQUEST
    );
    assert_eq!(
        invite(&app, &alice, &org_id, "bob@example.org", "owner")
            .await
            .0,
        StatusCode::UNPROCESSABLE_ENTITY
    );
    // Alice is already a member (the admin).
    assert_eq!(
        invite(&app, &alice, &org_id, "ALICE@example.org", "member")
            .await
            .0,
        StatusCode::CONFLICT
    );
    // Inviting another admin is allowed.
    assert_eq!(
        invite(&app, &alice, &org_id, "bob@example.org", "admin")
            .await
            .0,
        StatusCode::CREATED
    );
}

#[sqlx::test]
async fn inviting_again_replaces_the_old_link(pool: PgPool) {
    let (app, state) = api_with_state(pool);
    let alice = register(&app, "alice@example.org").await;
    let org_id = create_org(&app, &alice, "st-mark-parish").await;

    let first = invite_and_get_link(
        &app,
        &state,
        &alice,
        &org_id,
        "bob@example.org",
        "member",
        1,
    )
    .await;
    let second = invite_and_get_link(
        &app,
        &state,
        &alice,
        &org_id,
        "bob@example.org",
        "secretary",
        2,
    )
    .await;

    let (_, pending) = get(&app, &format!("/orgs/{org_id}/invitations"), Some(&alice)).await;
    assert_eq!(pending.as_array().unwrap().len(), 1);
    assert_eq!(pending[0]["role"], "secretary");

    let bob = register(&app, "bob@example.org").await;
    assert_eq!(accept(&app, &bob, &first).await.0, StatusCode::BAD_REQUEST);
    let (status, org) = accept(&app, &bob, &second).await;
    assert_eq!(status, StatusCode::OK);
    assert_eq!(org["role"], "secretary");
}

#[sqlx::test]
async fn only_the_invited_address_can_accept(pool: PgPool) {
    let (app, state) = api_with_state(pool);
    let alice = register(&app, "alice@example.org").await;
    let org_id = create_org(&app, &alice, "st-mark-parish").await;
    let link = invite_and_get_link(
        &app,
        &state,
        &alice,
        &org_id,
        "bob@example.org",
        "treasurer",
        1,
    )
    .await;

    // The email was forwarded to Carol: she can't use it.
    let carol = register(&app, "carol@example.org").await;
    let (status, body) = accept(&app, &carol, &link).await;
    assert_eq!(status, StatusCode::FORBIDDEN);
    assert!(
        body["error"].as_str().unwrap().contains("bob@example.org"),
        "{body}"
    );
    let (_, me) = get(&app, "/auth/me", Some(&carol)).await;
    assert_eq!(me["organisations"], json!([]));

    // The link still works for Bob.
    let bob = register(&app, "bob@example.org").await;
    assert_eq!(accept(&app, &bob, &link).await.0, StatusCode::OK);
}

#[sqlx::test]
async fn cancelled_and_expired_links_stop_working(pool: PgPool) {
    let (app, state) = api_with_state(pool.clone());
    let alice = register(&app, "alice@example.org").await;
    let org_id = create_org(&app, &alice, "st-mark-parish").await;
    let base = format!("/orgs/{org_id}/invitations");

    // Cancelled.
    let cancelled = invite_and_get_link(
        &app,
        &state,
        &alice,
        &org_id,
        "bob@example.org",
        "member",
        1,
    )
    .await;
    let (_, pending) = get(&app, &base, Some(&alice)).await;
    let id = pending[0]["id"].as_str().unwrap();
    let (status, _) = send(
        &app,
        Method::DELETE,
        &format!("{base}/{id}"),
        Some(&alice),
        None,
    )
    .await;
    assert_eq!(status, StatusCode::NO_CONTENT);
    let (status, _) = send(
        &app,
        Method::DELETE,
        &format!("{base}/{id}"),
        Some(&alice),
        None,
    )
    .await;
    assert_eq!(status, StatusCode::NOT_FOUND, "already cancelled");
    let (status, _) = send(
        &app,
        Method::DELETE,
        &format!("{base}/not-a-uuid"),
        Some(&alice),
        None,
    )
    .await;
    assert_eq!(status, StatusCode::NOT_FOUND);
    let bob = register(&app, "bob@example.org").await;
    assert_eq!(preview(&app, &cancelled).await.0, StatusCode::BAD_REQUEST);
    assert_eq!(
        accept(&app, &bob, &cancelled).await.0,
        StatusCode::BAD_REQUEST
    );

    // Expired: move the expiry into the past, straight in the database.
    let expired = invite_and_get_link(
        &app,
        &state,
        &alice,
        &org_id,
        "bob@example.org",
        "member",
        2,
    )
    .await;
    sqlx::query("UPDATE invitations SET expires_at = now() - interval '1 minute'")
        .execute(&pool)
        .await
        .unwrap();
    let (_, pending) = get(&app, &base, Some(&alice)).await;
    assert_eq!(pending[0]["expired"], true, "admins can see it expired");
    assert_eq!(preview(&app, &expired).await.0, StatusCode::BAD_REQUEST);
    assert_eq!(
        accept(&app, &bob, &expired).await.0,
        StatusCode::BAD_REQUEST
    );

    // Inviting again sends a fresh link that works.
    let fresh = invite_and_get_link(
        &app,
        &state,
        &alice,
        &org_id,
        "bob@example.org",
        "member",
        3,
    )
    .await;
    assert_eq!(accept(&app, &bob, &fresh).await.0, StatusCode::OK);
}

#[sqlx::test]
async fn invitations_are_private_to_their_organisation(pool: PgPool) {
    let app = api(pool);
    let alice = register(&app, "alice@example.org").await;
    let parish = create_org(&app, &alice, "st-mark-parish").await;
    let (_, invitation) = invite(&app, &alice, &parish, "bob@example.org", "member").await;
    let invitation_id = invitation["id"].as_str().unwrap();

    // Zara is admin of a different organisation. Through her own org's URL, Row-Level
    // Security hides the parish's invitations entirely.
    let zara = register(&app, "zara@example.org").await;
    let charity = create_org(&app, &zara, "zara-charity").await;
    let (_, theirs) = get(&app, &format!("/orgs/{charity}/invitations"), Some(&zara)).await;
    assert_eq!(theirs, json!([]));
    let (status, _) = send(
        &app,
        Method::DELETE,
        &format!("/orgs/{charity}/invitations/{invitation_id}"),
        Some(&zara),
        None,
    )
    .await;
    assert_eq!(status, StatusCode::NOT_FOUND);

    let (_, pending) = get(&app, &format!("/orgs/{parish}/invitations"), Some(&alice)).await;
    assert_eq!(pending.as_array().unwrap().len(), 1, "still there");
}

#[sqlx::test]
async fn suspended_organisation_invitations_cannot_be_used(pool: PgPool) {
    let (app, state) = api_with_state(pool.clone());
    let alice = register(&app, "alice@example.org").await;
    let org_id = create_org(&app, &alice, "st-mark-parish").await;
    let link = invite_and_get_link(
        &app,
        &state,
        &alice,
        &org_id,
        "bob@example.org",
        "member",
        1,
    )
    .await;

    sqlx::query(
        "UPDATE tenants SET suspended_at = now(), suspension_reason = 'Under review'
         WHERE id = $1::uuid",
    )
    .bind(&org_id)
    .execute(&pool)
    .await
    .unwrap();

    let bob = register(&app, "bob@example.org").await;
    assert_eq!(preview(&app, &link).await.0, StatusCode::BAD_REQUEST);
    assert_eq!(accept(&app, &bob, &link).await.0, StatusCode::BAD_REQUEST);
}

#[sqlx::test]
async fn organisations_can_only_send_so_many_invitations(pool: PgPool) {
    let app = api(pool.clone());
    let alice = register(&app, "alice@example.org").await;
    let org_id = create_org(&app, &alice, "st-mark-parish").await;

    // Pretend 50 invitations went out in the last hour.
    sqlx::query(
        "INSERT INTO rate_limit_events (kind, subject)
         SELECT 'invitation:org', $1 FROM generate_series(1, 50)",
    )
    .bind(&org_id)
    .execute(&pool)
    .await
    .unwrap();

    let (status, _) = invite(&app, &alice, &org_id, "bob@example.org", "member").await;
    assert_eq!(status, StatusCode::TOO_MANY_REQUESTS);
}
