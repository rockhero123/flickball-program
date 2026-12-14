//! `pause` (spec §5.10, story 3.12): the emergency stop. The admin blocks
//! new matches and new deposits in one call (`unpause` allows them again).
//! Nothing else reads the flag: withdrawals, closing lockers, settlements,
//! refunds and fee collection keep working, and caps are untouched, so
//! unpausing restores everything at once.

use anchor_lang::prelude::*;

use crate::constants::CONFIG_SEED;
use crate::error::FlickballError;
use crate::events::Paused;
use crate::state::Config;

/// Accounts of `pause` and `unpause`.
#[derive(Accounts)]
pub struct SetPaused<'info> {
    /// Config, whose `paused` flag changes.
    #[account(mut, seeds = [CONFIG_SEED], bump = config.bump)]
    pub config: Account<'info, Config>,
    /// The admin (a Squads multisig on mainnet).
    #[account(address = config.admin @ FlickballError::Unauthorized)]
    pub admin: Signer<'info>,
}

/// Sets the flag to `paused`.
///
/// # Errors
/// `AlreadyInState` if it already has that value.
pub fn set_paused(config: &mut Config, paused: bool) -> Result<()> {
    require!(config.paused != paused, FlickballError::AlreadyInState);
    config.paused = paused;
    Ok(())
}

/// Pauses the contract.
///
/// # Errors
/// `Unauthorized` unless the admin signs; `AlreadyInState` if already paused.
pub fn handler(ctx: Context<SetPaused>) -> Result<()> {
    set_paused(&mut ctx.accounts.config, true)?;
    emit!(Paused {});
    Ok(())
}
