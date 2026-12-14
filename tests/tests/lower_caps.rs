//! Story 3.14, `lower_caps` (spec §5.11): the admin lowers the locker cap
//! and/or the contract cap with immediate effect. A higher value or no
//! value is refused; balances already above a new cap are untouched and
//! only new deposits are limited; 0 stops all deposits; withdrawals keep
//! working. Only the admin. Invariants after every step.

use flickball::error::FlickballError;
use flickball::events::CapsLowered;
use flickball::state::{Config, Locker};
use flickball_tests::{
    code, config_pda, custom_error, deposit_ix, events, locker_pda, lower_caps_ix, settle_authority, withdraw_ix,
    Harness, SOL,
};
use solana_keypair::Keypair;
use solana_signer::Signer;

type TestResult = Result<(), String>;

/// Alice with 1 SOL deposited, and the admin.
fn setup() -> Result<(Harness, Keypair, Keypair), String> {
    let (mut h, _) = Harness::initialized()?;
    let alice = h.player(5 * SOL)?;
    h.send(
        &[deposit_ix(alice.pubkey(), locker_pda(&alice.pubkey()), SOL)],
        &[&alice],
    )
    .map_err(|e| format!("deposit failed: {e:?}"))?;
    let admin = h.take_admin()?;
    Ok((h, admin, alice))
}

fn caps(h: &Harness) -> Result<(u64, u64), String> {
    let c: Config = h.read(&config_pda())?;
    Ok((c.locker_cap, c.contract_cap))
}

#[test]
fn the_admin_lowers_both_caps() -> TestResult {
    let (mut h, admin, _) = setup()?;
    let (locker, contract) = caps(&h)?;
    let outcome = h.send(
        &[lower_caps_ix(admin.pubkey(), Some(locker / 2), Some(contract / 2))],
        &[&admin],
    );
    let meta = outcome.as_ref().map_err(|e| format!("{e:?}"))?;
    println!("lower_caps compute units: {}", meta.compute_units_consumed);
    assert_eq!(caps(&h)?, (locker / 2, contract / 2));
    let emitted = events::<CapsLowered>(&outcome);
    assert_eq!(
        emitted
            .iter()
            .map(|e| (e.locker_cap, e.contract_cap))
            .collect::<Vec<_>>(),
        vec![(locker / 2, contract / 2)]
    );
    h.check_invariants()
}

#[test]
fn one_cap_at_a_time() -> TestResult {
    let (mut h, admin, _) = setup()?;
    let (locker, contract) = caps(&h)?;
    assert!(h
        .send(&[lower_caps_ix(admin.pubkey(), Some(locker - 1), None)], &[&admin])
        .is_ok());
    assert_eq!(caps(&h)?, (locker - 1, contract));
    assert!(h
        .send(&[lower_caps_ix(admin.pubkey(), None, Some(contract - 1))], &[&admin])
        .is_ok());
    assert_eq!(caps(&h)?, (locker - 1, contract - 1));
    // Equal to the current value counts as "not higher".
    h.advance(1);
    assert!(h
        .send(&[lower_caps_ix(admin.pubkey(), Some(locker - 1), None)], &[&admin])
        .is_ok());
    h.check_invariants()
}

#[test]
fn a_higher_value_or_none_is_refused() -> TestResult {
    let (mut h, admin, _) = setup()?;
    let (locker, contract) = caps(&h)?;
    for (l, c) in [
        (Some(locker + 1), None),
        (None, Some(contract + 1)),
        (Some(locker / 2), Some(contract + 1)),
        (Some(u64::MAX), Some(u64::MAX)),
        (None, None),
    ] {
        let outcome = h.send(&[lower_caps_ix(admin.pubkey(), l, c)], &[&admin]);
        assert_eq!(
            custom_error(&outcome),
            Some(code(FlickballError::NotALowering)),
            "{l:?} {c:?}"
        );
        h.advance(1);
    }
    assert_eq!(caps(&h)?, (locker, contract));
    h.check_invariants()
}

#[test]
fn only_the_admin() -> TestResult {
    let (mut h, _, alice) = setup()?;
    let stranger = h.wallet(SOL)?;
    let server = settle_authority();
    let before = caps(&h)?;
    for signer in [&stranger, &alice, &server] {
        let outcome = h.send(&[lower_caps_ix(signer.pubkey(), Some(0), Some(0))], &[signer]);
        assert_eq!(custom_error(&outcome), Some(code(FlickballError::Unauthorized)));
    }
    assert_eq!(caps(&h)?, before);
    h.check_invariants()
}

#[test]
fn balances_above_the_new_cap_stay_and_withdrawals_work() -> TestResult {
    let (mut h, admin, alice) = setup()?;
    // Below Alice's 1 SOL balance.
    assert!(h
        .send(&[lower_caps_ix(admin.pubkey(), Some(SOL / 2), None)], &[&admin])
        .is_ok());
    let locker = locker_pda(&alice.pubkey());
    assert_eq!(h.read::<Locker>(&locker)?.balance, SOL);
    // No new deposit is possible while above the cap...
    let outcome = h.send(&[deposit_ix(alice.pubkey(), locker, 1)], &[&alice]);
    assert_eq!(custom_error(&outcome), Some(code(FlickballError::LockerCapExceeded)));
    // ...but she can always withdraw, and deposit again up to the new cap.
    assert!(h
        .send(&[withdraw_ix(alice.pubkey(), locker, SOL - SOL / 4)], &[&alice])
        .is_ok());
    assert!(h
        .send(&[deposit_ix(alice.pubkey(), locker, SOL / 4)], &[&alice])
        .is_ok());
    let outcome = h.send(&[deposit_ix(alice.pubkey(), locker, 1)], &[&alice]);
    assert_eq!(custom_error(&outcome), Some(code(FlickballError::LockerCapExceeded)));
    h.check_invariants()
}

#[test]
fn zero_stops_all_deposits() -> TestResult {
    let (mut h, admin, alice) = setup()?;
    assert!(h
        .send(&[lower_caps_ix(admin.pubkey(), None, Some(0))], &[&admin])
        .is_ok());
    let bob = h.player(5 * SOL)?;
    let outcome = h.send(&[deposit_ix(bob.pubkey(), locker_pda(&bob.pubkey()), 1)], &[&bob]);
    assert_eq!(custom_error(&outcome), Some(code(FlickballError::ContractCapExceeded)));
    assert!(h
        .send(
            &[withdraw_ix(alice.pubkey(), locker_pda(&alice.pubkey()), SOL)],
            &[&alice]
        )
        .is_ok());
    h.check_invariants()
}

#[test]
fn works_while_paused() -> TestResult {
    let (mut h, admin, _) = setup()?;
    h.edit::<Config>(&config_pda(), |c| c.paused = true)?;
    assert!(h
        .send(&[lower_caps_ix(admin.pubkey(), Some(1), Some(1))], &[&admin])
        .is_ok());
    assert_eq!(caps(&h)?, (1, 1));
    h.check_invariants()
}
