//! Story 3.7, `close_locker` (spec §5.4): everything in the locker goes back
//! to the owner; refused during a match and for 5 minutes after the last
//! match opened (exactly at 5 minutes still refused, one second later
//! allowed); only the owner; while paused; reopening; a closed locker can't
//! be used; a forged total. Invariants checked after every step.

use flickball::constants::MAX_ACCEPT_WINDOW_SECS;
use flickball::error::FlickballError;
use flickball::events::LockerClosed;
use flickball::state::{sizes, Config, Locker};
use flickball_tests::{
    close_locker_ix, code, config_pda, create_locker_ix, custom_error, deposit_ix, events, locker_pda, match_terms,
    withdraw_ix, Harness, Outcome, SOL,
};
use solana_keypair::Keypair;
use solana_signer::Signer;

type TestResult = Result<(), String>;

const FEE: u64 = 5_000;

fn deposit(h: &mut Harness, player: &Keypair, amount: u64) -> Result<(), String> {
    h.send(
        &[deposit_ix(player.pubkey(), locker_pda(&player.pubkey()), amount)],
        &[player],
    )
    .map(|_| ())
    .map_err(|e| format!("deposit failed: {e:?}"))
}

fn close(h: &mut Harness, player: &Keypair) -> Outcome {
    h.send(
        &[close_locker_ix(player.pubkey(), locker_pda(&player.pubkey()))],
        &[player],
    )
}

fn total(h: &Harness) -> Result<u64, String> {
    Ok(h.read::<Config>(&config_pda())?.total_user_funds)
}

fn closed(h: &Harness, player: &Keypair) -> bool {
    h.svm
        .get_account(&locker_pda(&player.pubkey()))
        .is_none_or(|a| a.lamports == 0 && a.data.iter().all(|b| *b == 0))
}

#[test]
fn everything_in_the_locker_goes_back_to_the_owner() -> TestResult {
    let (mut h, _) = Harness::initialized()?;
    let player = h.player(5 * SOL)?;
    deposit(&mut h, &player, SOL)?;
    // A gift to the locker comes back too.
    h.svm
        .airdrop(&locker_pda(&player.pubkey()), SOL / 10)
        .map_err(|e| format!("{e:?}"))?;
    let other = h.player(5 * SOL)?;
    deposit(&mut h, &other, SOL / 2)?;
    let wallet = h.svm.get_balance(&player.pubkey()).unwrap_or(0);
    let in_locker = h.svm.get_balance(&locker_pda(&player.pubkey())).unwrap_or(0);
    assert_eq!(in_locker, h.rent(sizes::LOCKER) + SOL + SOL / 10);

    let outcome = close(&mut h, &player);
    assert!(outcome.is_ok(), "{outcome:?}");

    assert!(closed(&h, &player));
    assert_eq!(h.svm.get_balance(&player.pubkey()), Some(wallet + in_locker - FEE));
    // Only this locker's balance leaves the contract total.
    assert_eq!(total(&h)?, SOL / 2);
    let emitted = events::<LockerClosed>(&outcome);
    assert_eq!(
        emitted.iter().map(|e| (e.owner, e.returned)).collect::<Vec<_>>(),
        vec![(player.pubkey(), in_locker)]
    );
    h.check_invariants()
}

#[test]
fn an_empty_locker_returns_its_rent() -> TestResult {
    let (mut h, _) = Harness::initialized()?;
    let player = h.player(SOL)?;
    let wallet = h.svm.get_balance(&player.pubkey()).unwrap_or(0);
    assert!(close(&mut h, &player).is_ok());
    assert_eq!(
        h.svm.get_balance(&player.pubkey()),
        Some(wallet + h.rent(sizes::LOCKER) - FEE)
    );
    h.check_invariants()
}

#[test]
fn closing_is_refused_during_a_match() -> TestResult {
    let (mut h, _) = Harness::initialized()?;
    let alice = h.player(5 * SOL)?;
    let bob = h.player(5 * SOL)?;
    deposit(&mut h, &alice, SOL)?;
    deposit(&mut h, &bob, SOL)?;
    h.open_match(
        &alice,
        &bob,
        match_terms(1, alice.pubkey(), bob.pubkey(), SOL / 10, h.now()),
    )
    .map_err(|e| format!("open_match failed: {e:?}"))?;
    // Even long after the match opened, while it is still in progress.
    h.advance(3_600);
    let outcome = close(&mut h, &alice);
    assert_eq!(custom_error(&outcome), Some(code(FlickballError::MatchInProgress)));
    assert!(!closed(&h, &alice));
    h.check_invariants()
}

