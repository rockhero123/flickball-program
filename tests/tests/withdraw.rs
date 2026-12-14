//! Story 3.6, `withdraw` (spec §5.3): happy path, everything at once, more
//! than the balance (rent and stakes in a match can't leave), zero, while
//! paused, while over the caps, someone else's locker, stray lamports and
//! an underflow; invariants checked after every step.

use flickball::error::FlickballError;
use flickball::events::Withdrawn;
use flickball::state::{sizes, Config, Locker};
use flickball_tests::{
    code, config_pda, custom_error, deposit_ix, events, locker_pda, match_terms, withdraw_ix, Harness, Outcome, SOL,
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

fn withdraw(h: &mut Harness, player: &Keypair, amount: u64) -> Outcome {
    h.send(
        &[withdraw_ix(player.pubkey(), locker_pda(&player.pubkey()), amount)],
        &[player],
    )
}

fn balance(h: &Harness, player: &Keypair) -> Result<u64, String> {
    Ok(h.read::<Locker>(&locker_pda(&player.pubkey()))?.balance)
}

fn total(h: &Harness) -> Result<u64, String> {
    Ok(h.read::<Config>(&config_pda())?.total_user_funds)
}

/// An initialized program and a player with `amount` in their locker.
fn funded(amount: u64) -> Result<(Harness, Keypair), String> {
    let (mut h, _) = Harness::initialized()?;
    let player = h.player(5 * SOL)?;
    deposit(&mut h, &player, amount)?;
    Ok((h, player))
}

#[test]
fn sol_goes_back_from_the_locker_to_the_wallet() -> TestResult {
    let (mut h, player) = funded(SOL)?;
    let locker = locker_pda(&player.pubkey());
    let wallet = h.svm.get_balance(&player.pubkey()).unwrap_or(0);
    let held = h.svm.get_balance(&locker).unwrap_or(0);

    let outcome = withdraw(&mut h, &player, SOL / 4);
    assert!(outcome.is_ok(), "{outcome:?}");

    assert_eq!(h.svm.get_balance(&player.pubkey()), Some(wallet + SOL / 4 - FEE));
    assert_eq!(h.svm.get_balance(&locker), Some(held - SOL / 4));
    assert_eq!((balance(&h, &player)?, total(&h)?), (3 * SOL / 4, 3 * SOL / 4));
    let emitted = events::<Withdrawn>(&outcome);
    assert_eq!(
        emitted
            .iter()
            .map(|e| (e.owner, e.amount, e.balance))
            .collect::<Vec<_>>(),
        vec![(player.pubkey(), SOL / 4, 3 * SOL / 4)]
    );
    h.check_invariants()
}

#[test]
fn the_whole_balance_can_leave_and_the_rent_stays() -> TestResult {
    let (mut h, player) = funded(SOL)?;
    assert!(withdraw(&mut h, &player, SOL).is_ok());
    assert_eq!((balance(&h, &player)?, total(&h)?), (0, 0));
    assert_eq!(
        h.svm.get_balance(&locker_pda(&player.pubkey())),
        Some(h.rent(sizes::LOCKER))
    );
    // Nothing more: the rent is not balance.
    let outcome = withdraw(&mut h, &player, 1);
    assert_eq!(custom_error(&outcome), Some(code(FlickballError::InsufficientBalance)));
    h.check_invariants()
}

#[test]
fn more_than_the_balance_is_refused() -> TestResult {
    let (mut h, player) = funded(SOL)?;
    let outcome = withdraw(&mut h, &player, SOL + 1);
    assert_eq!(custom_error(&outcome), Some(code(FlickballError::InsufficientBalance)));
    let outcome = withdraw(&mut h, &player, u64::MAX);
    assert_eq!(custom_error(&outcome), Some(code(FlickballError::InsufficientBalance)));
    assert_eq!((balance(&h, &player)?, total(&h)?), (SOL, SOL));
    h.check_invariants()
}

#[test]
fn a_zero_withdrawal_is_refused() -> TestResult {
    let (mut h, player) = funded(SOL)?;
    assert_eq!(
        custom_error(&withdraw(&mut h, &player, 0)),
        Some(code(FlickballError::ZeroAmount))
    );
    h.check_invariants()
}

#[test]
fn withdrawals_work_while_paused() -> TestResult {
    let (mut h, player) = funded(SOL)?;
    // `pause` arrives in story 3.12; set the flag directly.
    h.edit::<Config>(&config_pda(), |c| c.paused = true)?;
    let outcome = withdraw(&mut h, &player, SOL);
    assert!(outcome.is_ok(), "{outcome:?}");
    assert_eq!(balance(&h, &player)?, 0);
    h.check_invariants()
}

#[test]
fn withdrawals_work_while_over_the_caps() -> TestResult {
    let (mut h, player) = funded(SOL)?;
    // Caps lowered below what is already held (`lower_caps`, story 3.14).
    h.edit::<Config>(&config_pda(), |c| {
        c.locker_cap = 1;
        c.contract_cap = 1;
    })?;
    assert!(withdraw(&mut h, &player, SOL / 2).is_ok());
    assert!(withdraw(&mut h, &player, SOL / 2).is_ok());
    assert_eq!((balance(&h, &player)?, total(&h)?), (0, 0));
    h.check_invariants()
}

#[test]
fn stakes_locked_in_a_match_cannot_be_withdrawn() -> TestResult {
    let (mut h, alice) = funded(SOL)?;
    let bob = h.player(5 * SOL)?;
    deposit(&mut h, &bob, SOL)?;
    h.open_match(
        &alice,
        &bob,
        match_terms(7, alice.pubkey(), bob.pubkey(), SOL / 10, h.now()),
    )
    .map_err(|e| format!("open_match failed: {e:?}"))?;
    h.check_invariants()?;

    // Only what is left in the locker is available, even mid-match.
    let left = SOL - SOL / 10;
    let outcome = withdraw(&mut h, &alice, left + 1);
    assert_eq!(custom_error(&outcome), Some(code(FlickballError::InsufficientBalance)));
    assert!(withdraw(&mut h, &alice, left).is_ok());
    assert_eq!(balance(&h, &alice)?, 0);
    // Bob's balance and both stakes (still in the match) remain.
    assert_eq!(total(&h)?, (SOL - SOL / 10) + 2 * (SOL / 10));
    h.check_invariants()
}

#[test]
fn only_the_owner_can_withdraw() -> TestResult {
    let (mut h, victim) = funded(SOL)?;
    let attacker = h.player(5 * SOL)?;

    // The victim's locker with the attacker as signer: the address doesn't
    // come from the signer.
    let outcome = h.send(
        &[withdraw_ix(attacker.pubkey(), locker_pda(&victim.pubkey()), SOL)],
        &[&attacker],
    );
    assert!(outcome.is_err());

    // Naming the victim as owner needs the victim's signature.
    let mut ix = withdraw_ix(victim.pubkey(), locker_pda(&victim.pubkey()), SOL);
    if let Some(owner) = ix.accounts.first_mut() {
        owner.is_signer = false;
    }
    assert!(h.send(&[ix], &[&attacker]).is_err());

    // A locker whose stored owner differs from its address (forged state)
    // is refused by the owner check.
    deposit(&mut h, &attacker, SOL / 2)?;
    h.edit::<Locker>(&locker_pda(&attacker.pubkey()), |l| l.owner = victim.pubkey())?;
    let outcome = withdraw(&mut h, &attacker, SOL / 2);
    assert_eq!(custom_error(&outcome), Some(code(FlickballError::Unauthorized)));
    h.edit::<Locker>(&locker_pda(&attacker.pubkey()), |l| l.owner = attacker.pubkey())?;

    assert_eq!((balance(&h, &victim)?, balance(&h, &attacker)?), (SOL, SOL / 2));
    h.check_invariants()
}

#[test]
fn stray_lamports_are_not_withdrawable() -> TestResult {
    let (mut h, player) = funded(SOL / 2)?;
    let locker = locker_pda(&player.pubkey());
    h.svm.airdrop(&locker, SOL).map_err(|e| format!("{e:?}"))?;
    let outcome = withdraw(&mut h, &player, SOL / 2 + 1);
    assert_eq!(custom_error(&outcome), Some(code(FlickballError::InsufficientBalance)));
    assert!(withdraw(&mut h, &player, SOL / 2).is_ok());
    // The gift stays until the locker is closed (story 3.7).
    assert_eq!(h.svm.get_balance(&locker), Some(h.rent(sizes::LOCKER) + SOL));
    h.check_invariants()
}

#[test]
fn a_contract_total_below_the_balance_is_refused() -> TestResult {
    let (mut h, player) = funded(SOL)?;
    // Forged state: the total says less than the locker holds.
    h.edit::<Config>(&config_pda(), |c| c.total_user_funds = SOL / 2)?;
    let outcome = withdraw(&mut h, &player, SOL);
    assert_eq!(custom_error(&outcome), Some(code(FlickballError::MathOverflow)));
    assert_eq!(balance(&h, &player)?, SOL);
    Ok(())
}
