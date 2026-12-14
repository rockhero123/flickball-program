//! Story 3.5, `deposit` (spec §5.2): happy path, the locker and contract
//! caps (exactly on the cap and one lamport past it), zero, paused, someone
//! else's locker, a wallet without the SOL, no locker, overflow and stray
//! lamports; invariants checked after every step.

use flickball::error::FlickballError;
use flickball::events::Deposited;
use flickball::state::{sizes, Config, Locker};
use flickball_tests::{
    code, config_pda, custom_error, deposit_ix, events, launch_settings, locker_pda, Harness, Outcome, SOL,
};
use solana_keypair::Keypair;
use solana_signer::Signer;

type TestResult = Result<(), String>;

const FEE: u64 = 5_000;

fn deposit(h: &mut Harness, player: &Keypair, amount: u64) -> Outcome {
    h.send(
        &[deposit_ix(player.pubkey(), locker_pda(&player.pubkey()), amount)],
        &[player],
    )
}

fn balance(h: &Harness, player: &Keypair) -> Result<u64, String> {
    Ok(h.read::<Locker>(&locker_pda(&player.pubkey()))?.balance)
}

fn total(h: &Harness) -> Result<u64, String> {
    Ok(h.read::<Config>(&config_pda())?.total_user_funds)
}

#[test]
fn sol_moves_from_the_wallet_into_the_locker() -> TestResult {
    let (mut h, _) = Harness::initialized()?;
    let player = h.player(2 * SOL)?;
    let wallet_before = h.svm.get_balance(&player.pubkey()).unwrap_or(0);
    let locker = locker_pda(&player.pubkey());
    let locker_before = h.svm.get_balance(&locker).unwrap_or(0);

    let outcome = deposit(&mut h, &player, SOL / 2);
    assert!(outcome.is_ok(), "{outcome:?}");

    assert_eq!(h.svm.get_balance(&player.pubkey()), Some(wallet_before - SOL / 2 - FEE));
    assert_eq!(h.svm.get_balance(&locker), Some(locker_before + SOL / 2));
    assert_eq!((balance(&h, &player)?, total(&h)?), (SOL / 2, SOL / 2));
    let emitted = events::<Deposited>(&outcome);
    assert_eq!(
        emitted
            .iter()
            .map(|e| (e.owner, e.amount, e.balance))
            .collect::<Vec<_>>(),
        vec![(player.pubkey(), SOL / 2, SOL / 2)]
    );
    h.check_invariants()?;

    // A second deposit adds up, in the locker and in the contract total.
    assert!(deposit(&mut h, &player, 1).is_ok());
    assert_eq!((balance(&h, &player)?, total(&h)?), (SOL / 2 + 1, SOL / 2 + 1));
    h.check_invariants()
}

#[test]
fn the_locker_cap_is_allowed_exactly_and_not_one_lamport_more() -> TestResult {
    let (mut h, _) = Harness::initialized()?;
    let cap = launch_settings().locker_cap;
    let player = h.player(10 * SOL)?;

    // One lamport past the cap in a single deposit is refused.
    let outcome = deposit(&mut h, &player, cap + 1);
    assert_eq!(custom_error(&outcome), Some(code(FlickballError::LockerCapExceeded)));
    assert_eq!(balance(&h, &player)?, 0);

    // Landing exactly on the cap, in two deposits, is accepted.
    assert!(deposit(&mut h, &player, cap - 1).is_ok());
    assert!(deposit(&mut h, &player, 1).is_ok());
    assert_eq!(balance(&h, &player)?, cap);
    // Then even one lamport more is refused.
    let outcome = deposit(&mut h, &player, 1);
    assert_eq!(custom_error(&outcome), Some(code(FlickballError::LockerCapExceeded)));
    assert_eq!((balance(&h, &player)?, total(&h)?), (cap, cap));
    h.check_invariants()
}

#[test]
fn the_contract_cap_counts_every_player() -> TestResult {
    let (mut h, _) = Harness::initialized()?;
    // A small contract cap, so two players reach it.
    h.edit::<Config>(&config_pda(), |c| c.contract_cap = SOL)?;
    let alice = h.player(10 * SOL)?;
    let bob = h.player(10 * SOL)?;

    assert!(deposit(&mut h, &alice, SOL / 2).is_ok());
    let outcome = deposit(&mut h, &bob, SOL / 2 + 1);
    assert_eq!(custom_error(&outcome), Some(code(FlickballError::ContractCapExceeded)));
    // Exactly on the contract cap is accepted.
    assert!(deposit(&mut h, &bob, SOL / 2).is_ok());
    assert_eq!(total(&h)?, SOL);
    let outcome = deposit(&mut h, &alice, 1);
    assert_eq!(custom_error(&outcome), Some(code(FlickballError::ContractCapExceeded)));
    assert_eq!((balance(&h, &alice)?, balance(&h, &bob)?), (SOL / 2, SOL / 2));
    h.check_invariants()
}

#[test]
fn a_zero_deposit_is_rejected() -> TestResult {
    let (mut h, _) = Harness::initialized()?;
    let player = h.player(SOL)?;
    let outcome = deposit(&mut h, &player, 0);
    assert_eq!(custom_error(&outcome), Some(code(FlickballError::ZeroAmount)));
    h.check_invariants()
}

