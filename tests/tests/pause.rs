//! Story 3.12, `pause` (spec §5.10): the admin's emergency stop blocks new
//! matches and new deposits in one call; withdrawals, closing lockers,
//! settlements, refunds, voids and fee collection keep working; caps are
//! untouched. Only the admin; not twice. Invariants after every step.

use flickball::error::FlickballError;
use flickball::events::Paused;
use flickball::state::{Config, Locker, Match};
use flickball_tests::{
    close_locker_ix, code, collect_fees_ix, config_pda, custom_error, deposit_ix, events, locker_pda, match_pda,
    match_terms, pause_ix, refund_expired_ix, settle_authority, void_match_ix, withdraw_ix, Harness, SOL,
};
use solana_keypair::Keypair;
use solana_signer::Signer;

type TestResult = Result<(), String>;

/// Alice and Bob with 1 SOL each: match 1 settled (fees in the vault),
/// match 2 open; plus the admin.
fn running() -> Result<(Harness, Keypair, Keypair, Keypair), String> {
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
    h.settle(1, alice.pubkey())?
        .map_err(|e| format!("settle failed: {e:?}"))?;
    h.open_match(
        &alice,
        &bob,
        match_terms(2, alice.pubkey(), bob.pubkey(), SOL / 10, h.now()),
    )
    .map_err(|e| format!("open_match failed: {e:?}"))?;
    let admin = h.take_admin()?;
    Ok((h, admin, alice, bob))
}

fn paused(h: &Harness) -> Result<bool, String> {
    Ok(h.read::<Config>(&config_pda())?.paused)
}

#[test]
fn the_admin_pauses() -> TestResult {
    let (mut h, admin, _, _) = running()?;
    let before: Config = h.read(&config_pda())?;
    let outcome = h.send(&[pause_ix(admin.pubkey())], &[&admin]);
    let meta = outcome.as_ref().map_err(|e| format!("{e:?}"))?;
    println!("pause compute units: {}", meta.compute_units_consumed);
    let after: Config = h.read(&config_pda())?;
    assert!(after.paused);
    // Nothing else changes: caps, totals, keys.
    assert_eq!(
        (
            after.locker_cap,
            after.contract_cap,
            after.total_user_funds,
            after.admin,
            after.settle_authority
        ),
        (
            before.locker_cap,
            before.contract_cap,
            before.total_user_funds,
            before.admin,
            before.settle_authority
        )
    );
    assert_eq!(events::<Paused>(&outcome).len(), 1);
    h.check_invariants()
}

#[test]
fn only_the_admin() -> TestResult {
    let (mut h, _, alice, _) = running()?;
    let stranger = h.wallet(SOL)?;
    let server = settle_authority();
    for signer in [&stranger, &alice, &server] {
        let outcome = h.send(&[pause_ix(signer.pubkey())], &[signer]);
        assert_eq!(custom_error(&outcome), Some(code(FlickballError::Unauthorized)));
    }
    assert!(!paused(&h)?);
    h.check_invariants()
}

#[test]
fn not_twice() -> TestResult {
    let (mut h, admin, _, _) = running()?;
    assert!(h.send(&[pause_ix(admin.pubkey())], &[&admin]).is_ok());
    h.advance(1);
    let outcome = h.send(&[pause_ix(admin.pubkey())], &[&admin]);
    assert_eq!(custom_error(&outcome), Some(code(FlickballError::AlreadyInState)));
    assert!(paused(&h)?);
    h.check_invariants()
}

#[test]
fn blocks_new_matches_and_deposits() -> TestResult {
    let (mut h, admin, alice, bob) = running()?;
    // Free the players first (void match 2) so only the pause can refuse.
    let server = settle_authority();
    let game: Match = h.read(&match_pda(2))?;
    h.send(&[void_match_ix(server.pubkey(), 2, &game)], &[&server])
        .map_err(|e| format!("{e:?}"))?;
    assert!(h.send(&[pause_ix(admin.pubkey())], &[&admin]).is_ok());

    let outcome = h.send(
        &[deposit_ix(alice.pubkey(), locker_pda(&alice.pubkey()), SOL / 10)],
        &[&alice],
    );
    assert_eq!(custom_error(&outcome), Some(code(FlickballError::Paused)));
    let outcome = h.open_match(
        &alice,
        &bob,
        match_terms(3, alice.pubkey(), bob.pubkey(), SOL / 10, h.now()),
    );
    assert_eq!(custom_error(&outcome), Some(code(FlickballError::Paused)));
    assert_eq!(h.read::<Locker>(&locker_pda(&alice.pubkey()))?.active_match, 0);
    h.check_invariants()
}

#[test]
fn everything_else_keeps_working() -> TestResult {
    let (mut h, admin, alice, bob) = running()?;
    assert!(h.send(&[pause_ix(admin.pubkey())], &[&admin]).is_ok());

    // Withdraw.
    let outcome = h.send(
        &[withdraw_ix(alice.pubkey(), locker_pda(&alice.pubkey()), SOL / 100)],
        &[&alice],
    );
    assert!(outcome.is_ok(), "withdraw: {outcome:?}");
    // Settle the match in progress.
    assert!(h.settle(2, bob.pubkey())?.is_ok());
    // Collect fees.
    let treasury = h.treasury()?;
    assert!(h
        .send(&[collect_fees_ix(admin.pubkey(), treasury, SOL / 50)], &[&admin])
        .is_ok());
    // Close a locker once its window is over.
    h.advance(301);
    assert!(h
        .send(&[close_locker_ix(bob.pubkey(), locker_pda(&bob.pubkey()))], &[&bob])
        .is_ok());
    h.check_invariants()
}

#[test]
fn refunds_and_voids_keep_working() -> TestResult {
    let (mut h, admin, _, _) = running()?;
    assert!(h.send(&[pause_ix(admin.pubkey())], &[&admin]).is_ok());
    // The admin may void while paused.
    let game: Match = h.read(&match_pda(2))?;
    assert!(h.send(&[void_match_ix(admin.pubkey(), 2, &game)], &[&admin]).is_ok());
    h.check_invariants()?;

    let (mut h, admin, _, _) = running()?;
    assert!(h.send(&[pause_ix(admin.pubkey())], &[&admin]).is_ok());
    let game: Match = h.read(&match_pda(2))?;
    h.advance(game.expires_at - h.now());
    let anyone = h.wallet(SOL)?;
    assert!(h.send(&[refund_expired_ix(2, &game)], &[&anyone]).is_ok());
    h.check_invariants()
}
