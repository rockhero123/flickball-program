//! Events (spec §6): every state change emits exactly one, so the server can
//! record it with its transaction signature (story 3.23) and the operator
//! panel can reconcile the chain with the database (story 3.28).

#![cfg_attr(not(feature = "idl-build"), deny(missing_docs))]

use anchor_lang::prelude::*;

/// Config and the fee vault were created.
#[event]
pub struct Initialized {
    /// The admin.
    pub admin: Pubkey,
    /// The settle authority.
    pub settle_authority: Pubkey,
    /// The treasury.
    pub treasury: Pubkey,
    /// Match fee in basis points.
    pub fee_bps: u16,
    /// Locker cap.
    pub locker_cap: u64,
    /// Contract cap.
    pub contract_cap: u64,
    /// Match expiry in seconds.
    pub match_expiry_secs: i64,
    /// Network.
    pub cluster: u8,
}

/// A player created their locker.
#[event]
pub struct LockerCreated {
    /// The owner.
    pub owner: Pubkey,
}

/// A player deposited SOL.
#[event]
pub struct Deposited {
    /// The owner.
    pub owner: Pubkey,
    /// Lamports deposited.
    pub amount: u64,
    /// Available balance afterwards.
    pub balance: u64,
}

/// A player withdrew SOL.
#[event]
pub struct Withdrawn {
    /// The owner.
    pub owner: Pubkey,
    /// Lamports withdrawn.
    pub amount: u64,
    /// Available balance afterwards.
    pub balance: u64,
}

/// A player closed their locker.
#[event]
pub struct LockerClosed {
    /// The owner.
    pub owner: Pubkey,
    /// All lamports returned (balance, rent and any stray lamports).
    pub returned: u64,
}

/// A match opened and both stakes were locked.
#[event]
pub struct MatchOpened {
    /// The match id.
    pub match_id: u64,
    /// The first player.
    pub player_a: Pubkey,
    /// The second player.
    pub player_b: Pubkey,
    /// Each player's stake.
    pub stake: u64,
    /// When it expires.
    pub expires_at: i64,
}

/// A match was settled.
#[event]
pub struct MatchSettled {
    /// The match id.
    pub match_id: u64,
    /// The winner.
    pub winner: Pubkey,
    /// Lamports paid to the winner's locker.
    pub prize: u64,
    /// Lamports paid to the fee vault.
    pub fee: u64,
}

/// A match the server could not finish was refunded before expiry.
#[event]
pub struct MatchVoided {
    /// The match id.
    pub match_id: u64,
}

/// An expired match was refunded.
#[event]
pub struct MatchRefunded {
    /// The match id.
    pub match_id: u64,
}

/// Fees went to the treasury.
#[event]
pub struct FeesCollected {
    /// Lamports collected.
    pub amount: u64,
    /// Where they went.
    pub treasury: Pubkey,
}

/// The emergency stop was turned on.
#[event]
pub struct Paused {}

/// The emergency stop was turned off.
#[event]
pub struct Unpaused {}

/// Caps were lowered.
#[event]
pub struct CapsLowered {
    /// The locker cap now.
    pub locker_cap: u64,
    /// The contract cap now.
    pub contract_cap: u64,
}

/// A cap raise was proposed.
#[event]
pub struct CapRaiseProposed {
    /// The proposed locker cap.
    pub locker_cap: u64,
    /// The proposed contract cap.
    pub contract_cap: u64,
    /// When it may be executed.
    pub executable_at: i64,
}

/// A cap raise took effect.
#[event]
pub struct CapsRaised {
    /// The locker cap now.
    pub locker_cap: u64,
    /// The contract cap now.
    pub contract_cap: u64,
}

/// A pending cap raise was cancelled.
#[event]
pub struct CapRaiseCancelled {}

/// A treasury change was proposed.
#[event]
pub struct TreasuryChangeProposed {
    /// The proposed treasury.
    pub treasury: Pubkey,
    /// When it may be executed.
    pub executable_at: i64,
}

/// The treasury changed.
#[event]
pub struct TreasuryChanged {
    /// The previous treasury.
    pub old: Pubkey,
    /// The new treasury.
    pub new: Pubkey,
}

/// A pending treasury change was cancelled.
#[event]
pub struct TreasuryChangeCancelled {}

/// The settle authority was replaced.
#[event]
pub struct SettleAuthorityChanged {
    /// The previous key.
    pub old: Pubkey,
    /// The new key.
    pub new: Pubkey,
}
