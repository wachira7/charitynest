//! Anchoring module: sealing finished months and proofs, without a blockchain
//! (that part is in `tests/anchoring_chain.rs`).
//! Run alone with `cargo test --test anchoring`. Needs Postgres.

mod common;

use alloy::primitives::{B256, keccak256};
use axum::{Router, http::StatusCode};
use charitynest_api::{
    anchoring::{merkle, proof_for, seal_finished_months},
    db::begin_tenant_tx,
};
use chrono::{DateTime, Days, Utc};
use common::{add_member, api, create_org, get, post, register, send};
use serde_json::{Value, json};
use sqlx::PgPool;
use uuid::Uuid;

struct Org {
    app: Router,
    pool: PgPool,
    id: String,
    alice: String,
    tess: String,
}

async fn setup(pool: PgPool) -> Org {
    let app = api(pool.clone());
    let alice = register(&app, "alice@example.org").await;
    let id = create_org(&app, &alice, "st-mark-parish").await;
    let (tess, _) = add_member(&app, &pool, &id, "tess@example.org", "treasurer").await;
    Org {
        app,
        pool,
        id,
        alice,
        tess,
    }
}

impl Org {
    async fn income(&self, amount: i64) -> String {
        let body = json!({ "direction": "income", "amount": amount, "occurred_on": "2026-12-20", "method": "bank", "description": "Grant" });
        let uri = format!("/orgs/{}/transactions", self.id);
        let (status, t) = post(&self.app, &uri, Some(&self.tess), Some(body)).await;
        assert_eq!(status, StatusCode::CREATED, "{t}");
        t["id"].as_str().unwrap().to_string()
    }

    /// An approved transaction recorded at a chosen moment.
    async fn income_at(&self, at: &str) -> String {
        let id: Uuid = sqlx::query_scalar(
            "INSERT INTO transactions (tenant_id, direction, amount, currency, occurred_on,
                 method, description, needs_approval, status, recorded_by, created_at)
             SELECT $1::uuid, 'income', 100, 'KES', '2026-11-30', 'cash', 'Offering', false,
                 'approved', user_id, $2::timestamptz
             FROM memberships WHERE tenant_id = $1::uuid AND role = 'admin'
             RETURNING id",
        )
        .bind(&self.id)
        .bind(at.parse::<DateTime<Utc>>().unwrap())
        .fetch_one(&self.pool)
        .await
        .unwrap();
        id.to_string()
    }

    async fn proof(&self, token: &str, transaction: &str) -> (StatusCode, Value) {
        let uri = format!("/orgs/{}/transactions/{transaction}/proof", self.id);
        get(&self.app, &uri, Some(token)).await
    }

    async fn months(&self) -> Vec<(i64, i64)> {
        let uri = format!("/orgs/{}/anchors", self.id);
        let (status, months) = get(&self.app, &uri, Some(&self.alice)).await;
        assert_eq!(status, StatusCode::OK, "{months}");
        let pair = |m: &Value| {
            (
                m["period"].as_i64().unwrap(),
                m["records"].as_i64().unwrap(),
            )
        };
        months.as_array().unwrap().iter().map(pair).collect()
    }

    async fn seal(&self, now: &str) -> usize {
        seal_finished_months(&self.pool, now.parse().unwrap())
            .await
            .unwrap()
    }
}

fn hash(value: &Value) -> B256 {
    value.as_str().unwrap().parse().unwrap()
}

/// Checks a proof the way an outsider would, from the API's response alone.
fn outsider_accepts(p: &Value) -> bool {
    let text = p["record"].as_str().unwrap();
    let record_hash = keccak256([hash(&p["salt"]).as_slice(), text.as_bytes()].concat());
    let siblings: Vec<B256> = p["proof"].as_array().unwrap().iter().map(hash).collect();
    record_hash == hash(&p["record_hash"])
        && merkle::verify(hash(&p["root"]), merkle::leaf(record_hash), &siblings)
}

