//! `collect_fees` (spec §5.15, story 3.11): the admin moves collected match
//! fees from the fee vault to the treasury address stored in Config. Only
//! the vault can be debited, it keeps its rent, and the lamports can only
//! go to that treasury (invariant I6). Works while paused.

use anchor_lang::prelude::*;

use crate::constants::{CONFIG_SEED, FEE_VAULT_SEED};
use crate::error::FlickballError;
use crate::events::FeesCollected;
use crate::state::{Config, FeeVault};

/// Accounts of `collect_fees`.
#[derive(Accounts)]
pub struct CollectFees<'info> {
    /// Config: the admin and the treasury address.
    #[account(seeds = [CONFIG_SEED], bump = config.bump)]
    pub config: Account<'info, Config>,
    /// The admin (a Squads multisig on mainnet).
    #[account(address = config.admin @ FlickballError::Unauthorized)]
    pub admin: Signer<'info>,
    /// The fee vault, the only account debited.
    #[account(mut, seeds = [FEE_VAULT_SEED], bump = fee_vault.bump)]
    pub fee_vault: Account<'info, FeeVault>,
    /// CHECK: must be the treasury stored in Config (checked here); only receives lamports.
    /// It must be a plain wallet (owned by the System Program; a Squads vault is
    /// one), so fees can never be sent into a program account where they would be
    /// stuck, such as Config or a locker (security review finding L-1).
    #[account(
        mut,
        address = config.treasury @ FlickballError::Unauthorized,
        owner = anchor_lang::system_program::ID @ FlickballError::Unauthorized,
    )]
    pub treasury: UncheckedAccount<'info>,
}

/// The vault's counters after collecting `amount`: `(accrued, total_collected)`.
///
/// # Errors
/// `ZeroAmount` for 0, `InsufficientFees` above `accrued`, `MathOverflow`
/// if the lifetime total would overflow (never expected).
pub fn after_collecting(vault: &FeeVault, amount: u64) -> Result<(u64, u64)> {
    require!(amount > 0, FlickballError::ZeroAmount);
    let accrued = vault
        .accrued
        .checked_sub(amount)
        .ok_or(FlickballError::InsufficientFees)?;
    let total = vault
        .total_collected
        .checked_add(amount)
        .ok_or(FlickballError::MathOverflow)?;
    Ok((accrued, total))
}

/// Sends `amount` lamports of collected fees to the treasury.
///
/// # Errors
/// See [`after_collecting`]; `Unauthorized` for a signer other than the
/// admin or a destination other than the treasury.
pub fn handler(ctx: Context<CollectFees>, amount: u64) -> Result<()> {
    let (accrued, total) = after_collecting(&ctx.accounts.fee_vault, amount)?;
    ctx.accounts.fee_vault.accrued = accrued;
    ctx.accounts.fee_vault.total_collected = total;
    // Records first, lamports last. `accrued` is what is above the vault's
    // rent, so the rent stays.
    ctx.accounts.fee_vault.sub_lamports(amount)?;
    ctx.accounts.treasury.add_lamports(amount)?;
    emit!(FeesCollected {
        amount,
        treasury: ctx.accounts.config.treasury
    });
    Ok(())
}
