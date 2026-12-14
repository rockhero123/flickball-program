//! Story 3.15, `propose_cap_raise` (spec §5.12): the admin proposes higher
//! caps; the proposal is stored with its 7-day time lock and announced by
//! an event, and the caps do not change yet. Only one pending proposal;
//! both values at least the current caps and one higher; only the admin.
//! Invariants after every step.

use flickball::constants::CAP_RAISE_DELAY_SECS;
use flickball::error::FlickballError;
use flickball::events::CapRaiseProposed;
use flickball::state::{CapRaise, Config};
use flickball_tests::{
    code, config_pda, custom_error, deposit_ix, events, locker_pda, lower_caps_ix, propose_cap_raise_ix,
    settle_authority, Harness, SOL,
};
use solana_keypair::Keypair;
use solana_signer::Signer;

type TestResult = Result<(), String>;

fn setup() -> Result<(Harness, Keypair, u64, u64), String> {
    let (mut h, _) = Harness::initialized()?;
    let admin = h.take_admin()?;
    let c: Config = h.read(&config_pda())?;
    Ok((h, admin, c.locker_cap, c.contract_cap))
}

fn config(h: &Harness) -> Result<Config, String> {
    h.read(&config_pda())
}

#[test]
fn the_admin_proposes_and_nothing_changes_yet() -> TestResult {
    let (mut h, admin, locker, contract) = setup()?;
    let outcome = h.send(
        &[propose_cap_raise_ix(admin.pubkey(), locker * 2, contract * 2)],
        &[&admin],
    );
    let meta = outcome.as_ref().map_err(|e| format!("{e:?}"))?;
    println!("propose_cap_raise compute units: {}", meta.compute_units_consumed);
    let c = config(&h)?;
    let executable_at = h.now() + CAP_RAISE_DELAY_SECS;
    assert_eq!(
        c.pending_raise,
        Some(CapRaise {
            locker_cap: locker * 2,
            contract_cap: contract * 2,
            executable_at
        })
    );
    assert_eq!((c.locker_cap, c.contract_cap), (locker, contract));
    let emitted = events::<CapRaiseProposed>(&outcome);
    assert_eq!(
        emitted
            .iter()
            .map(|e| (e.locker_cap, e.contract_cap, e.executable_at))
            .collect::<Vec<_>>(),
        vec![(locker * 2, contract * 2, executable_at)]
    );
    // Deposits are still limited by the current cap.
    let alice = h.player(5 * SOL)?;
    let outcome = h.send(
        &[deposit_ix(alice.pubkey(), locker_pda(&alice.pubkey()), locker + 1)],
        &[&alice],
    );
    assert_eq!(custom_error(&outcome), Some(code(FlickballError::LockerCapExceeded)));
    h.check_invariants()
}

#[test]
fn raising_only_one_cap_is_a_raise() -> TestResult {
    let (mut h, admin, locker, contract) = setup()?;
    assert!(h
        .send(&[propose_cap_raise_ix(admin.pubkey(), locker + 1, contract)], &[&admin])
        .is_ok());
    let (mut h2, admin2, locker2, contract2) = setup()?;
    assert!(h2
        .send(
            &[propose_cap_raise_ix(admin2.pubkey(), locker2, contract2 + 1)],
            &[&admin2]
        )
        .is_ok());
    h.check_invariants()?;
    h2.check_invariants()
}

#[test]
fn not_a_raise_is_refused() -> TestResult {
    let (mut h, admin, locker, contract) = setup()?;
    for (l, c) in [
        (locker, contract),
        (locker - 1, contract * 2),
        (locker * 2, contract - 1),
        (0, 0),
    ] {
        let outcome = h.send(&[propose_cap_raise_ix(admin.pubkey(), l, c)], &[&admin]);
        assert_eq!(custom_error(&outcome), Some(code(FlickballError::NotARaise)), "{l} {c}");
        h.advance(1);
    }
    assert_eq!(config(&h)?.pending_raise, None);
    h.check_invariants()
}

#[test]
fn raising_after_a_lowering_compares_with_the_new_caps() -> TestResult {
    let (mut h, admin, locker, contract) = setup()?;
    assert!(h
        .send(&[lower_caps_ix(admin.pubkey(), Some(locker / 2), None)], &[&admin])
        .is_ok());
    // Back to the old value counts as a raise now.
    assert!(h
        .send(&[propose_cap_raise_ix(admin.pubkey(), locker, contract)], &[&admin])
        .is_ok());
    h.check_invariants()
}

#[test]
fn only_one_pending_proposal() -> TestResult {
    let (mut h, admin, locker, contract) = setup()?;
    assert!(h
        .send(
            &[propose_cap_raise_ix(admin.pubkey(), locker * 2, contract * 2)],
            &[&admin]
        )
        .is_ok());
    h.advance(1);
    let outcome = h.send(
        &[propose_cap_raise_ix(admin.pubkey(), locker * 3, contract * 3)],
        &[&admin],
    );
    assert_eq!(custom_error(&outcome), Some(code(FlickballError::RaisePending)));
    assert_eq!(config(&h)?.pending_raise.map(|r| r.locker_cap), Some(locker * 2));
    h.check_invariants()
}

#[test]
fn only_the_admin() -> TestResult {
    let (mut h, _, locker, contract) = setup()?;
    let stranger = h.wallet(SOL)?;
    let server = settle_authority();
    for signer in [&stranger, &server] {
        let outcome = h.send(
            &[propose_cap_raise_ix(signer.pubkey(), locker * 2, contract * 2)],
            &[signer],
        );
        assert_eq!(custom_error(&outcome), Some(code(FlickballError::Unauthorized)));
    }
    assert_eq!(config(&h)?.pending_raise, None);
    h.check_invariants()
}

#[test]
fn works_while_paused() -> TestResult {
    let (mut h, admin, _, _) = setup()?;
    h.edit::<Config>(&config_pda(), |c| c.paused = true)?;
    assert!(h
        .send(&[propose_cap_raise_ix(admin.pubkey(), u64::MAX, u64::MAX)], &[&admin])
        .is_ok());
    assert_eq!(
        config(&h)?.pending_raise.map(|r| (r.locker_cap, r.contract_cap)),
        Some((u64::MAX, u64::MAX))
    );
    h.check_invariants()
}
