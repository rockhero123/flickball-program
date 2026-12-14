//! Story 3.17, `cancel_cap_raise` (spec §5.14): the admin withdraws a
//! pending cap-raise proposal; a cancelled proposal can never be executed,
//! and raising again needs a new proposal with a new 7-day time lock. Not
//! without a proposal; only the admin. Invariants after every step.

use flickball::constants::CAP_RAISE_DELAY_SECS;
use flickball::error::FlickballError;
use flickball::events::CapRaiseCancelled;
use flickball::state::Config;
use flickball_tests::{
    cancel_cap_raise_ix, code, config_pda, custom_error, events, execute_cap_raise_ix, propose_cap_raise_ix,
    settle_authority, Harness, SOL,
};
use solana_keypair::Keypair;
use solana_signer::Signer;

type TestResult = Result<(), String>;

/// A pending proposal doubling both caps, the admin, and the old caps.
fn proposed() -> Result<(Harness, Keypair, u64, u64), String> {
    let (mut h, _) = Harness::initialized()?;
    let admin = h.take_admin()?;
    let c: Config = h.read(&config_pda())?;
    h.send(
        &[propose_cap_raise_ix(
            admin.pubkey(),
            c.locker_cap * 2,
            c.contract_cap * 2,
        )],
        &[&admin],
    )
    .map_err(|e| format!("propose failed: {e:?}"))?;
    Ok((h, admin, c.locker_cap, c.contract_cap))
}

fn config(h: &Harness) -> Result<Config, String> {
    h.read(&config_pda())
}

#[test]
fn the_admin_cancels_and_it_can_never_be_executed() -> TestResult {
    let (mut h, admin, locker, contract) = proposed()?;
    let outcome = h.send(&[cancel_cap_raise_ix(admin.pubkey())], &[&admin]);
    let meta = outcome.as_ref().map_err(|e| format!("{e:?}"))?;
    println!("cancel_cap_raise compute units: {}", meta.compute_units_consumed);
    let c = config(&h)?;
    assert_eq!(
        (c.locker_cap, c.contract_cap, c.pending_raise),
        (locker, contract, None)
    );
    assert_eq!(events::<CapRaiseCancelled>(&outcome).len(), 1);
    // Even after the time lock would have ended.
    h.advance(CAP_RAISE_DELAY_SECS);
    let outcome = h.send(&[execute_cap_raise_ix(admin.pubkey())], &[&admin]);
    assert_eq!(custom_error(&outcome), Some(code(FlickballError::NoPendingRaise)));
    assert_eq!(config(&h)?.locker_cap, locker);
    h.check_invariants()
}

#[test]
fn a_new_proposal_gets_a_new_time_lock() -> TestResult {
    let (mut h, admin, locker, contract) = proposed()?;
    h.advance(CAP_RAISE_DELAY_SECS - 10);
    assert!(h.send(&[cancel_cap_raise_ix(admin.pubkey())], &[&admin]).is_ok());
    assert!(h
        .send(
            &[propose_cap_raise_ix(admin.pubkey(), locker * 3, contract * 3)],
            &[&admin]
        )
        .is_ok());
    let pending = config(&h)?.pending_raise.ok_or("no proposal")?;
    assert_eq!(pending.executable_at, h.now() + CAP_RAISE_DELAY_SECS);
    // The old deadline does not apply.
    h.advance(10);
    let outcome = h.send(&[execute_cap_raise_ix(admin.pubkey())], &[&admin]);
    assert_eq!(custom_error(&outcome), Some(code(FlickballError::TimelockActive)));
    h.check_invariants()
}

#[test]
fn not_without_a_proposal() -> TestResult {
    let (mut h, _) = Harness::initialized()?;
    let admin = h.take_admin()?;
    let outcome = h.send(&[cancel_cap_raise_ix(admin.pubkey())], &[&admin]);
    assert_eq!(custom_error(&outcome), Some(code(FlickballError::NoPendingRaise)));

    let (mut h, admin, _, _) = proposed()?;
    assert!(h.send(&[cancel_cap_raise_ix(admin.pubkey())], &[&admin]).is_ok());
    h.advance(1);
    let outcome = h.send(&[cancel_cap_raise_ix(admin.pubkey())], &[&admin]);
    assert_eq!(custom_error(&outcome), Some(code(FlickballError::NoPendingRaise)));
    h.check_invariants()
}

#[test]
fn only_the_admin() -> TestResult {
    let (mut h, _, _, _) = proposed()?;
    let stranger = h.wallet(SOL)?;
    let server = settle_authority();
    for signer in [&stranger, &server] {
        let outcome = h.send(&[cancel_cap_raise_ix(signer.pubkey())], &[signer]);
        assert_eq!(custom_error(&outcome), Some(code(FlickballError::Unauthorized)));
    }
    assert!(config(&h)?.pending_raise.is_some());
    h.check_invariants()
}

#[test]
fn works_while_paused() -> TestResult {
    let (mut h, admin, _, _) = proposed()?;
    h.edit::<Config>(&config_pda(), |c| c.paused = true)?;
    assert!(h.send(&[cancel_cap_raise_ix(admin.pubkey())], &[&admin]).is_ok());
    assert_eq!(config(&h)?.pending_raise, None);
    h.check_invariants()
}
