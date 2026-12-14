//! The program's instructions, one module per instruction (spec §5).

// Anchor's `#[program]` needs every instruction module's generated items in
// scope, hence the globs below. Helpers with the same name in several
// modules (`handler`, `new_totals`) are always called by full path
// (`instructions::<name>::handler`), so the shared names are harmless.
#![allow(ambiguous_glob_reexports)]

pub mod cancel_cap_raise;
pub mod close_locker;
pub mod collect_fees;
pub mod create_locker;
pub mod deposit;
pub mod execute_cap_raise;
pub mod initialize;
pub mod lower_caps;
pub mod open_match;
pub mod pause;
pub mod propose_cap_raise;
pub mod refund_expired;
pub mod set_settle_authority;
pub mod settle_match;
pub mod treasury_change;
pub mod unpause;
pub mod void_match;
pub mod withdraw;

pub use close_locker::*;
pub use collect_fees::*;
pub use create_locker::*;
pub use deposit::*;
pub use initialize::*;
pub use lower_caps::*;
pub use open_match::*;
pub use pause::*;
pub use propose_cap_raise::*;
pub use refund_expired::*;
pub use set_settle_authority::*;
pub use settle_match::*;
pub use treasury_change::*;
pub use void_match::*;
pub use withdraw::*;
