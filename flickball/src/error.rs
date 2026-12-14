//! Every error the program can return (spec §7). Each failure returns one of
//! these with a clear message; nothing in the program panics.

#![cfg_attr(not(feature = "idl-build"), deny(missing_docs))]

use anchor_lang::prelude::*;

/// The program's errors.
#[error_code]
pub enum FlickballError {
    /// The signer is not allowed to do this.
    #[msg("The signer is not allowed to do this")]
    Unauthorized,
    /// The emergency stop is on.
    #[msg("The contract is paused: no new matches or deposits")]
    Paused,
    /// An amount or id must be greater than zero.
    #[msg("The amount must be greater than zero")]
    ZeroAmount,
    /// Not enough available balance.
    #[msg("Not enough available balance")]
    InsufficientBalance,
    /// The deposit would take the locker above its cap.
    #[msg("This deposit would take the locker above its cap")]
    LockerCapExceeded,
    /// The deposit would take the contract above its cap.
    #[msg("This deposit would take the contract above its cap")]
    ContractCapExceeded,
    /// The locker is in a match.
    #[msg("The locker is in a match in progress")]
    MatchInProgress,
    /// The locker's last match opened too recently to close it.
    #[msg("The locker's last match opened less than 5 minutes ago")]
    CloseTooSoon,
    /// Both players are the same wallet. Reserved: `open_match` never
    /// returns it, because Anchor's duplicate-account check refuses that
    /// case first (spec §5.6).
    #[msg("A player cannot play against themselves")]
    SamePlayer,
    /// A player is already in a match.
    #[msg("A player is already in a match")]
    PlayerBusy,
    /// The match id is not newer than one this locker already entered.
    #[msg("The match id is not new for this locker")]
    MatchIdNotNew,
    /// The acceptance's deadline has passed.
    #[msg("The players' acceptance has expired")]
    AcceptanceExpired,
    /// The acceptance's deadline is too far ahead.
    #[msg("The acceptance deadline is too far ahead")]
    AcceptWindowTooLong,
    /// A player's acceptance signature is missing or does not match.
    #[msg("A player's acceptance signature is missing or invalid")]
    BadSignature,
    /// The match has expired.
    #[msg("The match has expired; it can only be refunded")]
    MatchExpired,
    /// The match has not expired yet.
    #[msg("The match has not expired yet")]
    NotExpired,
    /// The named winner is not one of the two players.
    #[msg("The winner must be one of the two players")]
    NotAPlayer,
    /// The fee vault holds less than requested.
    #[msg("Not enough collected fees")]
    InsufficientFees,
    /// A cap lowering would raise a cap.
    #[msg("Lowering caps cannot raise them")]
    NotALowering,
    /// A cap raise would not raise anything.
    #[msg("A cap raise must raise at least one cap and lower none")]
    NotARaise,
    /// A cap raise is already pending.
    #[msg("A cap raise is already pending")]
    RaisePending,
    /// No cap raise is pending.
    #[msg("No cap raise is pending")]
    NoPendingRaise,
    /// A treasury change is already pending.
    #[msg("A treasury change is already pending")]
    ChangePending,
    /// No treasury change is pending.
    #[msg("No treasury change is pending")]
    NoPendingChange,
    /// The time lock has not ended.
    #[msg("The time lock has not ended yet")]
    TimelockActive,
    /// The fee is above the program's maximum.
    #[msg("The fee is above the maximum")]
    FeeTooHigh,
    /// The match expiry is outside the allowed bounds.
    #[msg("The match expiry is outside the allowed bounds")]
    BadExpiry,
    /// The network is not devnet, mainnet or localnet.
    #[msg("Unknown network")]
    BadCluster,
    /// Nothing would change.
    #[msg("Already in that state")]
    AlreadyInState,
    /// A checked arithmetic operation failed (should be unreachable).
    #[msg("Arithmetic overflow")]
    MathOverflow,
}
