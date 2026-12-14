//! Story 3.16, `execute_cap_raise` (spec §5.13): once the 7-day time lock
//! has passed, the admin applies the pending proposal: both caps take
//! exactly its values and it is cleared. Not before the time lock ends; not
//! without a proposal; only once; only the admin. Invariants after every
//! step.

use flickball::constants::CAP_RAISE_DELAY_SECS;
use flickball::error::FlickballError;
use flickball::events::CapsRaised;
use flickball::state::Config;
use flickball_tests::{
    code, config_pda, custom_error, deposit_ix, events, execute_cap_raise_ix, locker_pda, lower_caps_ix,
    propose_cap_raise_ix, settle_authority, Harness, SOL,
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
fn applies_the_proposal_after_the_time_lock() -> TestResult {
    let (mut h, admin, locker, contract) = proposed()?;
    h.advance(CAP_RAISE_DELAY_SECS);
    let outcome = h.send(&[execute_cap_raise_ix(admin.pubkey())], &[&admin]);
    let meta = outcome.as_ref().map_err(|e| format!("{e:?}"))?;
    println!("execute_cap_raise compute units: {}", meta.compute_units_consumed);
    let c = config(&h)?;
    assert_eq!(
        (c.locker_cap, c.contract_cap, c.pending_raise),
        (locker * 2, contract * 2, None)
    );
    let emitted = events::<CapsRaised>(&outcome);
    assert_eq!(
        emitted
            .iter()
            .map(|e| (e.locker_cap, e.contract_cap))
            .collect::<Vec<_>>(),
        vec![(locker * 2, contract * 2)]
    );
    // Deposits above the old cap work now.
    let alice = h.player(locker + 2 * SOL)?;
    let outcome = h.send(
        &[deposit_ix(alice.pubkey(), locker_pda(&alice.pubkey()), locker + 1)],
        &[&alice],
    );
    assert!(outcome.is_ok(), "{outcome:?}");
    h.check_invariants()
}

#[test]
fn not_one_second_before_the_time_lock_ends() -> TestResult {
    let (mut h, admin, locker, contract) = proposed()?;
    let outcome = h.send(&[execute_cap_raise_ix(admin.pubkey())], &[&admin]);
    assert_eq!(custom_error(&outcome), Some(code(FlickballError::TimelockActive)));
    h.advance(CAP_RAISE_DELAY_SECS - 1);
    let outcome = h.send(&[execute_cap_raise_ix(admin.pubkey())], &[&admin]);
    assert_eq!(custom_error(&outcome), Some(code(FlickballError::TimelockActive)));
    let c = config(&h)?;
    assert_eq!((c.locker_cap, c.contract_cap), (locker, contract));
    assert!(c.pending_raise.is_some());
    h.advance(1);
    assert!(h.send(&[execute_cap_raise_ix(admin.pubkey())], &[&admin]).is_ok());
    h.check_invariants()
}

#[test]
fn not_without_a_proposal_and_only_once() -> TestResult {
    let (mut h, _) = Harness::initialized()?;
    let admin = h.take_admin()?;
    let outcome = h.send(&[execute_cap_raise_ix(admin.pubkey())], &[&admin]);
    assert_eq!(custom_error(&outcome), Some(code(FlickballError::NoPendingRaise)));

    let (mut h, admin, locker, _) = proposed()?;
    h.advance(CAP_RAISE_DELAY_SECS);
    assert!(h.send(&[execute_cap_raise_ix(admin.pubkey())], &[&admin]).is_ok());
    h.advance(1);
    let outcome = h.send(&[execute_cap_raise_ix(admin.pubkey())], &[&admin]);
    assert_eq!(custom_error(&outcome), Some(code(FlickballError::NoPendingRaise)));
    assert_eq!(config(&h)?.locker_cap, locker * 2);
    h.check_invariants()
}

#[test]
fn sets_exactly_the_proposed_values_even_after_a_lowering() -> TestResult {
    let (mut h, admin, locker, contract) = proposed()?;
    assert!(h
        .send(&[lower_caps_ix(admin.pubkey(), Some(1), Some(1))], &[&admin])
        .is_ok());
    h.advance(CAP_RAISE_DELAY_SECS);
    assert!(h.send(&[execute_cap_raise_ix(admin.pubkey())], &[&admin]).is_ok());
    let c = config(&h)?;
    assert_eq!((c.locker_cap, c.contract_cap), (locker * 2, contract * 2));
    h.check_invariants()
}

#[test]
fn only_the_admin() -> TestResult {
    let (mut h, _, locker, _) = proposed()?;
    h.advance(CAP_RAISE_DELAY_SECS);
    let stranger = h.wallet(SOL)?;
    let server = settle_authority();
    for signer in [&stranger, &server] {
        let outcome = h.send(&[execute_cap_raise_ix(signer.pubkey())], &[signer]);
        assert_eq!(custom_error(&outcome), Some(code(FlickballError::Unauthorized)));
    }
    assert_eq!(config(&h)?.locker_cap, locker);
    h.check_invariants()
}

#[test]
fn works_while_paused() -> TestResult {
    let (mut h, admin, locker, _) = proposed()?;
    h.edit::<Config>(&config_pda(), |c| c.paused = true)?;
    h.advance(CAP_RAISE_DELAY_SECS);
    assert!(h.send(&[execute_cap_raise_ix(admin.pubkey())], &[&admin]).is_ok());
    assert_eq!(config(&h)?.locker_cap, locker * 2);
    h.check_invariants()
}
