//! Story 3.10, `refund_expired` (spec §5.9): from expiry on, anyone gives
//! each player exactly their own stake back and the Match closes with its
//! rent back to whoever paid it. Not before expiry; while paused; only
//! once; rent only to the payer; wrong lockers; stray lamports; players
//! free again afterwards. Invariants after every step.

use flickball::error::FlickballError;
use flickball::events::MatchRefunded;
use flickball::state::{sizes, Config, Locker, Match};
use flickball_tests::{
    close_locker_ix, code, config_pda, custom_error, deposit_ix, events, locker_pda, match_pda, match_terms,
    refund_expired_ix, settle_authority, Harness, Outcome, SOL,
};
use solana_keypair::Keypair;
use solana_signer::Signer;

type TestResult = Result<(), String>;

const FEE: u64 = 5_000;

/// Two players with 1 SOL each, match 1 between them (Alice stakes the same
/// as Bob), and a stranger with SOL for fees.
fn in_a_match(stake: u64) -> Result<(Harness, Keypair, Keypair, Keypair), String> {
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
        match_terms(1, alice.pubkey(), bob.pubkey(), stake, h.now()),
    )
    .map_err(|e| format!("open_match failed: {e:?}"))?;
    let stranger = h.wallet(SOL)?;
    Ok((h, alice, bob, stranger))
}

fn expire(h: &mut Harness) -> Result<(), String> {
    let expires_at = h.read::<Match>(&match_pda(1))?.expires_at;
    h.advance(expires_at - h.now());
    Ok(())
}

fn refund(h: &mut Harness, caller: &Keypair) -> Result<Outcome, String> {
    let game: Match = h.read(&match_pda(1))?;
    Ok(h.send(&[refund_expired_ix(1, &game)], &[caller]))
}

fn balance(h: &Harness, p: &Keypair) -> Result<u64, String> {
    Ok(h.read::<Locker>(&locker_pda(&p.pubkey()))?.balance)
}

fn match_closed(h: &Harness) -> bool {
    h.svm.get_account(&match_pda(1)).is_none_or(|a| a.lamports == 0)
}

#[test]
fn anyone_returns_each_stake_after_expiry() -> TestResult {
    let (mut h, alice, bob, stranger) = in_a_match(SOL / 10)?;
    expire(&mut h)?;
    let server = settle_authority().pubkey();
    let lamports = |h: &Harness, a| h.svm.get_balance(&a).unwrap_or(0);
    let before = (
        lamports(&h, locker_pda(&alice.pubkey())),
        lamports(&h, locker_pda(&bob.pubkey())),
        lamports(&h, server),
        lamports(&h, stranger.pubkey()),
    );

    let outcome = refund(&mut h, &stranger)?;
    let meta = outcome.as_ref().map_err(|e| format!("{e:?}"))?;
    println!("refund_expired compute units: {}", meta.compute_units_consumed);

    assert_eq!(lamports(&h, locker_pda(&alice.pubkey())), before.0 + SOL / 10);
    assert_eq!(lamports(&h, locker_pda(&bob.pubkey())), before.1 + SOL / 10);
    // The rent goes back to the server that paid it; the stranger pays only the fee.
    assert_eq!(lamports(&h, server), before.2 + h.rent(sizes::MATCH));
    assert_eq!(lamports(&h, stranger.pubkey()), before.3 - FEE);
    assert!(match_closed(&h));
    for p in [&alice, &bob] {
        let l: Locker = h.read(&locker_pda(&p.pubkey()))?;
        assert_eq!((l.balance, l.active_match), (SOL, 0));
    }
    assert_eq!(h.read::<Config>(&config_pda())?.total_user_funds, 2 * SOL);
    let emitted = events::<MatchRefunded>(&outcome);
    assert_eq!(emitted.iter().map(|e| e.match_id).collect::<Vec<_>>(), vec![1]);
    h.check_invariants()
}

#[test]
fn not_before_expiry_and_exactly_at_it() -> TestResult {
    let (mut h, alice, _, stranger) = in_a_match(SOL / 10)?;
    let outcome = refund(&mut h, &stranger)?;
    assert_eq!(custom_error(&outcome), Some(code(FlickballError::NotExpired)));
    let expires_at = h.read::<Match>(&match_pda(1))?.expires_at;
    h.advance(expires_at - 1 - h.now());
    let outcome = refund(&mut h, &stranger)?;
    assert_eq!(custom_error(&outcome), Some(code(FlickballError::NotExpired)));
    assert!(!match_closed(&h));
    // From the very second it expires (when settle_match stops working).
    h.advance(1);
    assert!(refund(&mut h, &stranger)?.is_ok());
    assert_eq!(balance(&h, &alice)?, SOL);
    h.check_invariants()
}

