//! `propose_cap_raise` (spec §5.12, story 3.15): the admin proposes higher
//! caps. Raising adds risk, so it waits a public 7-day time lock: the
//! proposal is an on-chain event, and players who disagree have a week to
//! withdraw before `execute_cap_raise` (3.16) can apply it. One pending
//! proposal at a time; `cancel_cap_raise` (3.17) withdraws it.

use anchor_lang::prelude::*;

use crate::constants::{CAP_RAISE_DELAY_SECS, CONFIG_SEED};
use crate::error::FlickballError;
use crate::events::CapRaiseProposed;
use crate::state::{CapRaise, Config};

/// Accounts of the cap-raise instructions (propose, execute, cancel).
#[derive(Accounts)]
pub struct CapRaiseAdmin<'info> {
    /// Config, which holds the caps and the pending proposal.
    #[account(mut, seeds = [CONFIG_SEED], bump = config.bump)]
    pub config: Account<'info, Config>,
    /// The admin (a Squads multisig on mainnet).
    #[account(address = config.admin @ FlickballError::Unauthorized)]
    pub admin: Signer<'info>,
}

/// The proposal for `locker_cap` and `contract_cap` made at `now`.
///
/// # Errors
/// `RaisePending` if a proposal already exists; `NotARaise` unless both
/// values are at least the current caps and one is higher; `MathOverflow`
/// if the time lock end overflows (never expected).
pub fn proposal(config: &Config, locker_cap: u64, contract_cap: u64, now: i64) -> Result<CapRaise> {
    require!(config.pending_raise.is_none(), FlickballError::RaisePending);
    require!(
        locker_cap >= config.locker_cap
            && contract_cap >= config.contract_cap
            && (locker_cap > config.locker_cap || contract_cap > config.contract_cap),
        FlickballError::NotARaise
    );
    let executable_at = now
        .checked_add(CAP_RAISE_DELAY_SECS)
        .ok_or(FlickballError::MathOverflow)?;
    Ok(CapRaise {
        locker_cap,
        contract_cap,
        executable_at,
    })
}

/// Stores the proposal and announces it.
///
/// # Errors
/// See [`proposal`]; `Unauthorized` unless the admin signs.
pub fn handler(ctx: Context<CapRaiseAdmin>, locker_cap: u64, contract_cap: u64) -> Result<()> {
    let now = Clock::get()?.unix_timestamp;
    let raise = proposal(&ctx.accounts.config, locker_cap, contract_cap, now)?;
    ctx.accounts.config.pending_raise = Some(raise);
    emit!(CapRaiseProposed {
        locker_cap,
        contract_cap,
        executable_at: raise.executable_at
    });
    Ok(())
}
