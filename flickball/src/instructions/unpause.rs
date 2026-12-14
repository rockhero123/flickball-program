//! `unpause` (spec §5.10, story 3.13): the admin allows new matches and
//! deposits again after the emergency stop. Caps were never touched, so
//! everything works again at once, with no timelock.

use anchor_lang::prelude::*;

use crate::events::Unpaused;
use crate::instructions::pause::{set_paused, SetPaused};

/// Unpauses the contract (same accounts as `pause`).
///
/// # Errors
/// `Unauthorized` unless the admin signs; `AlreadyInState` if not paused.
pub fn handler(ctx: Context<SetPaused>) -> Result<()> {
    set_paused(&mut ctx.accounts.config, false)?;
    emit!(Unpaused {});
    Ok(())
}
