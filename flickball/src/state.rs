//! The program's accounts (spec §4). All are PDAs with fixed sizes, a
//! version byte and the canonical bump stored at creation. Amounts are
//! lamports (`u64`); times are Unix seconds (`i64`) from the Clock sysvar.

#![cfg_attr(not(feature = "idl-build"), deny(missing_docs))]

use anchor_lang::prelude::*;

/// Program-wide settings and the running total used by the contract cap.
/// Holds no user money (spec §4.1). Seeds: `["config"]`.
#[account]
#[derive(InitSpace, Debug, PartialEq, Eq)]
pub struct Config {
    /// Account layout version ([`crate::constants::ACCOUNT_VERSION`]).
    pub version: u8,
    /// Canonical bump of this PDA.
    pub bump: u8,
    /// The admin: a Squads multisig on mainnet.
    pub admin: Pubkey,
    /// The game server's key, which opens, settles and voids matches.
    pub settle_authority: Pubkey,
    /// The only address fees can be collected to.
    pub treasury: Pubkey,
    /// Match fee in basis points, at most [`crate::constants::MAX_FEE_BPS`].
    pub fee_bps: u16,
    /// Largest locker balance a deposit may reach.
    pub locker_cap: u64,
    /// Largest `total_user_funds` a deposit may reach.
    pub contract_cap: u64,
    /// Sum of all locker balances and match pots (invariant I2).
    pub total_user_funds: u64,
    /// Time from opening a match to its expiry.
    pub match_expiry_secs: i64,
    /// Network this deployment runs on; part of the signed acceptance message.
    pub cluster: u8,
    /// Emergency stop: blocks new matches and deposits only.
    pub paused: bool,
    /// A cap raise waiting for its time lock.
    pub pending_raise: Option<CapRaise>,
    /// A treasury change waiting for its time lock.
    pub pending_treasury: Option<TreasuryChange>,
    /// Zeroed space for future fields.
    pub reserved: [u8; 32],
}

/// A proposed cap raise (spec §5.12).
#[derive(AnchorSerialize, AnchorDeserialize, InitSpace, Clone, Copy, Debug, PartialEq, Eq)]
pub struct CapRaise {
    /// The new locker cap.
    pub locker_cap: u64,
    /// The new contract cap.
    pub contract_cap: u64,
    /// When it may be executed.
    pub executable_at: i64,
}

/// A proposed treasury change (spec §5.18).
#[derive(AnchorSerialize, AnchorDeserialize, InitSpace, Clone, Copy, Debug, PartialEq, Eq)]
pub struct TreasuryChange {
    /// The new treasury address.
    pub treasury: Pubkey,
    /// When it may be executed.
    pub executable_at: i64,
}

/// The operator's collected fees, kept apart from user funds (spec §4.2).
/// Seeds: `["fee_vault"]`.
#[account]
#[derive(InitSpace, Debug, PartialEq, Eq)]
pub struct FeeVault {
    /// Account layout version.
    pub version: u8,
    /// Canonical bump of this PDA.
    pub bump: u8,
    /// Fees not yet collected (lamports above rent).
    pub accrued: u64,
    /// Lifetime fees sent to the treasury, for reconciliation.
    pub total_collected: u64,
    /// Zeroed space for future fields.
    pub reserved: [u8; 32],
}

/// One player's SOL (spec §4.3). Seeds: `["locker", owner]`.
#[account]
#[derive(InitSpace, Debug, PartialEq, Eq)]
pub struct Locker {
    /// Account layout version.
    pub version: u8,
    /// Canonical bump of this PDA.
    pub bump: u8,
    /// The wallet that owns it; only it can withdraw or close.
    pub owner: Pubkey,
    /// Available SOL, excluding rent and stakes locked in a match.
    pub balance: u64,
    /// Id of the match this locker is in, 0 when none.
    pub active_match: u64,
    /// Highest match id this locker has entered (replay protection).
    pub last_match_id: u64,
    /// When this locker last entered a match (0 if never).
    pub last_opened_at: i64,
    /// Zeroed space for future fields.
    pub reserved: [u8; 32],
}

/// A staked match in progress, holding both stakes (spec §4.4).
/// Seeds: `["match", match_id as u64 little-endian]`.
#[account]
#[derive(InitSpace, Debug, PartialEq, Eq)]
pub struct Match {
    /// Account layout version.
    pub version: u8,
    /// Canonical bump of this PDA.
    pub bump: u8,
    /// Id assigned by the server; greater than 0.
    pub match_id: u64,
    /// The first player's wallet.
    pub player_a: Pubkey,
    /// The second player's wallet (never the same as the first).
    pub player_b: Pubkey,
    /// Each player's stake; the pot is twice this.
    pub stake: u64,
    /// Fee copied from Config when the match opened.
    pub fee_bps: u16,
    /// When the match opened.
    pub opened_at: i64,
    /// When the match expires and becomes refundable by anyone.
    pub expires_at: i64,
    /// The settle authority that paid the rent; gets it back on close.
    pub rent_payer: Pubkey,
    /// Zeroed space for future fields.
    pub reserved: [u8; 32],
}

/// Size in bytes of each account, including Anchor's 8-byte discriminator.
pub mod sizes {
    use super::*;

    /// Config account size.
    pub const CONFIG: usize = 8 + Config::INIT_SPACE;
    /// Fee vault size.
    pub const FEE_VAULT: usize = 8 + FeeVault::INIT_SPACE;
    /// Locker size.
    pub const LOCKER: usize = 8 + Locker::INIT_SPACE;
    /// Match size.
    pub const MATCH: usize = 8 + Match::INIT_SPACE;
}
