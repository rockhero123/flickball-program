//! `close_locker` (spec §5.4, story 3.7): the owner closes their locker and
//! every lamport in it (balance, rent and stray lamports) goes back to their
//! wallet. Refused while the locker is in a match, and for 5 minutes after
//! its last match opened (replay protection). Works while paused.

use anchor_lang::prelude::*;

use crate::constants::{CONFIG_SEED, LOCKER_SEED, MAX_ACCEPT_WINDOW_SECS};
use crate::error::FlickballError;
use crate::events::LockerClosed;
use crate::state::{Config, Locker};

/// Accounts of `close_locker`.
#[derive(Accounts)]
pub struct CloseLocker<'info> {
    /// The locker's owner; receives every lamport in it.
    #[account(mut)]
    pub owner: Signer<'info>,
    /// Config: the total of user funds goes down by the locker's balance.
    #[account(mut, seeds = [CONFIG_SEED], bump = config.bump)]
    pub config: Account<'info, Config>,
    /// The signer's own locker, closed here: its address comes from the
    /// signer, its stored owner must match, and all its lamports go to the owner.
    #[account(
        mut,
        seeds = [LOCKER_SEED, owner.key().as_ref()],
        bump = locker.bump,
        has_one = owner @ FlickballError::Unauthorized,
        close = owner,
    )]
    pub locker: Account<'info, Locker>,
}

/// Checks the locker may close at `now` and returns the contract total
/// without its balance.
///
/// # Errors
/// `MatchInProgress` while it has stakes in a match; `CloseTooSoon` up to
/// [`MAX_ACCEPT_WINDOW_SECS`] after its last match opened, so no acceptance
/// it signed can still open a match once a new locker starts its match ids
/// from 0 again; `MathOverflow` if the total would go below zero (a broken
/// invariant, never expected).
pub fn check_close(config: &Config, locker: &Locker, now: i64) -> Result<u64> {
    require!(locker.active_match == 0, FlickballError::MatchInProgress);
    // A locker that never entered a match (last_opened_at = 0) has nothing to replay.
    if locker.last_opened_at != 0 {
        let free_at = locker
            .last_opened_at
            .checked_add(MAX_ACCEPT_WINDOW_SECS)
            .ok_or(FlickballError::MathOverflow)?;
        require!(now > free_at, FlickballError::CloseTooSoon);
    }
    let total = config
        .total_user_funds
        .checked_sub(locker.balance)
        .ok_or(FlickballError::MathOverflow)?;
    Ok(total)
}

/// Closes the owner's locker; Anchor's `close` moves all its lamports to the owner.
///
/// # Errors
/// See [`check_close`].
pub fn handler(ctx: Context<CloseLocker>) -> Result<()> {
    let now = Clock::get()?.unix_timestamp;
    let total = check_close(&ctx.accounts.config, &ctx.accounts.locker, now)?;
    ctx.accounts.config.total_user_funds = total;
    let returned = ctx.accounts.locker.to_account_info().lamports();
    emit!(LockerClosed {
        owner: ctx.accounts.owner.key(),
        returned
    });
    Ok(())
}
