//! Funders module: list, add, view, edit, archive.
//! Run alone with `cargo test --test funders`. Needs Postgres.

mod common;

use axum::{
    Router,
    http::{Method, StatusCode},
};
use common::{add_member, api, create_org, get, post, register, send};
use serde_json::{Value, json};
use sqlx::PgPool;

async fn add_funder(app: &Router, token: &str, org_id: &str, body: Value) -> (StatusCode, Value) {
    post(
        app,
        &format!("/orgs/{org_id}/funders"),
        Some(token),
        Some(body),
    )
    .await
}

async fn update_funder(
    app: &Router,
    token: &str,
    org_id: &str,
    id: &str,
    body: Value,
) -> (StatusCode, Value) {
    send(
        app,
        Method::PATCH,
        &format!("/orgs/{org_id}/funders/{id}"),
        Some(token),
        Some(body),
    )
    .await
}

fn names(funders: &Value) -> Vec<&str> {
    funders
        .as_array()
        .unwrap()
        .iter()
        .map(|f| f["name"].as_str().unwrap())
        .collect()
}

#[sqlx::test]
async fn every_organisation_starts_with_own_funds(pool: PgPool) {
    let app = api(pool);
    let alice = register(&app, "alice@example.org").await;
    let org_id = create_org(&app, &alice, "st-mark-parish").await;

    let (status, funders) = get(&app, &format!("/orgs/{org_id}/funders"), Some(&alice)).await;
    assert_eq!(status, StatusCode::OK, "{funders}");
    assert_eq!(funders.as_array().unwrap().len(), 1);
    assert_eq!(funders[0]["name"], "Own funds");
    assert_eq!(funders[0]["kind"], "internal");
}

#[sqlx::test]
async fn treasurer_adds_and_edits_funders(pool: PgPool) {
    let app = api(pool.clone());
    let alice = register(&app, "alice@example.org").await;
    let org_id = create_org(&app, &alice, "st-mark-parish").await;
    let (tess, _) = add_member(&app, &pool, &org_id, "tess@example.org", "treasurer").await;

    let body = json!({
        "name": "  Wanjiru Family Foundation ",
        "kind": "organisation",
        "email": "Grants@Wanjiru.org",
        "phone": "+254 712 345 678",
        "notes": "Annual school-fees grant"
    });
    let (status, funder) = add_funder(&app, &tess, &org_id, body).await;
    assert_eq!(status, StatusCode::CREATED, "{funder}");
    assert_eq!(funder["name"], "Wanjiru Family Foundation", "trimmed");
    assert_eq!(funder["email"], "grants@wanjiru.org", "lowercased");
    assert_eq!(funder["archived"], false);
    let id = funder["id"].as_str().unwrap();

    // Only what's sent changes; `null` clears an optional field.
    let (status, funder) = update_funder(
        &app,
        &tess,
        &org_id,
        id,
        json!({ "email": null, "notes": "Grant renewed for 2027" }),
    )
    .await;
    assert_eq!(status, StatusCode::OK, "{funder}");
    assert_eq!(funder["email"], Value::Null);
    assert_eq!(funder["notes"], "Grant renewed for 2027");
    assert_eq!(funder["phone"], "+254 712 345 678", "left out, so kept");
    assert_eq!(funder["name"], "Wanjiru Family Foundation");

    let (_, fetched) = get(&app, &format!("/orgs/{org_id}/funders/{id}"), Some(&tess)).await;
    assert_eq!(fetched, funder);

    // Listed by name, case-insensitively.
    add_funder(
        &app,
        &tess,
        &org_id,
        json!({ "name": "county government of Nakuru", "kind": "government" }),
    )
    .await;
    let (_, funders) = get(&app, &format!("/orgs/{org_id}/funders"), Some(&alice)).await;
    assert_eq!(
        names(&funders),
        [
            "county government of Nakuru",
            "Own funds",
            "Wanjiru Family Foundation"
        ]
    );
}

#[sqlx::test]
async fn funder_input_is_validated(pool: PgPool) {
    let app = api(pool);
    let alice = register(&app, "alice@example.org").await;
    let org_id = create_org(&app, &alice, "st-mark-parish").await;

    for (body, expected) in [
        (
            json!({ "name": "", "kind": "individual" }),
            StatusCode::BAD_REQUEST,
        ),
        (
            json!({ "name": "Jane", "kind": "individual", "email": "jane" }),
            StatusCode::BAD_REQUEST,
        ),
        (
            json!({ "name": "Jane", "kind": "individual", "phone": "call me" }),
            StatusCode::BAD_REQUEST,
        ),
        (
            json!({ "name": "Jane", "kind": "individual", "notes": "x".repeat(2001) }),
            StatusCode::BAD_REQUEST,
        ),
        (
            json!({ "name": "Jane", "kind": "donor" }),
            StatusCode::UNPROCESSABLE_ENTITY,
        ),
        (json!({ "name": "Jane" }), StatusCode::UNPROCESSABLE_ENTITY),
    ] {
        let (status, _) = add_funder(&app, &alice, &org_id, body.clone()).await;
        assert_eq!(status, expected, "{body}");
    }
    // Blank optional fields are simply left empty.
    let body = json!({ "name": "Jane", "kind": "individual", "email": " ", "phone": "" });
    let (status, funder) = add_funder(&app, &alice, &org_id, body).await;
    assert_eq!(status, StatusCode::CREATED);
    assert_eq!(funder["email"], Value::Null);
    assert_eq!(funder["phone"], Value::Null);
}

