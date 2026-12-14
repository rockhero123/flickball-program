//! Story 3.4, `create_locker` (spec §5.1): happy path, one locker per
//! wallet, nobody can create one for another wallet, before initialize,
//! while paused, lamports sent to the address in advance, and a replay;
//! invariants checked after every step.

use anchor_lang::prelude::Pubkey;
use flickball::events::LockerCreated;
use flickball::state::{sizes, Config, Locker};
use flickball_tests::{config_pda, create_locker_ix, custom_error, events, locker_pda, program_id, Harness, SOL};
use solana_signer::Signer;

type TestResult = Result<(), String>;

#[test]
fn a_player_creates_their_own_empty_locker_and_pays_its_rent() -> TestResult {
    let (mut h, _) = Harness::initialized()?;
    let player = h.wallet(SOL)?;
    let locker = locker_pda(&player.pubkey());
    h.track(locker);

    let outcome = h.send(&[create_locker_ix(player.pubkey(), locker)], &[&player]);
    assert!(outcome.is_ok(), "{outcome:?}");

    let stored: Locker = h.read(&locker)?;
    assert_eq!(
        stored,
        Locker {
            version: 1,
            bump: Pubkey::find_program_address(&[b"locker", player.pubkey().as_ref()], &program_id()).1,
            owner: player.pubkey(),
            balance: 0,
            active_match: 0,
            last_match_id: 0,
            last_opened_at: 0,
            reserved: [0; 32],
        }
    );
    // The player paid exactly the rent plus the transaction fee.
    let rent = h.rent(sizes::LOCKER);
    assert_eq!(h.svm.get_balance(&locker), Some(rent));
    assert_eq!(h.svm.get_balance(&player.pubkey()), Some(SOL - rent - 5_000));
    // No user funds moved into the program.
    assert_eq!(h.read::<Config>(&config_pda())?.total_user_funds, 0);

    let emitted = events::<LockerCreated>(&outcome);
    assert_eq!(
        emitted.iter().map(|e| e.owner).collect::<Vec<_>>(),
        vec![player.pubkey()]
    );
    h.check_invariants()
}

#[test]
fn one_locker_per_wallet() -> TestResult {
    let (mut h, _) = Harness::initialized()?;
    let player = h.wallet(SOL)?;
    let locker = locker_pda(&player.pubkey());
    h.track(locker);
    assert!(h.send(&[create_locker_ix(player.pubkey(), locker)], &[&player]).is_ok());
    let first: Locker = h.read(&locker)?;
    let before = h.svm.get_balance(&player.pubkey());

    let again = h.send(&[create_locker_ix(player.pubkey(), locker)], &[&player]);
    assert!(again.is_err());
    assert_eq!(h.read::<Locker>(&locker)?, first);
    // Only the fee of the failed transaction was charged.
    assert_eq!(h.svm.get_balance(&player.pubkey()), before.map(|b| b - 5_000));
    h.check_invariants()
}

#[test]
fn nobody_can_create_a_locker_for_another_wallet() -> TestResult {
    let (mut h, _) = Harness::initialized()?;
    let attacker = h.wallet(SOL)?;
    let victim = Pubkey::new_unique();

    // The victim's locker address, with the attacker as signer: the seeds
    // come from the signer, so the address does not match.
    let outcome = h.send(
        &[create_locker_ix(attacker.pubkey(), locker_pda(&victim))],
        &[&attacker],
    );
    assert!(outcome.is_err());
    assert!(h.svm.get_account(&locker_pda(&victim)).is_none());

    // Naming the victim as owner needs the victim's signature, which the
    // attacker cannot produce: the transaction is refused before running.
    let mut ix = create_locker_ix(victim, locker_pda(&victim));
    if let Some(owner) = ix.accounts.first_mut() {
        owner.is_signer = false;
    }
    let outcome = h.send(&[ix], &[&attacker]);
    assert!(outcome.is_err());
    assert!(h.svm.get_account(&locker_pda(&victim)).is_none());

    // An address that is not a locker PDA at all is refused too.
    let outcome = h.send(
        &[create_locker_ix(attacker.pubkey(), Pubkey::new_unique())],
        &[&attacker],
    );
    assert!(outcome.is_err());
    h.check_invariants()
}

#[test]
fn lockers_need_an_initialized_program() -> TestResult {
    let mut h = Harness::new()?;
    let player = h.wallet(SOL)?;
    let outcome = h.send(
        &[create_locker_ix(player.pubkey(), locker_pda(&player.pubkey()))],
        &[&player],
    );
    // Anchor: the Config account is not initialized.
    assert_eq!(custom_error(&outcome), Some(3012));
    assert!(h.svm.get_account(&locker_pda(&player.pubkey())).is_none());
    h.check_invariants()
}

#[test]
fn it_works_while_paused() -> TestResult {
    let (mut h, _) = Harness::initialized()?;
    // `pause` arrives in story 3.12; set the flag directly to test now.
    h.edit::<Config>(&config_pda(), |c| c.paused = true)?;

    let player = h.wallet(SOL)?;
    let locker = locker_pda(&player.pubkey());
    h.track(locker);
    let outcome = h.send(&[create_locker_ix(player.pubkey(), locker)], &[&player]);
    assert!(outcome.is_ok(), "{outcome:?}");
    h.check_invariants()
}

#[test]
fn lamports_sent_to_the_address_in_advance_do_not_block_it() -> TestResult {
    let (mut h, _) = Harness::initialized()?;
    let player = h.wallet(SOL)?;
    let locker = locker_pda(&player.pubkey());
    h.track(locker);
    // Anyone can send SOL to the future locker address to try to block it
    // (at least what a plain account must hold, or the runtime refuses).
    let sent = 2_000_000;
    h.svm.airdrop(&locker, sent).map_err(|e| format!("{e:?}"))?;
    let before = h.svm.get_balance(&player.pubkey()).unwrap_or(0);

    let outcome = h.send(&[create_locker_ix(player.pubkey(), locker)], &[&player]);
    assert!(outcome.is_ok(), "{outcome:?}");
    let stored: Locker = h.read(&locker)?;
    assert_eq!((stored.owner, stored.balance), (player.pubkey(), 0));
    // The sent lamports already cover the rent, so the player only paid the
    // fee; the excess stays as stray lamports (returned on close), never balance.
    assert!(sent > h.rent(sizes::LOCKER));
    assert_eq!(h.svm.get_balance(&locker), Some(sent));
    assert_eq!(h.svm.get_balance(&player.pubkey()), Some(before - 5_000));
    h.check_invariants()
}

#[test]
fn many_players_each_get_their_own_locker() -> TestResult {
    let (mut h, _) = Harness::initialized()?;
    let mut owners = Vec::new();
    for _ in 0..10 {
        let player = h.wallet(SOL)?;
        let locker = locker_pda(&player.pubkey());
        h.track(locker);
        assert!(h.send(&[create_locker_ix(player.pubkey(), locker)], &[&player]).is_ok());
        owners.push((locker, player.pubkey()));
    }
    for (locker, owner) in owners {
        assert_eq!(h.read::<Locker>(&locker)?.owner, owner);
    }
    h.check_invariants()
}
