//! Treasury change (spec §5.18, story 3.18a): the admin replaces the
//! address that receives collected fees, e.g. if the treasury key is lost.
//! Same pattern as the cap raise: `propose_treasury_change` starts a public
//! 7-day time lock, `execute_treasury_change` applies it once that has
//! passed, and `cancel_treasury_change` withdraws it. Only future
//! `collect_fees` go to the new address; no user funds are touched.

use anchor_lang::prelude::*;

use crate::constants::{CAP_RAISE_DELAY_SECS, CONFIG_SEED};
use crate::error::FlickballError;
use crate::events::{TreasuryChangeCancelled, TreasuryChangeProposed, TreasuryChanged};
use crate::state::{Config, TreasuryChange};

/// Accounts of the treasury-change instructions (propose, execute, cancel).
#[derive(Accounts)]
pub struct TreasuryAdmin<'info> {
    /// Config, which holds the treasury and the pending change.
    #[account(mut, seeds = [CONFIG_SEED], bump = config.bump)]
    pub config: Account<'info, Config>,
    /// The admin (a Squads multisig on mainnet).
    #[account(address = config.admin @ FlickballError::Unauthorized)]
    pub admin: Signer<'info>,
}

/// The change to `treasury` proposed at `now`.
///
/// # Errors
/// `ChangePending` if a change already exists; `AlreadyInState` if
/// `treasury` is the current one; `MathOverflow` if the time lock end
/// overflows (never expected).
pub fn change(config: &Config, treasury: Pubkey, now: i64) -> Result<TreasuryChange> {
    require!(config.pending_treasury.is_none(), FlickballError::ChangePending);
    require!(treasury != config.treasury, FlickballError::AlreadyInState);
    let executable_at = now
        .checked_add(CAP_RAISE_DELAY_SECS)
        .ok_or(FlickballError::MathOverflow)?;
    Ok(TreasuryChange {
        treasury,
        executable_at,
    })
}

/// `propose_treasury_change`: stores the change and announces it.
///
/// # Errors
/// See [`change`]; `Unauthorized` unless the admin signs.
pub fn propose(ctx: Context<TreasuryAdmin>, treasury: Pubkey) -> Result<()> {
    let now = Clock::get()?.unix_timestamp;
    let pending = change(&ctx.accounts.config, treasury, now)?;
    ctx.accounts.config.pending_treasury = Some(pending);
    emit!(TreasuryChangeProposed {
        treasury,
        executable_at: pending.executable_at
    });
    Ok(())
}

/// `execute_treasury_change`: applies the pending change once its time lock
/// has passed, and clears it.
///
/// # Errors
/// `NoPendingChange` if there is none; `TimelockActive` before its
/// `executable_at`; `Unauthorized` unless the admin signs.
pub fn execute(ctx: Context<TreasuryAdmin>) -> Result<()> {
    let pending = ctx
        .accounts
        .config
        .pending_treasury
        .ok_or(FlickballError::NoPendingChange)?;
    let now = Clock::get()?.unix_timestamp;
    require!(now >= pending.executable_at, FlickballError::TimelockActive);
    let config = &mut ctx.accounts.config;
    let old = config.treasury;
    config.treasury = pending.treasury;
    config.pending_treasury = None;
    emit!(TreasuryChanged {
        old,
        new: pending.treasury
    });
    Ok(())
}

/// `cancel_treasury_change`: clears the pending change, which can then never
/// be executed.
///
/// # Errors
/// `NoPendingChange` if there is none; `Unauthorized` unless the admin signs.
pub fn cancel(ctx: Context<TreasuryAdmin>) -> Result<()> {
    require!(
        ctx.accounts.config.pending_treasury.is_some(),
        FlickballError::NoPendingChange
    );
    ctx.accounts.config.pending_treasury = None;
    emit!(TreasuryChangeCancelled {});
    Ok(())
}
