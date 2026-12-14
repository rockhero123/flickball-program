//! Story 3.9, `settle_match` (spec §5.7): the winner gets pot − fee, the fee
//! vault the fee, the Match closes with its rent back to whoever paid it.
//! Only the current settle authority; the winner must be a player; never
//! twice or from expiry on; exact split; prizes above the locker cap; while
//! paused; wrong accounts; stray lamports. Invariants after every step.

use flickball::error::FlickballError;
use flickball::events::MatchSettled;
use flickball::instructions::split_pot;
use flickball::state::{sizes, Config, FeeVault, Locker, Match};
use flickball_tests::{
    code, config_pda, custom_error, deposit_ix, events, fee_vault_pda, locker_pda, match_pda, match_terms,
    settle_authority, settle_match_ix, Harness, SOL,
};
use solana_keypair::Keypair;
use solana_signer::Signer;

type TestResult = Result<(), String>;

const STAKE: u64 = SOL / 10;
const FEE: u64 = 5_000;

/// Two players with 1 SOL each and match 1 between them at `stake` each.
fn in_a_match(stake: u64) -> Result<(Harness, Keypair, Keypair), String> {
    let (mut h, _) = Harness::initialized()?;
    let alice = h.player(5 * SOL)?;
    let bob = h.player(5 * SOL)?;
    for p in [&alice, &bob] {
        h.send(&[deposit_ix(p.pubkey(), locker_pda(&p.pubkey()), SOL)], &[p])
            .map_err(|e| format!("deposit failed: {e:?}"))?;
    }
    let terms = match_terms(1, alice.pubkey(), bob.pubkey(), stake, h.now());
    h.open_match(&alice, &bob, terms)
        .map_err(|e| format!("open_match failed: {e:?}"))?;
    Ok((h, alice, bob))
}

fn balance(h: &Harness, p: &Keypair) -> Result<u64, String> {
    Ok(h.read::<Locker>(&locker_pda(&p.pubkey()))?.balance)
}

fn accrued(h: &Harness) -> Result<u64, String> {
    Ok(h.read::<FeeVault>(&fee_vault_pda())?.accrued)
}

fn match_closed(h: &Harness) -> bool {
    h.svm.get_account(&match_pda(1)).is_none_or(|a| a.lamports == 0)
}

#[test]
fn the_winner_gets_the_pot_minus_the_fee() -> TestResult {
    for winner_is_a in [true, false] {
        let (mut h, alice, bob) = in_a_match(STAKE)?;
        let (winner, loser) = if winner_is_a { (&alice, &bob) } else { (&bob, &alice) };
        let server = settle_authority().pubkey();
        let lamports = |h: &Harness, a| h.svm.get_balance(&a).unwrap_or(0);
        let before = (
            lamports(&h, locker_pda(&winner.pubkey())),
            lamports(&h, locker_pda(&loser.pubkey())),
            lamports(&h, fee_vault_pda()),
            lamports(&h, server),
        );

        let outcome = h.settle(1, winner.pubkey())?;
        let meta = outcome.as_ref().map_err(|e| format!("{e:?}"))?;
        println!("settle_match compute units: {}", meta.compute_units_consumed);

        // Pot 0.2 SOL: fee 10 % = 0.02, prize 0.18.
        let (prize, fee) = (18 * SOL / 100, 2 * SOL / 100);
        assert_eq!(lamports(&h, locker_pda(&winner.pubkey())), before.0 + prize);
        assert_eq!(lamports(&h, locker_pda(&loser.pubkey())), before.1);
        assert_eq!(lamports(&h, fee_vault_pda()), before.2 + fee);
        // The server gets the match rent back, less the transaction fee.
        assert_eq!(lamports(&h, server), before.3 + h.rent(sizes::MATCH) - FEE);
        assert!(match_closed(&h));
        assert_eq!(
            (balance(&h, winner)?, balance(&h, loser)?),
            (SOL - STAKE + prize, SOL - STAKE)
        );
        for p in [&alice, &bob] {
            assert_eq!(h.read::<Locker>(&locker_pda(&p.pubkey()))?.active_match, 0);
        }
        assert_eq!(accrued(&h)?, fee);
        assert_eq!(h.read::<Config>(&config_pda())?.total_user_funds, 2 * SOL - fee);
        let emitted = events::<MatchSettled>(&outcome);
        assert_eq!(
            emitted
                .iter()
                .map(|e| (e.match_id, e.winner, e.prize, e.fee))
                .collect::<Vec<_>>(),
            vec![(1, winner.pubkey(), prize, fee)]
        );
        h.check_invariants()?;
    }
    Ok(())
}

