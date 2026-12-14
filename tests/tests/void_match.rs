//! Story 3.10a, `void_match` (spec §5.8): before expiry, the settle
//! authority (or the admin while paused) gives each player exactly their
//! own stake back with no fee and closes the Match. Nobody else; not the
//! admin while not paused; not from expiry on; only once; rent only to the
//! payer; wrong lockers; stray lamports. Invariants after every step.

use flickball::error::FlickballError;
use flickball::events::MatchVoided;
use flickball::state::{sizes, Config, FeeVault, Locker, Match};
use flickball_tests::{
    code, config_pda, custom_error, deposit_ix, events, fee_vault_pda, locker_pda, match_pda, match_terms,
    settle_authority, void_match_ix, Harness, Outcome, SOL,
};
use solana_keypair::Keypair;
use solana_signer::Signer;

type TestResult = Result<(), String>;

const FEE: u64 = 5_000;

/// Two players with 1 SOL each in match 1, and an admin key we hold.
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
    let admin = h.wallet(SOL)?;
    let key = admin.pubkey();
    h.edit::<Config>(&config_pda(), |c| c.admin = key)?;
    Ok((h, alice, bob, admin))
}

fn void(h: &mut Harness, signer: &Keypair) -> Result<Outcome, String> {
    let game: Match = h.read(&match_pda(1))?;
    Ok(h.send(&[void_match_ix(signer.pubkey(), 1, &game)], &[signer]))
}

fn balance(h: &Harness, p: &Keypair) -> Result<u64, String> {
    Ok(h.read::<Locker>(&locker_pda(&p.pubkey()))?.balance)
}

fn match_closed(h: &Harness) -> bool {
    h.svm.get_account(&match_pda(1)).is_none_or(|a| a.lamports == 0)
}

fn pause(h: &mut Harness, paused: bool) -> Result<(), String> {
    h.edit::<Config>(&config_pda(), |c| c.paused = paused)
}

#[test]
fn the_server_voids_a_match_with_no_fee() -> TestResult {
    let (mut h, alice, bob, _) = in_a_match(SOL / 10)?;
    let server = settle_authority();
    let lamports = |h: &Harness, a| h.svm.get_balance(&a).unwrap_or(0);
    let before = (
        lamports(&h, locker_pda(&alice.pubkey())),
        lamports(&h, locker_pda(&bob.pubkey())),
        lamports(&h, server.pubkey()),
        h.read::<FeeVault>(&fee_vault_pda())?.accrued,
        lamports(&h, fee_vault_pda()),
    );

    let outcome = void(&mut h, &server)?;
    let meta = outcome.as_ref().map_err(|e| format!("{e:?}"))?;
    println!("void_match compute units: {}", meta.compute_units_consumed);

    assert_eq!(lamports(&h, locker_pda(&alice.pubkey())), before.0 + SOL / 10);
    assert_eq!(lamports(&h, locker_pda(&bob.pubkey())), before.1 + SOL / 10);
    // The server pays the fee and gets the match's rent back.
    assert_eq!(lamports(&h, server.pubkey()), before.2 + h.rent(sizes::MATCH) - FEE);
    // No fee: the vault is untouched.
    assert_eq!(h.read::<FeeVault>(&fee_vault_pda())?.accrued, before.3);
    assert_eq!(lamports(&h, fee_vault_pda()), before.4);
    assert!(match_closed(&h));
    for p in [&alice, &bob] {
        let l: Locker = h.read(&locker_pda(&p.pubkey()))?;
        assert_eq!((l.balance, l.active_match), (SOL, 0));
    }
    assert_eq!(h.read::<Config>(&config_pda())?.total_user_funds, 2 * SOL);
    let emitted = events::<MatchVoided>(&outcome);
    assert_eq!(emitted.iter().map(|e| e.match_id).collect::<Vec<_>>(), vec![1]);
    h.check_invariants()
}

#[test]
fn the_server_can_void_whether_or_not_paused() -> TestResult {
    let (mut h, _, _, _) = in_a_match(SOL / 10)?;
    pause(&mut h, true)?;
    assert!(void(&mut h, &settle_authority())?.is_ok());
    h.check_invariants()
}

#[test]
fn the_admin_can_void_only_while_paused() -> TestResult {
    let (mut h, alice, _, admin) = in_a_match(SOL / 10)?;
    let outcome = void(&mut h, &admin)?;
    assert_eq!(custom_error(&outcome), Some(code(FlickballError::Unauthorized)));
    assert!(!match_closed(&h));
    pause(&mut h, true)?;
    assert!(void(&mut h, &admin)?.is_ok());
    assert_eq!(balance(&h, &alice)?, SOL);
    h.check_invariants()
}

#[test]
fn nobody_else_can_void() -> TestResult {
    let (mut h, alice, bob, _) = in_a_match(SOL / 10)?;
    let stranger = h.wallet(SOL)?;
    pause(&mut h, true)?;
    for signer in [&stranger, &alice, &bob] {
        let outcome = void(&mut h, signer)?;
        assert_eq!(custom_error(&outcome), Some(code(FlickballError::Unauthorized)));
    }
    // An old settle authority loses the right once it is replaced.
    let old = settle_authority();
    let new = h.wallet(SOL)?;
    let key = new.pubkey();
    h.edit::<Config>(&config_pda(), |c| c.settle_authority = key)?;
    pause(&mut h, false)?;
    let outcome = void(&mut h, &old)?;
    assert_eq!(custom_error(&outcome), Some(code(FlickballError::Unauthorized)));
    assert!(!match_closed(&h));
    assert!(void(&mut h, &new)?.is_ok());
    h.check_invariants()
}