#[test]
fn refunds_work_while_paused() -> TestResult {
    let (mut h, _, _, stranger) = in_a_match(SOL / 10)?;
    h.edit::<Config>(&config_pda(), |c| c.paused = true)?;
    expire(&mut h)?;
    assert!(refund(&mut h, &stranger)?.is_ok());
    h.check_invariants()
}

#[test]
fn each_player_gets_exactly_their_own_stake() -> TestResult {
    for stake in [1u64, 7, SOL] {
        let (mut h, alice, bob, stranger) = in_a_match(stake)?;
        // Different balances besides the stake, so a mix-up would show.
        h.send(&[deposit_ix(bob.pubkey(), locker_pda(&bob.pubkey()), SOL / 3)], &[&bob])
            .map_err(|e| format!("{e:?}"))?;
        expire(&mut h)?;
        assert!(refund(&mut h, &stranger)?.is_ok());
        assert_eq!((balance(&h, &alice)?, balance(&h, &bob)?), (SOL, SOL + SOL / 3));
        h.check_invariants()?;
    }
    Ok(())
}

#[test]
fn a_match_is_refunded_only_once() -> TestResult {
    let (mut h, alice, _, stranger) = in_a_match(SOL / 10)?;
    expire(&mut h)?;
    let game: Match = h.read(&match_pda(1))?;
    assert!(h.send(&[refund_expired_ix(1, &game)], &[&stranger]).is_ok());
    assert!(h.send(&[refund_expired_ix(1, &game)], &[&alice]).is_err());
    assert_eq!(balance(&h, &alice)?, SOL);
    h.check_invariants()
}

#[test]
fn the_rent_can_only_go_to_the_payer() -> TestResult {
    let (mut h, _, _, stranger) = in_a_match(SOL / 10)?;
    expire(&mut h)?;
    let mut game: Match = h.read(&match_pda(1))?;
    game.rent_payer = stranger.pubkey();
    let outcome = h.send(&[refund_expired_ix(1, &game)], &[&stranger]);
    assert_eq!(custom_error(&outcome), Some(code(FlickballError::Unauthorized)));
    assert!(!match_closed(&h));
    h.check_invariants()
}

#[test]
fn the_lockers_must_be_the_players_lockers() -> TestResult {
    let (mut h, _, _, stranger) = in_a_match(SOL / 10)?;
    let carol = h.player(5 * SOL)?;
    expire(&mut h)?;
    let game: Match = h.read(&match_pda(1))?;
    let mut ix = refund_expired_ix(1, &game);
    if let Some(meta) = ix.accounts.get_mut(2) {
        meta.pubkey = locker_pda(&carol.pubkey());
    }
    assert!(h.send(&[ix], &[&stranger]).is_err());
    let mut ix = refund_expired_ix(1, &game);
    ix.accounts.swap(1, 2);
    assert!(h.send(&[ix], &[&stranger]).is_err());
    assert!(!match_closed(&h));
    assert_eq!(h.read::<Locker>(&locker_pda(&carol.pubkey()))?.balance, 0);
    h.check_invariants()
}

#[test]
fn sol_sent_to_the_match_goes_to_the_rent_payer() -> TestResult {
    let (mut h, alice, bob, stranger) = in_a_match(SOL / 10)?;
    h.svm.airdrop(&match_pda(1), SOL).map_err(|e| format!("{e:?}"))?;
    expire(&mut h)?;
    let server = settle_authority().pubkey();
    let before = h.svm.get_balance(&server).unwrap_or(0);
    assert!(refund(&mut h, &stranger)?.is_ok());
    assert_eq!((balance(&h, &alice)?, balance(&h, &bob)?), (SOL, SOL));
    assert_eq!(h.svm.get_balance(&server), Some(before + h.rent(sizes::MATCH) + SOL));
    h.check_invariants()
}

#[test]
fn players_are_free_again_after_a_refund() -> TestResult {
    let (mut h, alice, bob, stranger) = in_a_match(SOL / 10)?;
    expire(&mut h)?;
    assert!(refund(&mut h, &stranger)?.is_ok());
    // A new match opens, and Alice can close her locker once the
    // 5-minute window (long past, since expiry is 20 minutes) is over.
    assert!(h
        .open_match(
            &alice,
            &bob,
            match_terms(2, alice.pubkey(), bob.pubkey(), SOL / 10, h.now())
        )
        .is_ok());
    let expires_at = h.read::<Match>(&match_pda(2))?.expires_at;
    h.advance(expires_at - h.now());
    let game: Match = h.read(&match_pda(2))?;
    assert!(h.send(&[refund_expired_ix(2, &game)], &[&stranger]).is_ok());
    assert!(h
        .send(
            &[close_locker_ix(alice.pubkey(), locker_pda(&alice.pubkey()))],
            &[&alice]
        )
        .is_ok());
    h.check_invariants()
}