#[test]
fn only_the_current_settle_authority_can_settle() -> TestResult {
    let (mut h, alice, bob) = in_a_match(STAKE)?;
    let game: Match = h.read(&match_pda(1))?;
    // A player naming themselves.
    let outcome = h.send(&[settle_match_ix(alice.pubkey(), 1, &game, alice.pubkey())], &[&alice]);
    assert_eq!(custom_error(&outcome), Some(code(FlickballError::Unauthorized)));

    // After the key is replaced (set_settle_authority, story 3.18), the old
    // key can't settle; the new one can, and the rent still goes back to the
    // old key that paid it.
    let new_server = h.wallet(SOL)?;
    h.edit::<Config>(&config_pda(), |c| c.settle_authority = new_server.pubkey())?;
    let old = settle_authority();
    let outcome = h.send(&[settle_match_ix(old.pubkey(), 1, &game, alice.pubkey())], &[&old]);
    assert_eq!(custom_error(&outcome), Some(code(FlickballError::Unauthorized)));
    let old_before = h.svm.get_balance(&old.pubkey()).unwrap_or(0);
    let outcome = h.send(
        &[settle_match_ix(new_server.pubkey(), 1, &game, bob.pubkey())],
        &[&new_server],
    );
    assert!(outcome.is_ok(), "{outcome:?}");
    assert_eq!(
        h.svm.get_balance(&old.pubkey()),
        Some(old_before + h.rent(sizes::MATCH))
    );
    h.check_invariants()
}

#[test]
fn the_rent_can_only_go_to_the_payer() -> TestResult {
    let (mut h, alice, _) = in_a_match(STAKE)?;
    let mut game: Match = h.read(&match_pda(1))?;
    game.rent_payer = alice.pubkey();
    let settle = settle_authority();
    let outcome = h.send(
        &[settle_match_ix(settle.pubkey(), 1, &game, alice.pubkey())],
        &[&settle],
    );
    assert_eq!(custom_error(&outcome), Some(code(FlickballError::Unauthorized)));
    assert!(!match_closed(&h));
    h.check_invariants()
}

#[test]
fn the_winner_must_be_one_of_the_players() -> TestResult {
    let (mut h, _, _) = in_a_match(STAKE)?;
    let outsider = h.player(5 * SOL)?;
    let outcome = h.settle(1, outsider.pubkey())?;
    assert_eq!(custom_error(&outcome), Some(code(FlickballError::NotAPlayer)));
    assert!(!match_closed(&h));
    h.check_invariants()
}

#[test]
fn a_match_is_settled_only_once() -> TestResult {
    let (mut h, alice, bob) = in_a_match(STAKE)?;
    let game: Match = h.read(&match_pda(1))?;
    assert!(h.settle(1, alice.pubkey())?.is_ok());
    let settle = settle_authority();
    for winner in [alice.pubkey(), bob.pubkey()] {
        let outcome = h.send(&[settle_match_ix(settle.pubkey(), 1, &game, winner)], &[&settle]);
        assert!(outcome.is_err());
    }
    assert_eq!(accrued(&h)?, 2 * SOL / 100);
    h.check_invariants()
}

#[test]
fn a_match_cannot_be_settled_from_its_expiry_on() -> TestResult {
    let (mut h, alice, _) = in_a_match(STAKE)?;
    let expires_at = h.read::<Match>(&match_pda(1))?.expires_at;
    // At expiry: only a refund is possible.
    h.advance(expires_at - h.now());
    let outcome = h.settle(1, alice.pubkey())?;
    assert_eq!(custom_error(&outcome), Some(code(FlickballError::MatchExpired)));
    assert!(!match_closed(&h));

    // One second before expiry it still works.
    let (mut h, alice, _) = in_a_match(STAKE)?;
    let expires_at = h.read::<Match>(&match_pda(1))?.expires_at;
    h.advance(expires_at - 1 - h.now());
    assert!(h.settle(1, alice.pubkey())?.is_ok());
    h.check_invariants()
}

