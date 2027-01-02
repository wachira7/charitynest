//! Talking to the `CharityRegistry` contract (`contracts/src/CharityRegistry.sol`).

use std::time::Duration;

use alloy::{
    network::EthereumWallet,
    primitives::{Address, B256, FixedBytes},
    providers::{DynProvider, Provider, ProviderBuilder},
    signers::local::PrivateKeySigner,
    sol,
};
use chrono::{DateTime, Utc};
use uuid::Uuid;

// `sol!` reads Solidity and generates Rust types and methods for it at compile time,
// so a wrong argument type is a compile error.
sol! {
    #[sol(rpc)]
    contract CharityRegistry {
        struct Anchor { bytes32 root; uint64 anchoredAt; }
        function anchor(bytes16 orgId, uint32 period, bytes32 root) external;
        function getAnchor(bytes16 orgId, uint32 period) external view returns (Anchor memory);
        function verify(bytes16 orgId, uint32 period, bytes32 recordHash, bytes32[] calldata proof)
            external view returns (bool);
    }
}

/// How long to wait for a transaction to be included before trying again next hour.
const RECEIPT_TIMEOUT: Duration = Duration::from_secs(180);

#[derive(Debug, thiserror::Error)]
pub enum RegistryError {
    #[error("invalid RPC URL")]
    Url,
    #[error("contract call failed: {0}")]
    Contract(#[from] alloy::contract::Error),
    #[error("RPC request failed: {0}")]
    Rpc(#[from] alloy::transports::TransportError),
    #[error("no receipt yet: {0}")]
    Pending(#[from] alloy::providers::PendingTransactionError),
    #[error("transaction {0} was reverted")]
    Reverted(B256),
}

/// Where and how to publish. `PrivateKeySigner`'s `Debug` shows only the address,
/// so the key can't end up in a log.
#[derive(Debug, Clone)]
pub struct ChainConfig {
    pub rpc_url: String,
    pub contract: Address,
    pub publisher: PrivateKeySigner,
}

/// A connection to one deployed registry, signing as the publisher.
#[derive(Clone)]
pub struct Registry {
    contract: CharityRegistry::CharityRegistryInstance<DynProvider>,
    pub chain_id: u64,
}

impl Registry {
    pub async fn connect(config: &ChainConfig) -> Result<Self, RegistryError> {
        let url = config.rpc_url.parse().map_err(|_| RegistryError::Url)?;
        let provider = ProviderBuilder::new()
            .wallet(EthereumWallet::from(config.publisher.clone()))
            .connect_http(url)
            .erased();
        let chain_id = provider.get_chain_id().await?;
        Ok(Registry {
            contract: CharityRegistry::new(config.contract, provider),
            chain_id,
        })
    }

    pub fn address(&self) -> Address {
        *self.contract.address()
    }

    /// The published root and when, or `None` if that month isn't published.
    pub async fn get(
        &self,
        org_id: Uuid,
        period: u32,
    ) -> Result<Option<(B256, DateTime<Utc>)>, RegistryError> {
        let anchor = self
            .contract
            .getAnchor(org_bytes(org_id), period)
            .call()
            .await?;
        let at = i64::try_from(anchor.anchoredAt)
            .ok()
            .and_then(|secs| DateTime::from_timestamp(secs, 0))
            .unwrap_or_default();
        Ok((anchor.root != B256::ZERO).then_some((anchor.root, at)))
    }

    /// Publishes a root and waits until it's in a block. Returns the transaction hash.
    pub async fn publish(
        &self,
        org_id: Uuid,
        period: u32,
        root: B256,
    ) -> Result<B256, RegistryError> {
        let receipt = self
            .contract
            .anchor(org_bytes(org_id), period, root)
            .send()
            .await?
            .with_timeout(Some(RECEIPT_TIMEOUT))
            .get_receipt()
            .await?;
        if !receipt.status() {
            return Err(RegistryError::Reverted(receipt.transaction_hash));
        }
        Ok(receipt.transaction_hash)
    }

    /// The contract's own check of a record.
    pub async fn verify(
        &self,
        org_id: Uuid,
        period: u32,
        record_hash: B256,
        proof: Vec<B256>,
    ) -> Result<bool, RegistryError> {
        Ok(self
            .contract
            .verify(org_bytes(org_id), period, record_hash, proof)
            .call()
            .await?)
    }
}

/// An organisation's id as the contract's `bytes16`.
pub fn org_bytes(org_id: Uuid) -> FixedBytes<16> {
    FixedBytes::from(*org_id.as_bytes())
}
