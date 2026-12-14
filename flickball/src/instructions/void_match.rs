//! `void_match` (spec §5.8, story 3.10a): before a match expires, the game
//! server (or the admin, while paused) gives each player their own stake
//! back with no fee, for a match the server cannot finish (it restarted,
//! hit a bug, or stopped for maintenance), so players don't wait for
//! expiry. Never used for a played match: every played match has a winner.

use anchor_lang::prelude::*;

use crate::constants::{CONFIG_SEED, LOCKER_SEED, MATCH_SEED};
use crate::error::FlickballError;
use crate::events::MatchVoided;
use crate::instructions::refund_expired::refund_stakes;
use crate::state::{Config, Locker, Match};

/// Accounts of `void_match`: those of `refund_expired`, plus Config (read
/// only) and the signing authority.
#[derive(Accounts)]
pub struct VoidMatch<'info> {
    /// Config: who may void (settle authority; admin while paused).
    #[account(seeds = [CONFIG_SEED], bump = config.bump)]
    pub config: Account<'info, Config>,
    /// The settle authority, or the admin while the contract is paused.
    pub authority: Signer<'info>,
    /// The match, closed here; what is left after the stakes (its rent and
    /// any stray lamports) goes to `rent_payer`.
    #[account(
        mut,
        seeds = [MATCH_SEED, game.match_id.to_le_bytes().as_ref()],
        bump = game.bump,
        has_one = rent_payer @ FlickballError::Unauthorized,
        close = rent_payer,
    )]
    pub game: Account<'info, Match>,
    /// Player A's locker.
    #[account(
        mut,
        seeds = [LOCKER_SEED, game.player_a.as_ref()],
        bump = locker_a.bump,
        constraint = locker_a.owner == game.player_a @ FlickballError::Unauthorized,
    )]
    pub locker_a: Account<'info, Locker>,
    /// Player B's locker.
    #[account(
        mut,
        seeds = [LOCKER_SEED, game.player_b.as_ref()],
        bump = locker_b.bump,
        constraint = locker_b.owner == game.player_b @ FlickballError::Unauthorized,
    )]
    pub locker_b: Account<'info, Locker>,
    /// CHECK: the wallet that paid the match's rent (must equal `game.rent_payer`, checked above); only receives lamports.
    #[account(mut)]
    pub rent_payer: UncheckedAccount<'info>,
}

/// Whether `signer` may void a match under `config`: always the settle
/// authority; the admin only while paused (the emergency stop).
#[must_use]
pub fn may_void(config: &Config, signer: &Pubkey) -> bool {
    *signer == config.settle_authority || (config.paused && *signer == config.admin)
}

/// Voids an open match before its expiry and closes it.
///
/// # Errors
/// `Unauthorized` for any other signer; `MatchExpired` from `expires_at` on
/// (then `refund_expired` is the way); see [`refund_stakes`].
pub fn handler(ctx: Context<VoidMatch>) -> Result<()> {
    require!(
        may_void(&ctx.accounts.config, ctx.accounts.authority.key),
        FlickballError::Unauthorized
    );
    let now = Clock::get()?.unix_timestamp;
    require!(now < ctx.accounts.game.expires_at, FlickballError::MatchExpired);
    refund_stakes(
        &ctx.accounts.game,
        &mut ctx.accounts.locker_a,
        &mut ctx.accounts.locker_b,
    )?;
    emit!(MatchVoided {
        match_id: ctx.accounts.game.match_id
    });
    Ok(())
}
