//! `deposit` (spec §5.2, story 3.5): a player moves SOL from their wallet
//! into their own locker. Blocked while paused (emergency stop, §5.10) and
//! limited by the locker cap and the contract cap; landing exactly on a cap
//! is allowed.

use anchor_lang::prelude::*;
use anchor_lang::system_program::{transfer, Transfer};

use crate::constants::{CONFIG_SEED, LOCKER_SEED};
use crate::error::FlickballError;
use crate::events::Deposited;
use crate::state::{Config, Locker};

/// Accounts of `deposit`.
#[derive(Accounts)]
pub struct Deposit<'info> {
    /// The locker's owner; the SOL comes from this wallet.
    #[account(mut)]
    pub owner: Signer<'info>,
    /// Config: the pause flag, the caps and the total of user funds.
    #[account(mut, seeds = [CONFIG_SEED], bump = config.bump)]
    pub config: Account<'info, Config>,
    /// The signer's own locker: its address comes from the signer and its
    /// stored owner must match, so nobody deposits into a locker that isn't theirs.
    #[account(
        mut,
        seeds = [LOCKER_SEED, owner.key().as_ref()],
        bump = locker.bump,
        has_one = owner @ FlickballError::Unauthorized,
    )]
    pub locker: Account<'info, Locker>,
    /// Moves the SOL.
    pub system_program: Program<'info, System>,
}

/// The locker balance and the contract total after depositing `amount`.
///
/// # Errors
/// `Paused` while paused; `ZeroAmount` for 0; `LockerCapExceeded` or
/// `ContractCapExceeded` above a cap; `MathOverflow` if a sum overflows.
pub fn new_totals(config: &Config, balance: u64, amount: u64) -> Result<(u64, u64)> {
    require!(!config.paused, FlickballError::Paused);
    require!(amount > 0, FlickballError::ZeroAmount);
    let balance = balance.checked_add(amount).ok_or(FlickballError::MathOverflow)?;
    require!(balance <= config.locker_cap, FlickballError::LockerCapExceeded);
    let total = config
        .total_user_funds
        .checked_add(amount)
        .ok_or(FlickballError::MathOverflow)?;
    require!(total <= config.contract_cap, FlickballError::ContractCapExceeded);
    Ok((balance, total))
}

/// Moves `amount` lamports from the owner's wallet into their locker.
///
/// # Errors
/// See [`new_totals`]; the transfer fails if the wallet lacks the SOL.
pub fn handler(ctx: Context<Deposit>, amount: u64) -> Result<()> {
    let (balance, total) = new_totals(&ctx.accounts.config, ctx.accounts.locker.balance, amount)?;
    // State first, then the transfer: nothing reads the accounts after the
    // CPI, and if the transfer fails the whole instruction is undone.
    ctx.accounts.locker.balance = balance;
    ctx.accounts.config.total_user_funds = total;
    emit!(Deposited {
        owner: ctx.accounts.owner.key(),
        amount,
        balance
    });
    transfer(
        CpiContext::new(
            ctx.accounts.system_program.key(),
            Transfer {
                from: ctx.accounts.owner.to_account_info(),
                to: ctx.accounts.locker.to_account_info(),
            },
        ),
        amount,
    )
}
