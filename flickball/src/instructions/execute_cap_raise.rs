//! `execute_cap_raise` (spec §5.13, story 3.16): once the 7-day time lock
//! of a pending proposal has passed, the admin applies it. Both caps take
//! exactly the proposal's values (even if they were lowered meanwhile) and
//! the proposal is cleared.

use anchor_lang::prelude::*;

use crate::error::FlickballError;
use crate::events::CapsRaised;
use crate::instructions::propose_cap_raise::CapRaiseAdmin;

/// Applies the pending proposal.
///
/// # Errors
/// `NoPendingRaise` if there is none; `TimelockActive` before its
/// `executable_at`; `Unauthorized` unless the admin signs.
pub fn handler(ctx: Context<CapRaiseAdmin>) -> Result<()> {
    let raise = ctx
        .accounts
        .config
        .pending_raise
        .ok_or(FlickballError::NoPendingRaise)?;
    let now = Clock::get()?.unix_timestamp;
    require!(now >= raise.executable_at, FlickballError::TimelockActive);
    let config = &mut ctx.accounts.config;
    config.locker_cap = raise.locker_cap;
    config.contract_cap = raise.contract_cap;
    config.pending_raise = None;
    emit!(CapsRaised {
        locker_cap: raise.locker_cap,
        contract_cap: raise.contract_cap
    });
    Ok(())
}
