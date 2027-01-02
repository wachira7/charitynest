//! Anchoring on a real (local) blockchain: deploys `CharityRegistry` to a throwaway
//! `anvil` with the actual deploy script, publishes, and has the contract check proofs.
//! Run alone with `cargo test --test anchoring_chain`. Needs Postgres and Foundry.

mod common;

use std::{
    env,
    io::{BufRead, BufReader},
    path::PathBuf,
    process::{Child, Command, Stdio},
};

use alloy::{primitives::B256, signers::local::PrivateKeySigner};
use axum::http::StatusCode;
use charitynest_api::anchoring::{
    publish_sealed_months,
    registry::{ChainConfig, Registry},
    seal_finished_months,
};
use chrono::{Days, Utc};
use common::{api, create_org, get, post, register};
use serde_json::{Value, json};
use sqlx::PgPool;
use uuid::Uuid;

// Anvil's built-in accounts. These keys are public: never use them on a real network.
const DEPLOYER_KEY: &str = "0xac0974bec39a17e36ba4a6b4d238ff944bacb478cbed5efcae784d7bf4f2ff80";
const PUBLISHER_KEY: &str = "0x59c6995e998f97a5a0044966f0945389dc9e86dae88c7a8412f4603b6b78690d";
const OWNER: &str = "0x3C44CdDdB6a900fa2b585dd299e03d12FA4293BC";

/// A Foundry program, from PATH or from where foundryup installs it.
fn foundry(program: &str) -> Command {
    let installed = PathBuf::from(env::var("HOME").unwrap_or_default())
        .join(".foundry/bin")
        .join(program);
    if installed.exists() {
        Command::new(installed)
    } else {
        Command::new(program)
    }
}

struct Anvil {
    process: Child,
    url: String,
}

impl Anvil {
    fn start() -> Self {
        let mut process = foundry("anvil")
            .args(["--port", "0"]) // any free port
            .stdout(Stdio::piped())
            .spawn()
            .expect("anvil not found: install Foundry (see contracts/README.md)");
        let mut lines = BufReader::new(process.stdout.take().unwrap()).lines();
        let address = lines
            .by_ref()
            .map_while(Result::ok)
            .find_map(|line| line.strip_prefix("Listening on ").map(str::to_string))
            .expect("anvil started");
        // Keep reading, or anvil would stop once its output pipe filled up.
        std::thread::spawn(move || lines.for_each(drop));
        Anvil {
            process,
            url: format!("http://{address}"),
        }
    }

    fn deploy(&self, publisher: &PrivateKeySigner) -> ChainConfig {
        let output = foundry("forge")
            .current_dir(concat!(env!("CARGO_MANIFEST_DIR"), "/../contracts"))
            .env("REGISTRY_OWNER", OWNER)
            .env("REGISTRY_PUBLISHER", publisher.address().to_string())
            .args([
                "script",
                "script/DeployCharityRegistry.s.sol",
                "--broadcast",
            ])
            .args(["--rpc-url", &self.url, "--private-key", DEPLOYER_KEY])
            .output()
            .expect("forge not found: install Foundry (see contracts/README.md)");
        let text = String::from_utf8_lossy(&output.stdout);
        let address = text
            .lines()
            .find_map(|line| line.trim().strip_prefix("CharityRegistry: 0x"))
            .unwrap_or_else(|| panic!("{text}\n{}", String::from_utf8_lossy(&output.stderr)));
        ChainConfig {
            rpc_url: self.url.clone(),
            contract: address.parse().unwrap(),
            publisher: publisher.clone(),
        }
    }
}

/// `Drop` runs when the test ends, even if it panics, so no anvil is left running.
impl Drop for Anvil {
    fn drop(&mut self) {
        let _ = self.process.kill();
        let _ = self.process.wait();
    }
}

#[sqlx::test]
async fn months_are_published_and_the_contract_accepts_the_proofs(pool: PgPool) {
    let app = api(pool.clone());
    let alice = register(&app, "alice@example.org").await;
    let org = create_org(&app, &alice, "st-mark-parish").await;
    let mut ids = Vec::new();
    for amount in [100, 200, 300] {
        let body = json!({ "direction": "income", "amount": amount, "occurred_on": "2026-12-20", "method": "bank", "description": "Grant" });
        let uri = format!("/orgs/{org}/transactions");
        let (status, t) = post(&app, &uri, Some(&alice), Some(body)).await;
        assert_eq!(status, StatusCode::CREATED, "{t}");
        ids.push(t["id"].as_str().unwrap().to_string());
    }
    seal_finished_months(&pool, Utc::now() + Days::new(40))
        .await
        .unwrap();

    let anvil = Anvil::start();
    let publisher: PrivateKeySigner = PUBLISHER_KEY.parse().unwrap();
    let config = anvil.deploy(&publisher);
    let registry = Registry::connect(&config).await.unwrap();
    assert!(
        !format!("{config:?}").contains(&PUBLISHER_KEY[2..]),
        "the key must never reach a log"
    );

    // A wallet that isn't the publisher is refused, and nothing is saved.
    let impostor = Registry::connect(&ChainConfig {
        publisher: DEPLOYER_KEY.parse().unwrap(),
        ..config.clone()
    })
    .await
    .unwrap();
    assert_eq!(publish_sealed_months(&pool, &impostor).await.unwrap(), 0);

    assert_eq!(publish_sealed_months(&pool, &registry).await.unwrap(), 1);
    assert_eq!(
        publish_sealed_months(&pool, &registry).await.unwrap(),
        0,
        "only once"
    );

    // The contract itself accepts every proof, and refuses a different record.
    let org_id: Uuid = org.parse().unwrap();
    for id in &ids {
        let uri = format!("/orgs/{org}/transactions/{id}/proof");
        let (_, p) = get(&app, &uri, Some(&alice)).await;
        assert_eq!(p["publications"][0]["chain_id"], 31337);
        assert_eq!(
            p["publications"][0]["contract"],
            config.contract.to_string()
        );
        assert!(p["publications"][0]["tx_hash"].is_string());

        let hash = |v: &Value| v.as_str().unwrap().parse::<B256>().unwrap();
        let period = u32::try_from(p["period"].as_u64().unwrap()).unwrap();
        let proof: Vec<B256> = p["proof"].as_array().unwrap().iter().map(hash).collect();
        let record_hash = hash(&p["record_hash"]);
        let accepted = registry
            .verify(org_id, period, record_hash, proof.clone())
            .await;
        assert!(accepted.unwrap());
        let other = B256::repeat_byte(7);
        assert!(!registry.verify(org_id, period, other, proof).await.unwrap());
    }

    // The server stopped after publishing but before saving: it finds the month
    // already on the blockchain instead of trying to publish it again.
    sqlx::query("DELETE FROM anchor_publications")
        .execute(&pool)
        .await
        .unwrap();
    assert_eq!(publish_sealed_months(&pool, &registry).await.unwrap(), 1);
    let tx_hash: Option<String> = sqlx::query_scalar("SELECT tx_hash FROM anchor_publications")
        .fetch_one(&pool)
        .await
        .unwrap();
    assert_eq!(tx_hash, None);
}