#[sqlx::test]
async fn funders_are_archived_not_deleted(pool: PgPool) {
    let app = api(pool);
    let alice = register(&app, "alice@example.org").await;
    let org_id = create_org(&app, &alice, "st-mark-parish").await;
    let (_, funder) = add_funder(
        &app,
        &alice,
        &org_id,
        json!({ "name": "Old Donor", "kind": "individual" }),
    )
    .await;
    let id = funder["id"].as_str().unwrap();

    let (status, funder) =
        update_funder(&app, &alice, &org_id, id, json!({ "archived": true })).await;
    assert_eq!(status, StatusCode::OK);
    assert_eq!(funder["archived"], true);

    let (_, active) = get(&app, &format!("/orgs/{org_id}/funders"), Some(&alice)).await;
    assert_eq!(names(&active), ["Own funds"]);
    let (_, all) = get(
        &app,
        &format!("/orgs/{org_id}/funders?include_archived=true"),
        Some(&alice),
    )
    .await;
    assert_eq!(names(&all), ["Old Donor", "Own funds"]);

    let (_, funder) = update_funder(&app, &alice, &org_id, id, json!({ "archived": false })).await;
    assert_eq!(funder["archived"], false);

    // There is no delete.
    let (status, _) = send(
        &app,
        Method::DELETE,
        &format!("/orgs/{org_id}/funders/{id}"),
        Some(&alice),
        None,
    )
    .await;
    assert_eq!(status, StatusCode::METHOD_NOT_ALLOWED);
}

#[sqlx::test]
async fn who_can_see_and_manage_funders(pool: PgPool) {
    let app = api(pool.clone());
    let alice = register(&app, "alice@example.org").await;
    let org_id = create_org(&app, &alice, "st-mark-parish").await;
    let (secretary, _) = add_member(&app, &pool, &org_id, "sam@example.org", "secretary").await;
    let (member, _) = add_member(&app, &pool, &org_id, "mo@example.org", "member").await;
    let outsider = register(&app, "zara@example.org").await;
    let (_, funders) = get(&app, &format!("/orgs/{org_id}/funders"), Some(&alice)).await;
    let own_funds = funders[0]["id"].as_str().unwrap();
    let list = format!("/orgs/{org_id}/funders");
    let one = format!("{list}/{own_funds}");

    // Secretaries can read the books, so they see funders; they can't change them.
    assert_eq!(get(&app, &list, Some(&secretary)).await.0, StatusCode::OK);
    assert_eq!(get(&app, &one, Some(&secretary)).await.0, StatusCode::OK);
    let new = json!({ "name": "Jane", "kind": "individual" });
    assert_eq!(
        add_funder(&app, &secretary, &org_id, new.clone()).await.0,
        StatusCode::FORBIDDEN
    );
    assert_eq!(
        update_funder(
            &app,
            &secretary,
            &org_id,
            own_funds,
            json!({ "name": "Mine" })
        )
        .await
        .0,
        StatusCode::FORBIDDEN
    );

    assert_eq!(
        get(&app, &list, Some(&member)).await.0,
        StatusCode::FORBIDDEN
    );
    assert_eq!(
        get(&app, &list, Some(&outsider)).await.0,
        StatusCode::NOT_FOUND
    );
}

#[sqlx::test]
async fn funders_are_private_to_their_organisation(pool: PgPool) {
    let app = api(pool);
    let alice = register(&app, "alice@example.org").await;
    let parish = create_org(&app, &alice, "st-mark-parish").await;
    let (_, funder) = add_funder(
        &app,
        &alice,
        &parish,
        json!({ "name": "Parish Donor", "kind": "individual" }),
    )
    .await;
    let id = funder["id"].as_str().unwrap();

    let zara = register(&app, "zara@example.org").await;
    let charity = create_org(&app, &zara, "zara-charity").await;
    assert_eq!(
        get(&app, &format!("/orgs/{charity}/funders/{id}"), Some(&zara))
            .await
            .0,
        StatusCode::NOT_FOUND
    );
    assert_eq!(
        update_funder(&app, &zara, &charity, id, json!({ "name": "Stolen" }))
            .await
            .0,
        StatusCode::NOT_FOUND
    );
    let (_, theirs) = get(&app, &format!("/orgs/{charity}/funders"), Some(&zara)).await;
    assert_eq!(names(&theirs), ["Own funds"]);
}

#[sqlx::test]
async fn funder_changes_are_audited(pool: PgPool) {
    let app = api(pool);
    let alice = register(&app, "alice@example.org").await;
    let org_id = create_org(&app, &alice, "st-mark-parish").await;
    let (_, funder) = add_funder(
        &app,
        &alice,
        &org_id,
        json!({ "name": "Jane", "kind": "individual", "phone": "0712345678" }),
    )
    .await;
    let id = funder["id"].as_str().unwrap();
    update_funder(
        &app,
        &alice,
        &org_id,
        id,
        json!({ "name": "Jane Wambui", "phone": "0712345678", "archived": true }),
    )
    .await;
    update_funder(&app, &alice, &org_id, id, json!({ "name": "Jane Wambui" })).await; // no change

    let (_, entries) = get(
        &app,
        &format!("/orgs/{org_id}/audit-log?limit=2"),
        Some(&alice),
    )
    .await;
    assert_eq!(entries[0]["action"], "funder_updated");
    assert_eq!(
        entries[0]["details"]["changes"],
        json!({ "name": { "from": "Jane", "to": "Jane Wambui" }, "archived": { "from": false, "to": true } })
    );
    assert_eq!(entries[1]["action"], "funder_created");
    assert_eq!(entries[1]["details"]["name"], "Jane");
}
