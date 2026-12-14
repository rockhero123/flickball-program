//! Story 3.18a, treasury change (spec §5.18): the admin proposes a new
//! treasury behind the 7-day time lock, executes it once the time lock has
//! passed, or cancels it. One pending change; not the current address;
//! before the end it fails; a cancelled change can never be executed; only
//! the admin. Afterwards fees go only to the new treasury, and no user
//! funds are touched. Invariants after every step.

use flickball::constants::CAP_RAISE_DELAY_SECS;
use flickball::error::FlickballError;
use flickball::events::{TreasuryChangeCancelled, TreasuryChangeProposed, TreasuryChanged};
use flickball::state::{Config, FeeVault, Locker};
use flickball_tests::{
    cancel_treasury_change_ix, code, collect_fees_ix, config_pda, custom_error, deposit_ix, events,
    execute_treasury_change_ix, fee_vault_pda, locker_pda, match_terms, propose_treasury_change_ix, settle_authority,
    Harness, SOL,
};
use solana_keypair::Keypair;
use solana_signer::Signer;

type TestResult = Result<(), String>;

/// A settled 0.1 SOL match (0.02 SOL of fees in the vault), the admin,
/// Alice (the winner) and a funded new treasury wallet.
fn with_fees() -> Result<(Harness, Keypair, Keypair, Keypair), String> {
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
    let admin = h.take_admin()?;
    let new = h.wallet(SOL)?;
    Ok((h, admin, alice, new))
}

fn config(h: &Harness) -> Result<Config, String> {
    h.read(&config_pda())
}

#[test]
fn propose_execute_and_fees_go_to_the_new_treasury() -> TestResult {
    let (mut h, admin, alice, new) = with_fees()?;
    let old = h.treasury()?;
    let outcome = h.send(&[propose_treasury_change_ix(admin.pubkey(), new.pubkey())], &[&admin]);
    let meta = outcome.as_ref().map_err(|e| format!("{e:?}"))?;
    println!("propose_treasury_change compute units: {}", meta.compute_units_consumed);
    let executable_at = h.now() + CAP_RAISE_DELAY_SECS;
    let proposed = events::<TreasuryChangeProposed>(&outcome);
    assert_eq!(
        proposed
            .iter()
            .map(|e| (e.treasury, e.executable_at))
            .collect::<Vec<_>>(),
        vec![(new.pubkey(), executable_at)]
    );
    // Nothing changes yet: fees still go to the old treasury only.
    assert_eq!(config(&h)?.treasury, old);
    let outcome = h.send(&[collect_fees_ix(admin.pubkey(), new.pubkey(), 1)], &[&admin]);
    assert!(outcome.is_err(), "{outcome:?}");

    h.advance(CAP_RAISE_DELAY_SECS);
    let alice_before = h.read::<Locker>(&locker_pda(&alice.pubkey()))?.balance;
    let total_before = config(&h)?.total_user_funds;
    let outcome = h.send(&[execute_treasury_change_ix(admin.pubkey())], &[&admin]);
    let meta = outcome.as_ref().map_err(|e| format!("{e:?}"))?;
    println!("execute_treasury_change compute units: {}", meta.compute_units_consumed);
    let c = config(&h)?;
    assert_eq!((c.treasury, c.pending_treasury), (new.pubkey(), None));
    let changed = events::<TreasuryChanged>(&outcome);
    assert_eq!(
        changed.iter().map(|e| (e.old, e.new)).collect::<Vec<_>>(),
        vec![(old, new.pubkey())]
    );
    // No user funds touched.
    assert_eq!(h.read::<Locker>(&locker_pda(&alice.pubkey()))?.balance, alice_before);
    assert_eq!(c.total_user_funds, total_before);

    // Fees still in the vault now go to the new treasury, never the old one.
    let outcome = h.send(&[collect_fees_ix(admin.pubkey(), old, 1)], &[&admin]);
    assert!(outcome.is_err(), "{outcome:?}");
    let accrued = h.read::<FeeVault>(&fee_vault_pda())?.accrued;
    let before = h.svm.get_balance(&new.pubkey()).unwrap_or(0);
    assert!(h
        .send(&[collect_fees_ix(admin.pubkey(), new.pubkey(), accrued)], &[&admin])
        .is_ok());
    assert_eq!(h.svm.get_balance(&new.pubkey()), Some(before + accrued));
    h.check_invariants()
}

#[test]
fn not_one_second_before_the_time_lock_ends() -> TestResult {
    let (mut h, admin, _, new) = with_fees()?;
    let old = h.treasury()?;
    assert!(h
        .send(&[propose_treasury_change_ix(admin.pubkey(), new.pubkey())], &[&admin])
        .is_ok());
    let outcome = h.send(&[execute_treasury_change_ix(admin.pubkey())], &[&admin]);
    assert_eq!(custom_error(&outcome), Some(code(FlickballError::TimelockActive)));
    h.advance(CAP_RAISE_DELAY_SECS - 1);
    let outcome = h.send(&[execute_treasury_change_ix(admin.pubkey())], &[&admin]);
    assert_eq!(custom_error(&outcome), Some(code(FlickballError::TimelockActive)));
    assert_eq!(config(&h)?.treasury, old);
    h.advance(1);
    assert!(h.send(&[execute_treasury_change_ix(admin.pubkey())], &[&admin]).is_ok());
    assert_eq!(config(&h)?.treasury, new.pubkey());
    h.check_invariants()
}