#[test]
fn the_authority_must_sign() -> TestResult {
    let (mut h, _, _, _) = in_a_match(SOL / 10)?;
    let payer = h.wallet(SOL)?;
    let game: Match = h.read(&match_pda(1))?;
    let mut ix = void_match_ix(settle_authority().pubkey(), 1, &game);
    if let Some(meta) = ix.accounts.get_mut(1) {
        meta.is_signer = false;
    }
    assert!(h.send(&[ix], &[&payer]).is_err());
    assert!(!match_closed(&h));
    h.check_invariants()
}

#[test]
fn not_from_expiry_on() -> TestResult {
    let (mut h, alice, _, admin) = in_a_match(SOL / 10)?;
    let expires_at = h.read::<Match>(&match_pda(1))?.expires_at;
    h.advance(expires_at - h.now());
    let outcome = void(&mut h, &settle_authority())?;
    assert_eq!(custom_error(&outcome), Some(code(FlickballError::MatchExpired)));
    pause(&mut h, true)?;
    let outcome = void(&mut h, &admin)?;
    assert_eq!(custom_error(&outcome), Some(code(FlickballError::MatchExpired)));
    assert_eq!(balance(&h, &alice)?, SOL - SOL / 10);
    h.check_invariants()
}

#[test]
fn works_one_second_before_expiry() -> TestResult {
    let (mut h, alice, _, _) = in_a_match(SOL / 10)?;
    let expires_at = h.read::<Match>(&match_pda(1))?.expires_at;
    h.advance(expires_at - 1 - h.now());
    assert!(void(&mut h, &settle_authority())?.is_ok());
    assert_eq!(balance(&h, &alice)?, SOL);
    h.check_invariants()
}

#[test]
fn each_player_gets_exactly_their_own_stake() -> TestResult {
    for stake in [1u64, 7, SOL] {
        let (mut h, alice, bob, _) = in_a_match(stake)?;
        h.send(&[deposit_ix(bob.pubkey(), locker_pda(&bob.pubkey()), SOL / 3)], &[&bob])
            .map_err(|e| format!("{e:?}"))?;
        assert!(void(&mut h, &settle_authority())?.is_ok());
        assert_eq!((balance(&h, &alice)?, balance(&h, &bob)?), (SOL, SOL + SOL / 3));
        h.check_invariants()?;
    }
    Ok(())
}

#[test]
fn a_match_is_voided_only_once() -> TestResult {
    let (mut h, alice, _, _) = in_a_match(SOL / 10)?;
    let server = settle_authority();
    let game: Match = h.read(&match_pda(1))?;
    assert!(h.send(&[void_match_ix(server.pubkey(), 1, &game)], &[&server]).is_ok());
    h.advance(1);
    assert!(h.send(&[void_match_ix(server.pubkey(), 1, &game)], &[&server]).is_err());
    assert_eq!(balance(&h, &alice)?, SOL);
    h.check_invariants()
}

#[test]
fn the_rent_can_only_go_to_the_payer() -> TestResult {
    let (mut h, _, _, admin) = in_a_match(SOL / 10)?;
    let server = settle_authority();
    let mut game: Match = h.read(&match_pda(1))?;
    game.rent_payer = admin.pubkey();
    let outcome = h.send(&[void_match_ix(server.pubkey(), 1, &game)], &[&server]);
    assert_eq!(custom_error(&outcome), Some(code(FlickballError::Unauthorized)));
    assert!(!match_closed(&h));
    h.check_invariants()
}

#[test]
fn the_lockers_must_be_the_players_lockers() -> TestResult {
    let (mut h, _, _, _) = in_a_match(SOL / 10)?;
    let carol = h.player(5 * SOL)?;
    let server = settle_authority();
    let game: Match = h.read(&match_pda(1))?;
    let mut ix = void_match_ix(server.pubkey(), 1, &game);
    if let Some(meta) = ix.accounts.get_mut(4) {
        meta.pubkey = locker_pda(&carol.pubkey());
    }
    assert!(h.send(&[ix], &[&server]).is_err());
    let mut ix = void_match_ix(server.pubkey(), 1, &game);
    ix.accounts.swap(3, 4);
    assert!(h.send(&[ix], &[&server]).is_err());
    assert!(!match_closed(&h));
    h.check_invariants()
}

#[test]
fn sol_sent_to_the_match_goes_to_the_rent_payer() -> TestResult {
    let (mut h, alice, bob, _) = in_a_match(SOL / 10)?;
    h.svm.airdrop(&match_pda(1), SOL).map_err(|e| format!("{e:?}"))?;
    let server = settle_authority();
    let before = h.svm.get_balance(&server.pubkey()).unwrap_or(0);
    assert!(void(&mut h, &server)?.is_ok());
    assert_eq!((balance(&h, &alice)?, balance(&h, &bob)?), (SOL, SOL));
    assert_eq!(
        h.svm.get_balance(&server.pubkey()),
        Some(before + h.rent(sizes::MATCH) + SOL - FEE)
    );
    h.check_invariants()
}
