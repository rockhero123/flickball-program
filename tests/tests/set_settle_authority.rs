//! Story 3.18, `set_settle_authority` (spec §5.16): the admin replaces the
//! game server's settle key at once. The old key can no longer open,
//! settle or void; the new key can, including matches opened before the
//! change (their rent still returns to the old payer); matches in progress
//! can still be refunded after expiry. Only the admin; not the same key.
//! Invariants after every step.

use flickball::error::FlickballError;
use flickball::events::SettleAuthorityChanged;
use flickball::state::{sizes, Config, Locker, Match};
use flickball_tests::{
    accept, acceptance, code, config_pda, custom_error, deposit_ix, events, locker_pda, match_pda, match_terms,
    open_match_ix, refund_expired_ix, set_settle_authority_ix, settle_authority, settle_match_ix, void_match_ix,
    Harness, SOL,
};
use solana_keypair::Keypair;
use solana_signer::Signer;

type TestResult = Result<(), String>;

const FEE: u64 = 5_000;

/// Alice and Bob with 1 SOL each in match 1 (opened by the original
/// server), the admin, and a new funded server key.
fn setup() -> Result<(Harness, Keypair, Keypair, Keypair, Keypair), String> {
    let (mut h, _) = Harness::initialized()?;
    let alice = h.player(5 * SOL)?;
    let bob = h.player(5 * SOL)?;
    for p in [&alice, &bob] {
        h.send(&[deposit_ix(p.pubkey(), locker_pda(&p.pubkey()), SOL)], &[p])
            .map_err(|e| format!("deposit failed: {e:?}"))?;
    }
    h.open_match(
        &alice,
        &bob,
        match_terms(1, alice.pubkey(), bob.pubkey(), SOL / 10, h.now()),
    )
    .map_err(|e| format!("open_match failed: {e:?}"))?;
    let admin = h.take_admin()?;
    let new = h.wallet(10 * SOL)?;
    Ok((h, admin, new, alice, bob))
}

fn authority(h: &Harness) -> Result<anchor_lang::prelude::Pubkey, String> {
    Ok(h.read::<Config>(&config_pda())?.settle_authority)
}

#[test]
fn the_admin_replaces_the_key_at_once() -> TestResult {
    let (mut h, admin, new, _, _) = setup()?;
    let old = settle_authority().pubkey();
    let outcome = h.send(&[set_settle_authority_ix(admin.pubkey(), new.pubkey())], &[&admin]);
    let meta = outcome.as_ref().map_err(|e| format!("{e:?}"))?;
    println!("set_settle_authority compute units: {}", meta.compute_units_consumed);
    assert_eq!(authority(&h)?, new.pubkey());
    let emitted = events::<SettleAuthorityChanged>(&outcome);
    assert_eq!(
        emitted.iter().map(|e| (e.old, e.new)).collect::<Vec<_>>(),
        vec![(old, new.pubkey())]
    );
    h.check_invariants()
}

#[test]
fn the_old_key_can_no_longer_settle_void_or_open() -> TestResult {
    let (mut h, admin, new, alice, bob) = setup()?;
    assert!(h
        .send(&[set_settle_authority_ix(admin.pubkey(), new.pubkey())], &[&admin])
        .is_ok());
    let old = settle_authority();
    let game: Match = h.read(&match_pda(1))?;
    let outcome = h.send(&[settle_match_ix(old.pubkey(), 1, &game, alice.pubkey())], &[&old]);
    assert_eq!(custom_error(&outcome), Some(code(FlickballError::Unauthorized)));
    let outcome = h.send(&[void_match_ix(old.pubkey(), 1, &game)], &[&old]);
    assert_eq!(custom_error(&outcome), Some(code(FlickballError::Unauthorized)));
    // Settle match 1 with the new key, then try to open match 2 with the old one.
    assert!(h
        .send(&[settle_match_ix(new.pubkey(), 1, &game, bob.pubkey())], &[&new])
        .is_ok());
    let outcome = h.open_match(
        &alice,
        &bob,
        match_terms(2, alice.pubkey(), bob.pubkey(), SOL / 10, h.now()),
    );
    assert_eq!(custom_error(&outcome), Some(code(FlickballError::Unauthorized)));
    assert_eq!(h.read::<Locker>(&locker_pda(&alice.pubkey()))?.active_match, 0);
    h.check_invariants()
}

