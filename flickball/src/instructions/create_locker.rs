//! `create_locker` (spec §5.1, story 3.4): a player creates their own locker,
//! an address derived from their wallet, and pays its rent. Works while
//! paused: it moves no money in.

use anchor_lang::prelude::*;

use crate::constants::{ACCOUNT_VERSION, CONFIG_SEED, LOCKER_SEED};
use crate::events::LockerCreated;
use crate::state::{sizes, Config, Locker};

/// Accounts of `create_locker`.
#[derive(Accounts)]
pub struct CreateLocker<'info> {
    /// The wallet the locker belongs to; pays its rent.
    #[account(mut)]
    pub owner: Signer<'info>,
    /// Config, so lockers exist only once the program is initialized.
    #[account(seeds = [CONFIG_SEED], bump = config.bump)]
    pub config: Account<'info, Config>,
    /// The locker, created here. Its address comes from the signer, so
    /// nobody can create one for another wallet, and a second call fails
    /// because it already exists.
    #[account(init, payer = owner, space = sizes::LOCKER, seeds = [LOCKER_SEED, owner.key().as_ref()], bump)]
    pub locker: Account<'info, Locker>,
    /// Creates the account.
    pub system_program: Program<'info, System>,
}

/// Creates the signer's locker with nothing in it.
///
/// # Errors
/// None of its own; Anchor rejects a missing Config or an existing locker.
pub fn handler(ctx: Context<CreateLocker>) -> Result<()> {
    let owner = ctx.accounts.owner.key();
    ctx.accounts.locker.set_inner(Locker {
        version: ACCOUNT_VERSION,
        bump: ctx.bumps.locker,
        owner,
        balance: 0,
        active_match: 0,
        last_match_id: 0,
        last_opened_at: 0,
        reserved: [0; 32],
    });
    emit!(LockerCreated { owner });
    Ok(())
}
