//! `set_settle_authority` (spec §5.16, story 3.18): the admin replaces the
//! game server's settle key, with immediate effect, for key rotation or if
//! the key is compromised. From then on the old key can no longer open,
//! settle or void matches. Matches in progress keep their rent payer and
//! can still be settled by the new key or refunded after expiry.

use anchor_lang::prelude::*;

use crate::constants::CONFIG_SEED;
use crate::error::FlickballError;
use crate::events::SettleAuthorityChanged;
use crate::state::Config;

/// Accounts of `set_settle_authority`.
#[derive(Accounts)]
pub struct SetSettleAuthority<'info> {
    /// Config, whose settle authority changes.
    #[account(mut, seeds = [CONFIG_SEED], bump = config.bump)]
    pub config: Account<'info, Config>,
    /// The admin (a Squads multisig on mainnet).
    #[account(address = config.admin @ FlickballError::Unauthorized)]
    pub admin: Signer<'info>,
}

/// Replaces the settle authority with `new`.
///
/// # Errors
/// `AlreadyInState` if `new` is the current key; `Unauthorized` unless the
/// admin signs.
pub fn handler(ctx: Context<SetSettleAuthority>, new: Pubkey) -> Result<()> {
    let old = ctx.accounts.config.settle_authority;
    require!(new != old, FlickballError::AlreadyInState);
    ctx.accounts.config.settle_authority = new;
    emit!(SettleAuthorityChanged { old, new });
    Ok(())
}