#[test]
fn one_pending_change_and_not_the_current_address() -> TestResult {
    let (mut h, admin, alice, new) = with_fees()?;
    let current = h.treasury()?;
    let outcome = h.send(&[propose_treasury_change_ix(admin.pubkey(), current)], &[&admin]);
    assert_eq!(custom_error(&outcome), Some(code(FlickballError::AlreadyInState)));
    assert!(h
        .send(&[propose_treasury_change_ix(admin.pubkey(), new.pubkey())], &[&admin])
        .is_ok());
    h.advance(1);
    let outcome = h.send(&[propose_treasury_change_ix(admin.pubkey(), alice.pubkey())], &[&admin]);
    assert_eq!(custom_error(&outcome), Some(code(FlickballError::ChangePending)));
    assert_eq!(config(&h)?.pending_treasury.map(|p| p.treasury), Some(new.pubkey()));
    h.check_invariants()
}

#[test]
fn a_cancelled_change_can_never_be_executed() -> TestResult {
    let (mut h, admin, _, new) = with_fees()?;
    let old = h.treasury()?;
    assert!(h
        .send(&[propose_treasury_change_ix(admin.pubkey(), new.pubkey())], &[&admin])
        .is_ok());
    let outcome = h.send(&[cancel_treasury_change_ix(admin.pubkey())], &[&admin]);
    let meta = outcome.as_ref().map_err(|e| format!("{e:?}"))?;
    println!("cancel_treasury_change compute units: {}", meta.compute_units_consumed);
    assert_eq!(events::<TreasuryChangeCancelled>(&outcome).len(), 1);
    assert_eq!(config(&h)?.pending_treasury, None);
    h.advance(CAP_RAISE_DELAY_SECS);
    let outcome = h.send(&[execute_treasury_change_ix(admin.pubkey())], &[&admin]);
    assert_eq!(custom_error(&outcome), Some(code(FlickballError::NoPendingChange)));
    assert_eq!(config(&h)?.treasury, old);
    // A new proposal gets a new full time lock.
    assert!(h
        .send(&[propose_treasury_change_ix(admin.pubkey(), new.pubkey())], &[&admin])
        .is_ok());
    let pending = config(&h)?.pending_treasury.ok_or("no change")?;
    assert_eq!(pending.executable_at, h.now() + CAP_RAISE_DELAY_SECS);
    h.check_invariants()
}

#[test]
fn not_without_a_pending_change() -> TestResult {
    let (mut h, admin, _, _) = with_fees()?;
    for ix in [
        execute_treasury_change_ix(admin.pubkey()),
        cancel_treasury_change_ix(admin.pubkey()),
    ] {
        let outcome = h.send(&[ix], &[&admin]);
        assert_eq!(custom_error(&outcome), Some(code(FlickballError::NoPendingChange)));
    }
    h.check_invariants()
}

#[test]
fn only_the_admin() -> TestResult {
    let (mut h, admin, alice, new) = with_fees()?;
    let server = settle_authority();
    for signer in [&alice, &server, &new] {
        let outcome = h.send(
            &[propose_treasury_change_ix(signer.pubkey(), signer.pubkey())],
            &[signer],
        );
        assert_eq!(custom_error(&outcome), Some(code(FlickballError::Unauthorized)));
    }
    assert!(h
        .send(&[propose_treasury_change_ix(admin.pubkey(), new.pubkey())], &[&admin])
        .is_ok());
    h.advance(CAP_RAISE_DELAY_SECS);
    for signer in [&alice, &server, &new] {
        for ix in [
            execute_treasury_change_ix(signer.pubkey()),
            cancel_treasury_change_ix(signer.pubkey()),
        ] {
            let outcome = h.send(&[ix], &[signer]);
            assert_eq!(custom_error(&outcome), Some(code(FlickballError::Unauthorized)));
        }
    }
    assert!(config(&h)?.pending_treasury.is_some());
    h.check_invariants()
}

#[test]
fn works_while_paused() -> TestResult {
    let (mut h, admin, _, new) = with_fees()?;
    h.edit::<Config>(&config_pda(), |c| c.paused = true)?;
    assert!(h
        .send(&[propose_treasury_change_ix(admin.pubkey(), new.pubkey())], &[&admin])
        .is_ok());
    h.advance(CAP_RAISE_DELAY_SECS);
    assert!(h.send(&[execute_treasury_change_ix(admin.pubkey())], &[&admin]).is_ok());
    assert_eq!(config(&h)?.treasury, new.pubkey());
    h.check_invariants()
}
