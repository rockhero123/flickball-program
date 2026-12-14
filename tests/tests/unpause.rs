//! Story 3.13, `unpause` (spec §5.10): the admin allows new matches and
//! deposits again, at once and with the caps as they were. Only the admin;
//! not when not paused. Invariants after every step.

use flickball::error::FlickballError;
use flickball::events::Unpaused;
use flickball::state::{Config, Locker};
use flickball_tests::{
    code, config_pda, custom_error, deposit_ix, events, locker_pda, match_terms, pause_ix, settle_authority,
    unpause_ix, Harness, SOL,
};
use solana_keypair::Keypair;
use solana_signer::Signer;

type TestResult = Result<(), String>;

/// Two players with lockers, a paused contract, and the admin.
fn paused() -> Result<(Harness, Keypair, Keypair, Keypair), String> {
    let (mut h, _) = Harness::initialized()?;
    let alice = h.player(5 * SOL)?;
    let bob = h.player(5 * SOL)?;
    for p in [&alice, &bob] {
        h.send(&[deposit_ix(p.pubkey(), locker_pda(&p.pubkey()), SOL)], &[p])
            .map_err(|e| format!("deposit failed: {e:?}"))?;
    }
    let admin = h.take_admin()?;
    h.send(&[pause_ix(admin.pubkey())], &[&admin])
        .map_err(|e| format!("pause failed: {e:?}"))?;
    Ok((h, admin, alice, bob))
}

fn is_paused(h: &Harness) -> Result<bool, String> {
    Ok(h.read::<Config>(&config_pda())?.paused)
}

#[test]
fn the_admin_unpauses_and_everything_works_again() -> TestResult {
    let (mut h, admin, alice, bob) = paused()?;
    let before: Config = h.read(&config_pda())?;
    let outcome = h.send(&[unpause_ix(admin.pubkey())], &[&admin]);
    let meta = outcome.as_ref().map_err(|e| format!("{e:?}"))?;
    println!("unpause compute units: {}", meta.compute_units_consumed);
    let after: Config = h.read(&config_pda())?;
    assert!(!after.paused);
    // The caps are the ones from before the pause: no timelock needed.
    assert_eq!(
        (after.locker_cap, after.contract_cap),
        (before.locker_cap, before.contract_cap)
    );
    assert_eq!(events::<Unpaused>(&outcome).len(), 1);

    // Deposits and new matches work again at once.
    let outcome = h.send(
        &[deposit_ix(alice.pubkey(), locker_pda(&alice.pubkey()), SOL / 10)],
        &[&alice],
    );
    assert!(outcome.is_ok(), "deposit: {outcome:?}");
    let outcome = h.open_match(
        &alice,
        &bob,
        match_terms(1, alice.pubkey(), bob.pubkey(), SOL / 10, h.now()),
    );
    assert!(outcome.is_ok(), "open_match: {outcome:?}");
    assert_eq!(h.read::<Locker>(&locker_pda(&alice.pubkey()))?.active_match, 1);
    h.check_invariants()
}

#[test]
fn only_the_admin() -> TestResult {
    let (mut h, _, alice, _) = paused()?;
    let stranger = h.wallet(SOL)?;
    let server = settle_authority();
    for signer in [&stranger, &alice, &server] {
        let outcome = h.send(&[unpause_ix(signer.pubkey())], &[signer]);
        assert_eq!(custom_error(&outcome), Some(code(FlickballError::Unauthorized)));
    }
    assert!(is_paused(&h)?);
    h.check_invariants()
}

#[test]
fn not_when_not_paused() -> TestResult {
    let (mut h, admin, _, _) = paused()?;
    assert!(h.send(&[unpause_ix(admin.pubkey())], &[&admin]).is_ok());
    h.advance(1);
    let outcome = h.send(&[unpause_ix(admin.pubkey())], &[&admin]);
    assert_eq!(custom_error(&outcome), Some(code(FlickballError::AlreadyInState)));
    assert!(!is_paused(&h)?);
    h.check_invariants()
}

#[test]
fn pause_and_unpause_repeatedly() -> TestResult {
    let (mut h, admin, alice, _) = paused()?;
    for _ in 0..3 {
        assert!(h.send(&[unpause_ix(admin.pubkey())], &[&admin]).is_ok());
        h.advance(1);
        assert!(h
            .send(&[deposit_ix(alice.pubkey(), locker_pda(&alice.pubkey()), 1)], &[&alice])
            .is_ok());
        assert!(h.send(&[pause_ix(admin.pubkey())], &[&admin]).is_ok());
        h.advance(1);
        let outcome = h.send(&[deposit_ix(alice.pubkey(), locker_pda(&alice.pubkey()), 1)], &[&alice]);
        assert_eq!(custom_error(&outcome), Some(code(FlickballError::Paused)));
    }
    assert_eq!(h.read::<Locker>(&locker_pda(&alice.pubkey()))?.balance, SOL + 3);
    h.check_invariants()
}