#[sqlx::test]
async fn a_finished_month_is_sealed_and_every_transaction_has_a_proof(pool: PgPool) {
    let org = setup(pool).await;
    let mut ids = Vec::new();
    for amount in [100, 200, 300, 400, 500] {
        ids.push(org.income(amount).await);
    }
    assert_eq!(
        seal_finished_months(&org.pool, Utc::now()).await.unwrap(),
        0,
        "this month isn't over"
    );
    let (status, body) = org.proof(&org.alice, &ids[0]).await;
    assert_eq!(status, StatusCode::CONFLICT, "{body}");

    let later = Utc::now() + Days::new(40);
    assert_eq!(seal_finished_months(&org.pool, later).await.unwrap(), 1);
    assert_eq!(
        seal_finished_months(&org.pool, later).await.unwrap(),
        0,
        "sealed only once"
    );

    for (id, amount) in ids.iter().zip([100, 200, 300, 400, 500]) {
        let (status, p) = org.proof(&org.alice, id).await;
        assert_eq!(status, StatusCode::OK, "{p}");
        assert_eq!(p["unchanged"], true);
        assert_eq!(p["publications"], json!([]));
        assert_eq!(p["org_id"], format!("0x{}", org.id.replace('-', "")));
        let record: Value = serde_json::from_str(p["record"].as_str().unwrap()).unwrap();
        assert_eq!(record["transaction_id"], id.as_str());
        assert_eq!(record["amount"], amount);
        assert!(outsider_accepts(&p));

        let mut altered = p.clone();
        let text = p["record"].as_str().unwrap();
        altered["record"] = text
            .replace(&format!("\"amount\":{amount},"), "\"amount\":999,")
            .into();
        assert!(!outsider_accepts(&altered));
    }
}

#[sqlx::test]
async fn months_end_at_midnight_in_nairobi(pool: PgPool) {
    let org = setup(pool).await;
    org.income_at("2026-11-30T20:59:59Z").await; // 23:59:59 on 30 November
    org.income_at("2026-11-30T21:00:00Z").await; // midnight: December
    org.income_at("2026-12-31T20:59:59Z").await;

    assert_eq!(
        org.seal("2026-11-30T21:59:59Z").await,
        0,
        "within the hour's grace"
    );
    assert_eq!(org.seal("2026-11-30T22:00:00Z").await, 1);
    assert_eq!(org.months().await, [(202611, 1)]);
    // A server that was off for months catches up.
    assert_eq!(org.seal("2027-06-15T00:00:00Z").await, 1);
    assert_eq!(org.months().await, [(202612, 2), (202611, 1)]);
}

#[sqlx::test]
async fn transactions_belong_to_the_month_they_were_approved_in(pool: PgPool) {
    let org = setup(pool).await;
    let (_, threshold) = send(
        &org.app,
        axum::http::Method::PUT,
        &format!("/orgs/{}/approval-threshold", org.id),
        Some(&org.alice),
        Some(json!({ "threshold": 0 })),
    )
    .await;
    assert_eq!(threshold["approval_threshold"], 0);

    // Recorded in October, approved now.
    let id: Uuid = sqlx::query_scalar(
        "INSERT INTO transactions (tenant_id, direction, amount, currency, occurred_on, method,
             description, needs_approval, status, recorded_by, created_at)
         SELECT $1::uuid, 'income', 100, 'KES', '2026-10-01', 'cash', 'Late', true, 'pending',
             user_id, '2026-10-05T10:00:00Z'
         FROM memberships WHERE tenant_id = $1::uuid AND role = 'treasurer' RETURNING id",
    )
    .bind(&org.id)
    .fetch_one(&org.pool)
    .await
    .unwrap();
    let pending = org.income(500).await;
    let later = Utc::now() + Days::new(40);
    assert_eq!(
        seal_finished_months(&org.pool, later).await.unwrap(),
        0,
        "nothing approved"
    );

    let uri = format!("/orgs/{}/transactions/{id}/approve", org.id);
    let (status, _) = post(&org.app, &uri, Some(&org.alice), Some(json!({}))).await;
    assert_eq!(status, StatusCode::OK);
    assert_eq!(seal_finished_months(&org.pool, later).await.unwrap(), 1);
    let months = org.months().await;
    assert_eq!(months.len(), 1);
    assert_ne!(months[0].0, 202610);
    assert_eq!(months[0].1, 1, "the pending one isn't included");
    assert_eq!(
        org.proof(&org.alice, &pending).await.0,
        StatusCode::CONFLICT
    );
}

