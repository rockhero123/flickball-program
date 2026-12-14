//! `settle_match` (spec §5.7, story 3.9): the settle authority names the
//! winner of an open match before it expires. The winner's locker receives
//! the pot minus the fee, the fee vault the fee, and the Match account is
//! closed (its rent, and any lamports sent to it, back to whoever paid the
//! rent). Works while paused, so matches in progress can still finish.

use anchor_lang::prelude::*;

use crate::constants::{BPS_DENOMINATOR, CONFIG_SEED, FEE_VAULT_SEED, LOCKER_SEED, MATCH_SEED};
use crate::error::FlickballError;
use crate::events::MatchSettled;
use crate::state::{Config, FeeVault, Locker, Match};

/// Accounts of `settle_match`.
#[derive(Accounts)]
pub struct SettleMatch<'info> {
    /// Config: the settle authority, and the total of user funds (less the fee).
    #[account(mut, seeds = [CONFIG_SEED], bump = config.bump)]
    pub config: Account<'info, Config>,
    /// The current settle authority (the game server).
    #[account(address = config.settle_authority @ FlickballError::Unauthorized)]
    pub settle_authority: Signer<'info>,
    /// The match, closed here; what is left after the pot (its rent and any
    /// stray lamports) goes to `rent_payer`.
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
    /// The fee vault, which receives the fee.
    #[account(mut, seeds = [FEE_VAULT_SEED], bump = fee_vault.bump)]
    pub fee_vault: Account<'info, FeeVault>,
    /// CHECK: the wallet that paid the match's rent (must equal `game.rent_payer`, checked above); only receives lamports.
    #[account(mut)]
    pub rent_payer: UncheckedAccount<'info>,
}

/// The winner's prize and the fee for a match of `stake` each, split exactly:
/// `fee = 2 × stake × fee_bps / 10,000` (rounded down), `prize = pot − fee`.
///
/// # Errors
/// `MathOverflow` if the pot overflows (never with real stakes).
pub fn split_pot(stake: u64, fee_bps: u16) -> Result<(u64, u64)> {
    let pot = stake.checked_mul(2).ok_or(FlickballError::MathOverflow)?;
    let fee = u128::from(pot)
        .checked_mul(u128::from(fee_bps))
        .and_then(|v| v.checked_div(u128::from(BPS_DENOMINATOR)))
        .ok_or(FlickballError::MathOverflow)?;
    let fee = u64::try_from(fee).map_err(|_| FlickballError::MathOverflow)?;
    let prize = pot.checked_sub(fee).ok_or(FlickballError::MathOverflow)?;
    Ok((prize, fee))
}

/// Pays the match out to `winner` and closes it.
///
/// # Errors
/// `MatchExpired` from `expires_at` on (it can then only be refunded);
/// `NotAPlayer` unless `winner` is one of the two players; `MathOverflow`
/// on a broken invariant (never expected).
pub fn handler(ctx: Context<SettleMatch>, winner: Pubkey) -> Result<()> {
    let now = Clock::get()?.unix_timestamp;
    let game = &ctx.accounts.game;
    require!(now < game.expires_at, FlickballError::MatchExpired);
    require!(
        winner == game.player_a || winner == game.player_b,
        FlickballError::NotAPlayer
    );
    let (prize, fee) = split_pot(game.stake, game.fee_bps)?;
    let match_id = game.match_id;

    let winner_locker = if winner == game.player_a {
        &mut ctx.accounts.locker_a
    } else {
        &mut ctx.accounts.locker_b
    };
    // The prize may take the balance above the locker cap: caps only limit deposits.
    winner_locker.balance = winner_locker
        .balance
        .checked_add(prize)
        .ok_or(FlickballError::MathOverflow)?;
    ctx.accounts.locker_a.active_match = 0;
    ctx.accounts.locker_b.active_match = 0;
    ctx.accounts.fee_vault.accrued = ctx
        .accounts
        .fee_vault
        .accrued
        .checked_add(fee)
        .ok_or(FlickballError::MathOverflow)?;
    ctx.accounts.config.total_user_funds = ctx
        .accounts
        .config
        .total_user_funds
        .checked_sub(fee)
        .ok_or(FlickballError::MathOverflow)?;

    // The program owns all these accounts, so it moves the lamports itself
    // (checked); Anchor's `close` then sends the rest to the rent payer.
    let pot = prize.checked_add(fee).ok_or(FlickballError::MathOverflow)?;
    ctx.accounts.game.sub_lamports(pot)?;
    if winner == ctx.accounts.locker_a.owner {
        ctx.accounts.locker_a.add_lamports(prize)?;
    } else {
        ctx.accounts.locker_b.add_lamports(prize)?;
    }
    ctx.accounts.fee_vault.add_lamports(fee)?;
    emit!(MatchSettled {
        match_id,
        winner,
        prize,
        fee
    });
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_pot_is_split_exactly() -> Result<()> {
        // 10 % of a 2 × 0.0176 SOL pot.
        assert_eq!(split_pot(17_650_000, 1_000)?, (31_770_000, 3_530_000));
        // Rounded down: the odd lamport goes to the winner.
        assert_eq!(split_pot(5, 1_000)?, (9, 1));
        assert_eq!(split_pot(1, 1_000)?, (2, 0));
        assert_eq!(split_pot(1_000, 0)?, (2_000, 0));
        // The largest stake whose pot still fits in a u64.
        for stake in [1u64, 7, 999, 123_456_789, 9_223_372_036_854_775_807] {
            for bps in [0u16, 1, 999, 1_000] {
                let (prize, fee) = split_pot(stake, bps)?;
                assert_eq!(u128::from(prize) + u128::from(fee), u128::from(stake) * 2);
                assert!(u128::from(fee) * 10_000 <= u128::from(stake) * 2 * u128::from(bps));
            }
        }
        assert!(split_pot(u64::MAX, 1_000).is_err());
        Ok(())
    }
}
