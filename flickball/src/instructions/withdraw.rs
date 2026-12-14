//! `withdraw` (spec §5.3, story 3.6): the owner takes any amount up to their
//! available balance back to their wallet. Never blocked by the pause flag
//! or the caps (guarantee G2): withdrawals always work. Rent and stakes
//! locked in a match are never part of the balance, so they can't leave.

use anchor_lang::prelude::*;

use crate::constants::{CONFIG_SEED, LOCKER_SEED};
use crate::error::FlickballError;
use crate::events::Withdrawn;
use crate::state::{Config, Locker};

/// Accounts of `withdraw`.
#[derive(Accounts)]
pub struct Withdraw<'info> {
    /// The locker's owner; the SOL goes back to this wallet.
    #[account(mut)]
    pub owner: Signer<'info>,
    /// Config: the total of user funds goes down by the amount.
    #[account(mut, seeds = [CONFIG_SEED], bump = config.bump)]
    pub config: Account<'info, Config>,
    /// The signer's own locker: its address comes from the signer and its
    /// stored owner must match, so only the owner can withdraw.
    #[account(
        mut,
        seeds = [LOCKER_SEED, owner.key().as_ref()],
        bump = locker.bump,
        has_one = owner @ FlickballError::Unauthorized,
    )]
    pub locker: Account<'info, Locker>,
}

/// The locker balance and the contract total after withdrawing `amount`.
///
/// # Errors
/// `ZeroAmount` for 0; `InsufficientBalance` above the available balance;
/// `MathOverflow` if the contract total would go below zero (a broken
/// invariant, never expected).
pub fn new_totals(config: &Config, balance: u64, amount: u64) -> Result<(u64, u64)> {
    require!(amount > 0, FlickballError::ZeroAmount);
    let balance = balance.checked_sub(amount).ok_or(FlickballError::InsufficientBalance)?;
    let total = config
        .total_user_funds
        .checked_sub(amount)
        .ok_or(FlickballError::MathOverflow)?;
    Ok((balance, total))
}

/// Moves `amount` lamports from the owner's locker back to their wallet.
///
/// # Errors
/// See [`new_totals`].
pub fn handler(ctx: Context<Withdraw>, amount: u64) -> Result<()> {
    let (balance, total) = new_totals(&ctx.accounts.config, ctx.accounts.locker.balance, amount)?;
    ctx.accounts.locker.balance = balance;
    ctx.accounts.config.total_user_funds = total;
    // The program owns the locker, so it moves the lamports itself (checked);
    // the locker keeps at least its rent because rent is never balance.
    ctx.accounts.locker.sub_lamports(amount)?;
    ctx.accounts.owner.add_lamports(amount)?;
    emit!(Withdrawn {
        owner: ctx.accounts.owner.key(),
        amount,
        balance
    });
    Ok(())
}
