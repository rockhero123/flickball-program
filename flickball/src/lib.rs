//! FlickBall locker program.
//!
//! Holds players' SOL in non-custodial lockers, locks both stakes while a
//! staked match is played and pays the result. `SPEC.md` next to this crate
//! is the source of truth: every account, instruction, check, event and
//! invariant is defined there; each instruction was built in its own story
//! (3.3 to 3.18a) and lives in its own module under `instructions/`.
//! `THREAT_MODEL.md` and `SECURITY_REVIEW.md` (story 3.19) describe what the
//! program defends against and the internal review of this code.

// Every public item needs a doc comment (manifest §5.0). Anchor's macros
// (`#[program]`, `#[derive(Accounts)]`, the IDL generator) add undocumented
// items of their own, so the compiler enforces the rule in the modules that
// have no such macros, and `scripts/check-rust-docs.mjs` checks the rest.

use anchor_lang::prelude::*;

pub mod constants;
pub mod error;
pub mod events;
pub mod instructions;
pub mod state;

use instructions::*;

declare_id!("324VgTKPAKw8Fd3Mdx81msArXYsG8HTjQ85DSvnARikp");

// How to report a vulnerability, embedded in the deployed program so that
// explorers show it (security review finding I-6). Not in builds used as a
// library (tests, the deployment helper), where it would clash.
#[cfg(not(feature = "no-entrypoint"))]
solana_security_txt::security_txt! {
    name: "FlickBall locker program",
    project_url: "https://github.com/rockhero123/flickball-program",
    contacts: "link:https://github.com/rockhero123/flickball-program/security/advisories/new",
    policy: "https://github.com/rockhero123/flickball-program/blob/main/SECURITY.md",
    preferred_languages: "en",
    source_code: "https://github.com/rockhero123/flickball-program"
}

// Library builds leave the block out; this keeps Cargo from reporting the
// dependency as unused there.
#[cfg(feature = "no-entrypoint")]
use solana_security_txt as _;

/// The program's instructions, one story each (spec §5).
#[program]
pub mod flickball {
    use super::*;

    /// Creates Config and the fee vault, once; only the upgrade authority (spec §5.17).
    pub fn initialize(ctx: Context<Initialize>, args: InitializeArgs) -> Result<()> {
        instructions::initialize::handler(ctx, args)
    }

    /// Creates the signer's own locker; the signer pays its rent (spec §5.1).
    pub fn create_locker(ctx: Context<CreateLocker>) -> Result<()> {
        instructions::create_locker::handler(ctx)
    }

    /// Moves SOL from the signer's wallet into their locker, within the caps (spec §5.2).
    pub fn deposit(ctx: Context<Deposit>, amount: u64) -> Result<()> {
        instructions::deposit::handler(ctx, amount)
    }

    /// Returns SOL from the signer's locker to their wallet; works even while paused (spec §5.3).
    pub fn withdraw(ctx: Context<Withdraw>, amount: u64) -> Result<()> {
        instructions::withdraw::handler(ctx, amount)
    }

    /// Closes the signer's locker and returns every lamport in it to them (spec §5.4).
    pub fn close_locker(ctx: Context<CloseLocker>) -> Result<()> {
        instructions::close_locker::handler(ctx)
    }

    /// Locks both players' stakes into a new match, given their signed acceptances (spec §5.6).
    pub fn open_match(ctx: Context<OpenMatch>, args: OpenMatchArgs) -> Result<()> {
        instructions::open_match::handler(ctx, args)
    }

    /// Pays an open match out to its winner (pot minus the fee) and closes it (spec §5.7).
    pub fn settle_match(ctx: Context<SettleMatch>, winner: Pubkey) -> Result<()> {
        instructions::settle_match::handler(ctx, winner)
    }

    /// From a match's expiry on, anyone can give both players their stakes back (spec §5.9).
    pub fn refund_expired(ctx: Context<RefundExpired>) -> Result<()> {
        instructions::refund_expired::handler(ctx)
    }

    /// Before expiry, the settle authority (or the admin while paused) refunds a match the server cannot finish (spec §5.8).
    pub fn void_match(ctx: Context<VoidMatch>) -> Result<()> {
        instructions::void_match::handler(ctx)
    }

    /// The admin sends collected fees from the fee vault to the treasury in Config (spec §5.15).
    pub fn collect_fees(ctx: Context<CollectFees>, amount: u64) -> Result<()> {
        instructions::collect_fees::handler(ctx, amount)
    }

    /// The emergency stop: the admin blocks new matches and deposits (spec §5.10).
    pub fn pause(ctx: Context<SetPaused>) -> Result<()> {
        instructions::pause::handler(ctx)
    }

    /// The admin allows new matches and deposits again (spec §5.10).
    pub fn unpause(ctx: Context<SetPaused>) -> Result<()> {
        instructions::unpause::handler(ctx)
    }

    /// The admin lowers the locker and/or contract cap, at once (spec §5.11).
    pub fn lower_caps(ctx: Context<LowerCaps>, locker_cap: Option<u64>, contract_cap: Option<u64>) -> Result<()> {
        instructions::lower_caps::handler(ctx, locker_cap, contract_cap)
    }

    /// The admin proposes higher caps, executable after the 7-day time lock (spec §5.12).
    pub fn propose_cap_raise(ctx: Context<CapRaiseAdmin>, locker_cap: u64, contract_cap: u64) -> Result<()> {
        instructions::propose_cap_raise::handler(ctx, locker_cap, contract_cap)
    }

    /// The admin applies a pending cap raise once its time lock has passed (spec §5.13).
    pub fn execute_cap_raise(ctx: Context<CapRaiseAdmin>) -> Result<()> {
        instructions::execute_cap_raise::handler(ctx)
    }

    /// The admin cancels a pending cap raise (spec §5.14).
    pub fn cancel_cap_raise(ctx: Context<CapRaiseAdmin>) -> Result<()> {
        instructions::cancel_cap_raise::handler(ctx)
    }

    /// The admin replaces the game server's settle key, at once (spec §5.16).
    pub fn set_settle_authority(ctx: Context<SetSettleAuthority>, new: Pubkey) -> Result<()> {
        instructions::set_settle_authority::handler(ctx, new)
    }

    /// The admin proposes a new treasury, behind the 7-day time lock (spec §5.18).
    pub fn propose_treasury_change(ctx: Context<TreasuryAdmin>, treasury: Pubkey) -> Result<()> {
        instructions::treasury_change::propose(ctx, treasury)
    }

    /// The admin applies a pending treasury change after its time lock (spec §5.18).
    pub fn execute_treasury_change(ctx: Context<TreasuryAdmin>) -> Result<()> {
        instructions::treasury_change::execute(ctx)
    }

    /// The admin cancels a pending treasury change (spec §5.18).
    pub fn cancel_treasury_change(ctx: Context<TreasuryAdmin>) -> Result<()> {
        instructions::treasury_change::cancel(ctx)
    }
}