#[test]
fn deposits_are_blocked_while_paused_and_work_again_after() -> TestResult {
    let (mut h, _) = Harness::initialized()?;
    let player = h.player(SOL)?;
    // `pause`/`unpause` arrive in stories 3.12 and 3.13; set the flag directly.
    h.edit::<Config>(&config_pda(), |c| c.paused = true)?;
    let wallet = h.svm.get_balance(&player.pubkey()).unwrap_or(0);
    let outcome = deposit(&mut h, &player, 1_000);
    assert_eq!(custom_error(&outcome), Some(code(FlickballError::Paused)));
    assert_eq!(h.svm.get_balance(&player.pubkey()), Some(wallet - FEE));
    assert_eq!((balance(&h, &player)?, total(&h)?), (0, 0));
    h.check_invariants()?;

    h.edit::<Config>(&config_pda(), |c| c.paused = false)?;
    assert!(deposit(&mut h, &player, 1_000).is_ok());
    h.check_invariants()
}

#[test]
fn nobody_deposits_into_a_locker_that_is_not_theirs() -> TestResult {
    let (mut h, _) = Harness::initialized()?;
    let victim = h.player(SOL)?;
    let attacker = h.player(SOL)?;

    // The victim's locker with the attacker as signer: the address doesn't
    // come from the signer, so it is refused.
    let outcome = h.send(
        &[deposit_ix(attacker.pubkey(), locker_pda(&victim.pubkey()), 1_000)],
        &[&attacker],
    );
    assert!(outcome.is_err());

    // Naming the victim as owner needs the victim's signature.
    let mut ix = deposit_ix(victim.pubkey(), locker_pda(&victim.pubkey()), 1_000);
    if let Some(owner) = ix.accounts.first_mut() {
        owner.is_signer = false;
    }
    assert!(h.send(&[ix], &[&attacker]).is_err());

    // A locker whose stored owner differs from its address (forged state)
    // is refused by the owner check.
    h.edit::<Locker>(&locker_pda(&attacker.pubkey()), |l| l.owner = victim.pubkey())?;
    let outcome = deposit(&mut h, &attacker, 1_000);
    assert_eq!(custom_error(&outcome), Some(code(FlickballError::Unauthorized)));
    h.edit::<Locker>(&locker_pda(&attacker.pubkey()), |l| l.owner = attacker.pubkey())?;

    assert_eq!((balance(&h, &victim)?, balance(&h, &attacker)?, total(&h)?), (0, 0, 0));
    h.check_invariants()
}

#[test]
fn a_wallet_without_the_sol_or_without_a_locker_changes_nothing() -> TestResult {
    let (mut h, _) = Harness::initialized()?;
    let player = h.player(SOL)?;
    let outcome = deposit(&mut h, &player, SOL);
    assert!(outcome.is_err(), "the wallet can't also pay the fee and keep its rent");
    assert_eq!((balance(&h, &player)?, total(&h)?), (0, 0));

    let stranger = h.wallet(SOL)?;
    assert!(deposit(&mut h, &stranger, 1_000).is_err());
    assert!(h.svm.get_account(&locker_pda(&stranger.pubkey())).is_none());
    h.check_invariants()
}

#[test]
fn sums_that_would_overflow_are_refused() -> TestResult {
    let (mut h, _) = Harness::initialized()?;
    let player = h.player(SOL)?;
    let locker = locker_pda(&player.pubkey());
    h.edit::<Config>(&config_pda(), |c| {
        c.locker_cap = u64::MAX;
        c.contract_cap = u64::MAX;
    })?;
    // Forged states near u64::MAX (the invariants don't hold here, on purpose).
    h.edit::<Locker>(&locker, |l| l.balance = u64::MAX - 10)?;
    assert_eq!(
        custom_error(&deposit(&mut h, &player, 11)),
        Some(code(FlickballError::MathOverflow))
    );
    h.edit::<Locker>(&locker, |l| l.balance = 0)?;
    h.edit::<Config>(&config_pda(), |c| c.total_user_funds = u64::MAX - 10)?;
    assert_eq!(
        custom_error(&deposit(&mut h, &player, 11)),
        Some(code(FlickballError::MathOverflow))
    );
    Ok(())
}

#[test]
fn stray_lamports_never_count_as_balance_or_toward_the_cap() -> TestResult {
    let (mut h, _) = Harness::initialized()?;
    let player = h.player(10 * SOL)?;
    let locker = locker_pda(&player.pubkey());
    // Someone sends 5 SOL straight to the locker: more than the locker cap.
    h.svm.airdrop(&locker, 5 * SOL).map_err(|e| format!("{e:?}"))?;
    let cap = launch_settings().locker_cap;
    assert!(deposit(&mut h, &player, cap).is_ok());
    assert_eq!((balance(&h, &player)?, total(&h)?), (cap, cap));
    assert_eq!(h.svm.get_balance(&locker), Some(h.rent(sizes::LOCKER) + 5 * SOL + cap));
    h.check_invariants()
}

#[test]
fn many_players_keep_the_total_exact() -> TestResult {
    let (mut h, _) = Harness::initialized()?;
    let mut expected = 0;
    for i in 1..=8_u64 {
        let player = h.player(2 * SOL)?;
        assert!(deposit(&mut h, &player, i * 1_000_003).is_ok());
        expected += i * 1_000_003;
    }
    assert_eq!(total(&h)?, expected);
    h.check_invariants()
}
