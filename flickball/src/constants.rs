//! Fixed values of the program (spec §11 and §4). Changing any of them needs
//! a program upgrade, which on mainnet goes through the multisig and its
//! 7-day time lock (spec §9).

#![cfg_attr(not(feature = "idl-build"), deny(missing_docs))]

/// Version written in every account, so a future migration is explicit.
pub const ACCOUNT_VERSION: u8 = 1;

/// Seed of the Config account (spec §4.1).
pub const CONFIG_SEED: &[u8] = b"config";
/// Seed of the fee vault (spec §4.2).
pub const FEE_VAULT_SEED: &[u8] = b"fee_vault";
/// Seed prefix of a locker; followed by the owner's key (spec §4.3).
pub const LOCKER_SEED: &[u8] = b"locker";
/// Seed prefix of a match; followed by the match id, little-endian (spec §4.4).
pub const MATCH_SEED: &[u8] = b"match";

/// Highest match fee, in basis points (10 %).
pub const MAX_FEE_BPS: u16 = 1_000;
/// Basis points in one whole.
pub const BPS_DENOMINATOR: u64 = 10_000;
/// Wait before a proposed cap raise or treasury change can be executed (7 days).
pub const CAP_RAISE_DELAY_SECS: i64 = 604_800;
/// Shortest allowed match expiry (5 minutes).
pub const MIN_MATCH_EXPIRY_SECS: i64 = 300;
/// Longest allowed match expiry (1 hour).
pub const MAX_MATCH_EXPIRY_SECS: i64 = 3_600;
/// Longest time between the server asking for an acceptance and opening the match.
pub const MAX_ACCEPT_WINDOW_SECS: i64 = 300;

/// `Config.cluster` for devnet.
pub const CLUSTER_DEVNET: u8 = 0;
/// `Config.cluster` for mainnet.
pub const CLUSTER_MAINNET: u8 = 1;
/// `Config.cluster` for a local validator or test VM.
pub const CLUSTER_LOCALNET: u8 = 2;
