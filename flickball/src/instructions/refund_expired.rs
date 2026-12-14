//! `refund_expired` (spec §5.9, story 3.10): from a match's expiry on,
//! anyone can give each player their own stake back and close the Match
//! (its rent, and any lamports sent to it, back to whoever paid the rent).
//! This is what makes locked funds expire back to the players even if the
//! game server disappears. Works while paused.

use anchor_lang::prelude::*;

use crate::constants::{LOCKER_SEED, MATCH_SEED};
use crate::error::FlickballError;
use crate::events::MatchRefunded;
use crate::state::{Locker, Match};

/// Accounts of `refund_expired`. No signer is needed beyond whoever pays
/// the transaction fee: the money can only go back to the two players.
#[derive(Accounts)]
pub struct RefundExpired<'info> {
    /// The expired match, closed here; what is left after the stakes (its
    /// rent and any stray lamports) goes to `rent_payer`.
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

/// Gives each player their own stake back: both balances go up by the
/// stake, both lockers leave the match, and the lamports move from the
/// Match to the lockers. `total_user_funds` is unchanged (funds only move
/// from a match back to lockers). Shared with `void_match`.
///
/// # Errors
/// `MathOverflow` on a broken invariant (never expected).
pub fn refund_stakes<'info>(
    game: &Account<'info, Match>,
    locker_a: &mut Account<'info, Locker>,
    locker_b: &mut Account<'info, Locker>,
) -> Result<()> {
    let stake = game.stake;
    let pot = stake.checked_mul(2).ok_or(FlickballError::MathOverflow)?;
    for locker in [&mut *locker_a, &mut *locker_b] {
        locker.balance = locker.balance.checked_add(stake).ok_or(FlickballError::MathOverflow)?;
        locker.active_match = 0;
    }
    // The program owns all three accounts, so it moves the lamports itself
    // (checked); Anchor's `close` then sends the rest to the rent payer.
    game.sub_lamports(pot)?;
    locker_a.add_lamports(stake)?;
    locker_b.add_lamports(stake)?;
    Ok(())
}

/// Refunds an expired match and closes it.
///
/// # Errors
/// `NotExpired` before `expires_at`; see [`refund_stakes`].
pub fn handler(ctx: Context<RefundExpired>) -> Result<()> {
    let now = Clock::get()?.unix_timestamp;
    require!(now >= ctx.accounts.game.expires_at, FlickballError::NotExpired);
    refund_stakes(
        &ctx.accounts.game,
        &mut ctx.accounts.locker_a,
        &mut ctx.accounts.locker_b,
    )?;
    emit!(MatchRefunded {
        match_id: ctx.accounts.game.match_id
    });
    Ok(())
}
