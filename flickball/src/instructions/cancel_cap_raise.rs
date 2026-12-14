//! `cancel_cap_raise` (spec §5.14, story 3.17): the admin withdraws a
//! pending cap-raise proposal. A cancelled proposal can never be executed;
//! raising again needs a new proposal and a new 7-day time lock.

use anchor_lang::prelude::*;

use crate::error::FlickballError;
use crate::events::CapRaiseCancelled;
use crate::instructions::propose_cap_raise::CapRaiseAdmin;

/// Clears the pending proposal.
///
/// # Errors
/// `NoPendingRaise` if there is none; `Unauthorized` unless the admin signs.
pub fn handler(ctx: Context<CapRaiseAdmin>) -> Result<()> {
    require!(
        ctx.accounts.config.pending_raise.is_some(),
        FlickballError::NoPendingRaise
    );
    ctx.accounts.config.pending_raise = None;
    emit!(CapRaiseCancelled {});
    Ok(())
}