#[test]
fn the_split_is_exact_for_odd_stakes() -> TestResult {
    for stake in [1u64, 5, 7, 333_333_333] {
        let (mut h, alice, bob) = in_a_match(stake)?;
        let (prize, fee) = split_pot(stake, 1_000).map_err(|e| e.to_string())?;
        assert_eq!(prize + fee, 2 * stake);
        assert!(h.settle(1, bob.pubkey())?.is_ok());
        assert_eq!(balance(&h, &bob)?, SOL - stake + prize);
        assert_eq!(balance(&h, &alice)?, SOL - stake);
        assert_eq!(accrued(&h)?, fee);
        h.check_invariants()?;
    }
    Ok(())
}

#[test]
fn the_fee_is_the_one_the_match_opened_with() -> TestResult {
    let (mut h, alice, _) = in_a_match(STAKE)?;
    // Forged later change: fee_bps is fixed (Q3), but the match keeps its own copy anyway.
    h.edit::<Config>(&config_pda(), |c| c.fee_bps = 0)?;
    assert!(h.settle(1, alice.pubkey())?.is_ok());
    assert_eq!(accrued(&h)?, 2 * SOL / 100);
    h.check_invariants()
}

#[test]
fn a_prize_may_take_the_balance_above_the_locker_cap() -> TestResult {
    let (mut h, alice, _) = in_a_match(STAKE)?;
    let cap = h.read::<Config>(&config_pda())?.locker_cap;
    // Alice's locker already at the cap (her stake is in the match).
    let top_up = cap - balance(&h, &alice)?;
    h.send(
        &[deposit_ix(alice.pubkey(), locker_pda(&alice.pubkey()), top_up)],
        &[&alice],
    )
    .map_err(|e| format!("{e:?}"))?;
    assert!(h.settle(1, alice.pubkey())?.is_ok());
    assert!(balance(&h, &alice)? > cap);
    h.check_invariants()
}

#[test]
fn settling_works_while_paused() -> TestResult {
    let (mut h, alice, _) = in_a_match(STAKE)?;
    h.edit::<Config>(&config_pda(), |c| c.paused = true)?;
    assert!(h.settle(1, alice.pubkey())?.is_ok());
    h.check_invariants()
}

#[test]
fn the_lockers_must_be_the_players_lockers() -> TestResult {
    let (mut h, alice, bob) = in_a_match(STAKE)?;
    let carol = h.player(5 * SOL)?;
    let game: Match = h.read(&match_pda(1))?;
    let settle = settle_authority();
    // Carol's locker in place of Bob's, and the two players' lockers swapped.
    let mut ix = settle_match_ix(settle.pubkey(), 1, &game, bob.pubkey());
    if let Some(meta) = ix.accounts.get_mut(4) {
        meta.pubkey = locker_pda(&carol.pubkey());
    }
    assert!(h.send(&[ix], &[&settle]).is_err());
    let mut ix = settle_match_ix(settle.pubkey(), 1, &game, alice.pubkey());
    ix.accounts.swap(3, 4);
    assert!(h.send(&[ix], &[&settle]).is_err());
    assert!(!match_closed(&h));
    assert_eq!(balance(&h, &carol)?, 0);
    h.check_invariants()
}

#[test]
fn sol_sent_to_the_match_goes_to_the_rent_payer() -> TestResult {
    let (mut h, alice, _) = in_a_match(STAKE)?;
    h.svm.airdrop(&match_pda(1), SOL).map_err(|e| format!("{e:?}"))?;
    let server = settle_authority().pubkey();
    let before = h.svm.get_balance(&server).unwrap_or(0);
    assert!(h.settle(1, alice.pubkey())?.is_ok());
    // The prize is computed from the stake, never from the account's lamports.
    assert_eq!(balance(&h, &alice)?, SOL - STAKE + 18 * SOL / 100);
    assert_eq!(
        h.svm.get_balance(&server),
        Some(before + h.rent(sizes::MATCH) + SOL - FEE)
    );
    h.check_invariants()
}
