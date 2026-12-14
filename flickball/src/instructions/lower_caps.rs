//! `lower_caps` (spec §5.11, story 3.14): the admin lowers the locker cap
//! and/or the contract cap, with immediate effect. Lowering only adds
//! safety, so it needs no timelock; raising goes through the 7-day
//! proposal (stories 3.15-3.17). Caps only limit future deposits:
//! balances already above a new cap are untouched.

use anchor_lang::prelude::*;

use crate::constants::CONFIG_SEED;
use crate::error::FlickballError;
use crate::events::CapsLowered;
use crate::state::Config;

/// Accounts of `lower_caps`.
#[derive(Accounts)]
pub struct LowerCaps<'info> {
    /// Config, whose caps change.
    #[account(mut, seeds = [CONFIG_SEED], bump = config.bump)]
    pub config: Account<'info, Config>,
    /// The admin (a Squads multisig on mainnet).
    #[account(address = config.admin @ FlickballError::Unauthorized)]
    pub admin: Signer<'info>,
}

/// The caps after lowering: each given value must not exceed the current
/// one, and at least one must be given. `(locker_cap, contract_cap)`.
///
/// # Errors
/// `NotALowering` if a value is higher than the current cap, or none is given.
pub fn lowered(config: &Config, locker_cap: Option<u64>, contract_cap: Option<u64>) -> Result<(u64, u64)> {
    require!(
        locker_cap.is_some() || contract_cap.is_some(),
        FlickballError::NotALowering
    );
    let locker = locker_cap.unwrap_or(config.locker_cap);
    let contract = contract_cap.unwrap_or(config.contract_cap);
    require!(
        locker <= config.locker_cap && contract <= config.contract_cap,
        FlickballError::NotALowering
    );
    Ok((locker, contract))
}

/// Lowers the given caps.
///
/// # Errors
/// See [`lowered`]; `Unauthorized` unless the admin signs.
pub fn handler(ctx: Context<LowerCaps>, locker_cap: Option<u64>, contract_cap: Option<u64>) -> Result<()> {
    let (locker, contract) = lowered(&ctx.accounts.config, locker_cap, contract_cap)?;
    ctx.accounts.config.locker_cap = locker;
    ctx.accounts.config.contract_cap = contract;
    emit!(CapsLowered {
        locker_cap: locker,
        contract_cap: contract
    });
    Ok(())
}