#[test]
fn closing_waits_five_minutes_after_the_last_match_opened() -> TestResult {
    let (mut h, _) = Harness::initialized()?;
    let alice = h.player(5 * SOL)?;
    let bob = h.player(5 * SOL)?;
    deposit(&mut h, &alice, SOL)?;
    deposit(&mut h, &bob, SOL)?;
    let opened = h.now();
    h.open_match(
        &alice,
        &bob,
        match_terms(1, alice.pubkey(), bob.pubkey(), SOL / 10, h.now()),
    )
    .map_err(|e| format!("open_match failed: {e:?}"))?;
    // The match ends quickly (refunded), but acceptances may still be valid.
    h.advance(60);
    h.end_match(1)?;
    h.check_invariants()?;
    let outcome = close(&mut h, &alice);
    assert_eq!(custom_error(&outcome), Some(code(FlickballError::CloseTooSoon)));

    // Exactly at the end of the window: still refused.
    h.advance(opened + MAX_ACCEPT_WINDOW_SECS - h.now());
    let outcome = close(&mut h, &alice);
    assert_eq!(custom_error(&outcome), Some(code(FlickballError::CloseTooSoon)));
    // One second later: allowed, and the stake that came back is returned.
    h.advance(1);
    let wallet = h.svm.get_balance(&alice.pubkey()).unwrap_or(0);
    assert!(close(&mut h, &alice).is_ok());
    assert_eq!(
        h.svm.get_balance(&alice.pubkey()),
        Some(wallet + h.rent(sizes::LOCKER) + SOL - FEE)
    );
    h.check_invariants()
}

#[test]
fn only_the_owner_can_close_and_the_sol_goes_only_to_them() -> TestResult {
    let (mut h, _) = Harness::initialized()?;
    let victim = h.player(5 * SOL)?;
    let attacker = h.player(5 * SOL)?;
    deposit(&mut h, &victim, SOL)?;

    // The victim's locker with the attacker as signer (and receiver).
    let outcome = h.send(
        &[close_locker_ix(attacker.pubkey(), locker_pda(&victim.pubkey()))],
        &[&attacker],
    );
    assert!(outcome.is_err());

    // Naming the victim as owner needs the victim's signature.
    let mut ix = close_locker_ix(victim.pubkey(), locker_pda(&victim.pubkey()));
    if let Some(owner) = ix.accounts.first_mut() {
        owner.is_signer = false;
    }
    assert!(h.send(&[ix], &[&attacker]).is_err());

    // A locker whose stored owner differs from its address (forged state).
    h.edit::<Locker>(&locker_pda(&attacker.pubkey()), |l| l.owner = victim.pubkey())?;
    let outcome = close(&mut h, &attacker);
    assert_eq!(custom_error(&outcome), Some(code(FlickballError::Unauthorized)));
    h.edit::<Locker>(&locker_pda(&attacker.pubkey()), |l| l.owner = attacker.pubkey())?;

    assert!(!closed(&h, &victim));
    assert_eq!(h.read::<Locker>(&locker_pda(&victim.pubkey()))?.balance, SOL);
    h.check_invariants()
}

#[test]
fn closing_works_while_paused() -> TestResult {
    let (mut h, _) = Harness::initialized()?;
    let player = h.player(5 * SOL)?;
    deposit(&mut h, &player, SOL)?;
    // `pause` arrives in story 3.12; set the flag directly.
    h.edit::<Config>(&config_pda(), |c| c.paused = true)?;
    assert!(close(&mut h, &player).is_ok());
    assert_eq!(total(&h)?, 0);
    h.check_invariants()
}

#[test]
fn a_closed_locker_can_be_opened_again_fresh() -> TestResult {
    let (mut h, _) = Harness::initialized()?;
    let alice = h.player(5 * SOL)?;
    let bob = h.player(5 * SOL)?;
    deposit(&mut h, &alice, SOL)?;
    deposit(&mut h, &bob, SOL)?;
    h.open_match(
        &alice,
        &bob,
        match_terms(9, alice.pubkey(), bob.pubkey(), SOL / 10, h.now()),
    )
    .map_err(|e| format!("open_match failed: {e:?}"))?;
    h.end_match(9)?;
    h.advance(MAX_ACCEPT_WINDOW_SECS + 1);
    assert!(close(&mut h, &alice).is_ok());

    let locker = locker_pda(&alice.pubkey());
    assert!(h.send(&[create_locker_ix(alice.pubkey(), locker)], &[&alice]).is_ok());
    let fresh: Locker = h.read(&locker)?;
    assert_eq!(
        (
            fresh.balance,
            fresh.active_match,
            fresh.last_match_id,
            fresh.last_opened_at
        ),
        (0, 0, 0, 0)
    );
    assert_eq!(h.svm.get_balance(&locker), Some(h.rent(sizes::LOCKER)));
    h.check_invariants()
}

#[test]
fn a_closed_locker_cannot_be_used() -> TestResult {
    let (mut h, _) = Harness::initialized()?;
    let player = h.player(5 * SOL)?;
    deposit(&mut h, &player, SOL)?;
    assert!(close(&mut h, &player).is_ok());
    let locker = locker_pda(&player.pubkey());
    assert!(h
        .send(&[deposit_ix(player.pubkey(), locker, 1_000)], &[&player])
        .is_err());
    assert!(h.send(&[withdraw_ix(player.pubkey(), locker, 1)], &[&player]).is_err());
    assert!(close(&mut h, &player).is_err());
    h.check_invariants()
}

#[test]
fn a_contract_total_below_the_balance_is_refused() -> TestResult {
    let (mut h, _) = Harness::initialized()?;
    let player = h.player(5 * SOL)?;
    deposit(&mut h, &player, SOL)?;
    // Forged state: the total says less than the locker holds.
    h.edit::<Config>(&config_pda(), |c| c.total_user_funds = SOL / 2)?;
    let outcome = close(&mut h, &player);
    assert_eq!(custom_error(&outcome), Some(code(FlickballError::MathOverflow)));
    assert!(!closed(&h, &player));
    Ok(())
}