#[sqlx::test]
async fn tampering_with_the_database_is_detected(pool: PgPool) {
    let org = setup(pool).await;
    let changed = org.income(100).await;
    let untouched = org.income(200).await;
    let later = Utc::now() + Days::new(40);
    seal_finished_months(&org.pool, later).await.unwrap();

    // Someone with full control of the database switches the protection off.
    for sql in [
        "ALTER TABLE transactions DISABLE TRIGGER transactions_only_pending_change",
        "UPDATE transactions SET amount = 1 WHERE amount = 100",
    ] {
        sqlx::query(sql).execute(&org.pool).await.unwrap();
    }
    let (_, p) = org.proof(&org.alice, &changed).await;
    assert_eq!(p["unchanged"], false);
    assert!(!outsider_accepts(&p));
    let (_, p) = org.proof(&org.alice, &untouched).await;
    assert_eq!(p["unchanged"], true);

    // Without going that far, sealed rows can't be changed at all.
    for sql in [
        "UPDATE anchors SET records = 9",
        "UPDATE anchor_records SET salt = record_hash",
    ] {
        assert!(sqlx::query(sql).execute(&org.pool).await.is_err(), "{sql}");
    }
}

#[sqlx::test]
async fn proofs_are_private_to_the_organisation(pool: PgPool) {
    let org = setup(pool.clone()).await;
    let id = org.income(100).await;
    let (sam, _) = add_member(&org.app, &pool, &org.id, "sam@example.org", "secretary").await;
    let (mo, _) = add_member(&org.app, &pool, &org.id, "mo@example.org", "member").await;
    let zara = register(&org.app, "zara@example.org").await;
    let zaras = create_org(&org.app, &zara, "zaras-org").await;
    seal_finished_months(&pool, Utc::now() + Days::new(40))
        .await
        .unwrap();

    assert_eq!(org.proof(&sam, &id).await.0, StatusCode::OK);
    assert_eq!(org.proof(&mo, &id).await.0, StatusCode::FORBIDDEN);
    assert_eq!(org.proof(&zara, &id).await.0, StatusCode::NOT_FOUND);
    let through_own_org = format!("/orgs/{zaras}/transactions/{id}/proof");
    assert_eq!(
        get(&org.app, &through_own_org, Some(&zara)).await.0,
        StatusCode::NOT_FOUND
    );
    let (_, months) = get(&org.app, &format!("/orgs/{zaras}/anchors"), Some(&zara)).await;
    assert_eq!(months, json!([]));

    // Even asking for the other organisation directly, the database shows nothing,
    // and the app role can't write.
    let (zaras, org_id): (Uuid, Uuid) = (zaras.parse().unwrap(), org.id.parse().unwrap());
    let mut tx = begin_tenant_tx(&pool, zaras, Uuid::new_v4()).await.unwrap();
    let proof = proof_for(&mut tx, org_id, id.parse().unwrap())
        .await
        .unwrap();
    assert!(proof.is_none());
    let insert = "INSERT INTO anchors (tenant_id, period, root, records)
                  VALUES ($1, 202601, decode(repeat('ab', 32), 'hex'), 1)";
    assert!(
        sqlx::query(insert)
            .bind(zaras)
            .execute(&mut *tx)
            .await
            .is_err()
    );
}