#[test]
fn the_new_key_settles_older_matches_and_rent_returns_to_the_old_payer() -> TestResult {
    let (mut h, admin, new, alice, _) = setup()?;
    assert!(h
        .send(&[set_settle_authority_ix(admin.pubkey(), new.pubkey())], &[&admin])
        .is_ok());
    let old = settle_authority().pubkey();
    let before = (
        h.svm.get_balance(&old).unwrap_or(0),
        h.svm.get_balance(&new.pubkey()).unwrap_or(0),
    );
    let game: Match = h.read(&match_pda(1))?;
    assert!(h
        .send(&[settle_match_ix(new.pubkey(), 1, &game, alice.pubkey())], &[&new])
        .is_ok());
    assert_eq!(h.svm.get_balance(&old), Some(before.0 + h.rent(sizes::MATCH)));
    assert_eq!(h.svm.get_balance(&new.pubkey()), Some(before.1 - FEE));
    h.check_invariants()
}

#[test]
fn the_new_key_opens_and_voids_matches() -> TestResult {
    let (mut h, admin, new, alice, bob) = setup()?;
    assert!(h
        .send(&[set_settle_authority_ix(admin.pubkey(), new.pubkey())], &[&admin])
        .is_ok());
    let game: Match = h.read(&match_pda(1))?;
    assert!(h.send(&[void_match_ix(new.pubkey(), 1, &game)], &[&new]).is_ok());
    // Open match 2 with the new key (it pays the rent).
    let terms = match_terms(2, alice.pubkey(), bob.pubkey(), SOL / 10, h.now());
    let message = acceptance(&terms);
    h.track(match_pda(2));
    let ixs = [
        accept(&alice, &message),
        accept(&bob, &message),
        open_match_ix(new.pubkey(), terms),
    ];
    let outcome = h.send(&ixs, &[&new]);
    assert!(outcome.is_ok(), "{outcome:?}");
    assert_eq!(h.read::<Match>(&match_pda(2))?.rent_payer, new.pubkey());
    h.check_invariants()
}

#[test]
fn matches_in_progress_can_still_be_refunded_after_expiry() -> TestResult {
    let (mut h, admin, new, alice, _) = setup()?;
    assert!(h
        .send(&[set_settle_authority_ix(admin.pubkey(), new.pubkey())], &[&admin])
        .is_ok());
    let game: Match = h.read(&match_pda(1))?;
    h.advance(game.expires_at - h.now());
    let anyone = h.wallet(SOL)?;
    assert!(h.send(&[refund_expired_ix(1, &game)], &[&anyone]).is_ok());
    assert_eq!(h.read::<Locker>(&locker_pda(&alice.pubkey()))?.balance, SOL);
    h.check_invariants()
}

#[test]
fn not_the_same_key_and_only_the_admin() -> TestResult {
    let (mut h, admin, new, alice, _) = setup()?;
    let current = settle_authority();
    let outcome = h.send(&[set_settle_authority_ix(admin.pubkey(), current.pubkey())], &[&admin]);
    assert_eq!(custom_error(&outcome), Some(code(FlickballError::AlreadyInState)));
    // The server cannot rotate itself, nor can anyone else.
    for signer in [&current, &alice, &new] {
        let outcome = h.send(&[set_settle_authority_ix(signer.pubkey(), new.pubkey())], &[signer]);
        assert_eq!(custom_error(&outcome), Some(code(FlickballError::Unauthorized)));
    }
    assert_eq!(authority(&h)?, current.pubkey());
    h.check_invariants()
}

#[test]
fn works_while_paused() -> TestResult {
    let (mut h, admin, new, _, _) = setup()?;
    h.edit::<Config>(&config_pda(), |c| c.paused = true)?;
    assert!(h
        .send(&[set_settle_authority_ix(admin.pubkey(), new.pubkey())], &[&admin])
        .is_ok());
    assert_eq!(authority(&h)?, new.pubkey());
    h.check_invariants()
}
