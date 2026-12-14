//! Story 3.11, `collect_fees` (spec §5.15): the admin moves collected fees
//! from the fee vault to the treasury in Config. Only the admin; only to
//! the treasury; never more than collected, and the vault keeps its rent;
//! no locker or match is touched; works while paused. Invariants after
//! every step.

use flickball::error::FlickballError;
use flickball::events::FeesCollected;
use flickball::state::{sizes, Config, FeeVault, Locker};
use flickball_tests::{
    code, collect_fees_ix, config_pda, custom_error, deposit_ix, events, fee_vault_pda, locker_pda, match_pda,
    match_terms, Harness, SOL,
};
use solana_keypair::Keypair;
use solana_signer::Signer;

type TestResult = Result<(), String>;

const FEE: u64 = 5_000;

/// A settled 0.1 SOL match (0.02 SOL of fees in the vault), the admin, and
/// the players.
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
    Ok((h, admin, alice, bob))
}

fn vault(h: &Harness) -> Result<FeeVault, String> {
    h.read(&fee_vault_pda())
}

#[test]
fn the_admin_sends_fees_to_the_treasury() -> TestResult {
    let (mut h, admin, alice, bob) = with_fees()?;
    let treasury = h.treasury()?;
    assert_eq!(vault(&h)?.accrued, SOL / 50);
    let before = (
        h.svm.get_balance(&treasury).unwrap_or(0),
        h.svm.get_balance(&fee_vault_pda()).unwrap_or(0),
        h.svm.get_balance(&admin.pubkey()).unwrap_or(0),
    );
    let lockers = |h: &Harness| -> Result<(u64, u64), String> {
        Ok((
            h.read::<Locker>(&locker_pda(&alice.pubkey()))?.balance,
            h.read::<Locker>(&locker_pda(&bob.pubkey()))?.balance,
        ))
    };
    let locker_balances = lockers(&h)?;
    let total = h.read::<Config>(&config_pda())?.total_user_funds;

    let outcome = h.send(&[collect_fees_ix(admin.pubkey(), treasury, SOL / 100)], &[&admin]);
    let meta = outcome.as_ref().map_err(|e| format!("{e:?}"))?;
    println!("collect_fees compute units: {}", meta.compute_units_consumed);

    assert_eq!(h.svm.get_balance(&treasury), Some(before.0 + SOL / 100));
    assert_eq!(h.svm.get_balance(&fee_vault_pda()), Some(before.1 - SOL / 100));
    assert_eq!(h.svm.get_balance(&admin.pubkey()), Some(before.2 - FEE));
    let v = vault(&h)?;
    assert_eq!((v.accrued, v.total_collected), (SOL / 100, SOL / 100));
    // Player money is not touched.
    assert_eq!(lockers(&h)?, locker_balances);
    assert_eq!(h.read::<Config>(&config_pda())?.total_user_funds, total);
    let emitted = events::<FeesCollected>(&outcome);
    assert_eq!(
        emitted.iter().map(|e| (e.amount, e.treasury)).collect::<Vec<_>>(),
        vec![(SOL / 100, treasury)]
    );
    h.check_invariants()
}

#[test]
fn everything_collected_leaves_the_rent() -> TestResult {
    let (mut h, admin, _, _) = with_fees()?;
    let treasury = h.treasury()?;
    assert!(h
        .send(&[collect_fees_ix(admin.pubkey(), treasury, SOL / 50)], &[&admin])
        .is_ok());
    assert_eq!(vault(&h)?.accrued, 0);
    assert_eq!(h.svm.get_balance(&fee_vault_pda()), Some(h.rent(sizes::FEE_VAULT)));
    // Not one lamport more.
    let outcome = h.send(&[collect_fees_ix(admin.pubkey(), treasury, 1)], &[&admin]);
    assert_eq!(custom_error(&outcome), Some(code(FlickballError::InsufficientFees)));
    h.check_invariants()
}

#[test]
fn never_more_than_was_collected() -> TestResult {
    let (mut h, admin, _, _) = with_fees()?;
    let treasury = h.treasury()?;
    // SOL sent to the vault directly is not a fee and cannot be collected.
    h.svm.airdrop(&fee_vault_pda(), SOL).map_err(|e| format!("{e:?}"))?;
    for amount in [SOL / 50 + 1, SOL, u64::MAX] {
        let outcome = h.send(&[collect_fees_ix(admin.pubkey(), treasury, amount)], &[&admin]);
        assert_eq!(custom_error(&outcome), Some(code(FlickballError::InsufficientFees)));
    }
    let outcome = h.send(&[collect_fees_ix(admin.pubkey(), treasury, 0)], &[&admin]);
    assert_eq!(custom_error(&outcome), Some(code(FlickballError::ZeroAmount)));
    assert_eq!(vault(&h)?.accrued, SOL / 50);
    h.check_invariants()
}

#[test]
fn only_the_admin() -> TestResult {
    let (mut h, _, alice, _) = with_fees()?;
    let treasury = h.treasury()?;
    let stranger = h.wallet(SOL)?;
    for signer in [&stranger, &alice] {
        let outcome = h.send(&[collect_fees_ix(signer.pubkey(), treasury, SOL / 100)], &[signer]);
        assert_eq!(custom_error(&outcome), Some(code(FlickballError::Unauthorized)));
    }
    // The treasury itself cannot pull fees either.
    let mut ix = collect_fees_ix(treasury, treasury, SOL / 100);
    if let Some(meta) = ix.accounts.get_mut(1) {
        meta.is_signer = false;
    }
    assert!(h.send(&[ix], &[&stranger]).is_err());
    assert_eq!(vault(&h)?.accrued, SOL / 50);
    h.check_invariants()
}

#[test]
fn only_to_the_treasury() -> TestResult {
    let (mut h, admin, alice, _) = with_fees()?;
    let elsewhere = h.wallet(SOL)?;
    for target in [
        elsewhere.pubkey(),
        admin.pubkey(),
        locker_pda(&alice.pubkey()),
        match_pda(1),
    ] {
        let outcome = h.send(&[collect_fees_ix(admin.pubkey(), target, SOL / 100)], &[&admin]);
        assert_eq!(custom_error(&outcome), Some(code(FlickballError::Unauthorized)));
    }
    assert_eq!(vault(&h)?.accrued, SOL / 50);
    h.check_invariants()
}

#[test]
fn only_the_fee_vault_is_debited() -> TestResult {
    let (mut h, admin, alice, _) = with_fees()?;
    let treasury = h.treasury()?;
    // A locker (or any other account) in the vault's place is refused.
    let mut ix = collect_fees_ix(admin.pubkey(), treasury, SOL / 100);
    if let Some(meta) = ix.accounts.get_mut(2) {
        meta.pubkey = locker_pda(&alice.pubkey());
    }
    assert!(h.send(&[ix], &[&admin]).is_err());
    let mut ix = collect_fees_ix(admin.pubkey(), treasury, SOL / 100);
    if let Some(meta) = ix.accounts.get_mut(2) {
        meta.pubkey = config_pda();
    }
    assert!(h.send(&[ix], &[&admin]).is_err());
    assert_eq!(
        h.read::<Locker>(&locker_pda(&alice.pubkey()))?.balance,
        SOL + SOL / 10 - SOL / 50
    );
    h.check_invariants()
}

#[test]
fn works_while_paused_and_in_parts() -> TestResult {
    let (mut h, admin, _, _) = with_fees()?;
    let treasury = h.treasury()?;
    h.edit::<Config>(&config_pda(), |c| c.paused = true)?;
    let before = h.svm.get_balance(&treasury).unwrap_or(0);
    for _ in 0..4 {
        assert!(h
            .send(&[collect_fees_ix(admin.pubkey(), treasury, SOL / 200)], &[&admin])
            .is_ok());
        h.advance(1);
    }
    assert_eq!(h.svm.get_balance(&treasury), Some(before + SOL / 50));
    let v = vault(&h)?;
    assert_eq!((v.accrued, v.total_collected), (0, SOL / 50));
    h.check_invariants()
}

#[test]
fn never_into_a_program_account() -> TestResult {
    // Security review L-1: a treasury set by mistake to a program account
    // (here Alice's locker) is refused, so the fees stay in the vault.
    let (mut h, admin, alice, _) = with_fees()?;
    let locker = locker_pda(&alice.pubkey());
    h.edit::<Config>(&config_pda(), |c| c.treasury = locker)?;
    let before = h.svm.get_balance(&locker).unwrap_or(0);
    let outcome = h.send(&[collect_fees_ix(admin.pubkey(), locker, 1)], &[&admin]);
    assert_eq!(custom_error(&outcome), Some(code(FlickballError::Unauthorized)));
    assert_eq!(h.svm.get_balance(&locker), Some(before));
    assert_eq!(vault(&h)?.accrued, SOL / 50);
    h.check_invariants()
}
