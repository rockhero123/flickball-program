//! Story 3.2: the program loads, its accounts have the sizes the spec
//! documents, and the invariant checker catches broken states.

use anchor_lang::{prelude::Pubkey, AccountSerialize};
use flickball::constants::ACCOUNT_VERSION;
use flickball::state::{sizes, Config, FeeVault, Locker, Match};
use flickball_tests::{config_pda, fee_vault_pda, locker_pda, match_pda, program_id, Harness};
use solana_account::Account;

type TestResult = Result<(), String>;

/// Writes a program account straight into the VM, as an instruction would,
/// holding its rent plus `extra` lamports (negative: below rent).
fn put<T: AccountSerialize>(h: &mut Harness, address: Pubkey, value: &T, size: usize, extra: i64) -> TestResult {
    let lamports = u64::try_from(i128::from(h.rent(size)) + i128::from(extra)).map_err(|e| e.to_string())?;
    let mut data = Vec::with_capacity(size);
    value.try_serialize(&mut data).map_err(|e| e.to_string())?;
    data.resize(size, 0);
    h.svm
        .set_account(
            address,
            Account {
                lamports,
                data,
                owner: program_id(),
                executable: false,
                rent_epoch: 0,
            },
        )
        .map_err(|e| format!("{e:?}"))?;
    h.track(address);
    Ok(())
}

fn config(total_user_funds: u64) -> Config {
    Config {
        version: ACCOUNT_VERSION,
        bump: 255,
        admin: Pubkey::new_unique(),
        settle_authority: Pubkey::new_unique(),
        treasury: Pubkey::new_unique(),
        fee_bps: 1_000,
        locker_cap: 1_765_000_000,
        contract_cap: 176_500_000_000,
        total_user_funds,
        match_expiry_secs: 1_200,
        cluster: 2,
        paused: false,
        pending_raise: None,
        pending_treasury: None,
        reserved: [0; 32],
    }
}

fn locker(owner: Pubkey, balance: u64) -> Locker {
    Locker {
        version: ACCOUNT_VERSION,
        bump: 255,
        owner,
        balance,
        active_match: 0,
        last_match_id: 0,
        last_opened_at: 0,
        reserved: [0; 32],
    }
}

#[test]
fn the_program_loads_and_is_executable() -> TestResult {
    let h = Harness::new()?;
    let account = h.svm.get_account(&program_id()).ok_or("program missing")?;
    assert!(account.executable);
    Ok(())
}

#[test]
fn accounts_have_the_sizes_and_rent_the_spec_documents() -> TestResult {
    let h = Harness::new()?;
    // Spec §4: size in bytes (with the 8-byte discriminator) and rent in lamports.
    for (name, size, expected_size, expected_rent) in [
        ("Config", sizes::CONFIG, 240, 2_561_280),
        ("FeeVault", sizes::FEE_VAULT, 58, 1_294_560),
        ("Locker", sizes::LOCKER, 106, 1_628_640),
        ("Match", sizes::MATCH, 172, 2_088_000),
    ] {
        assert_eq!(size, expected_size, "{name} size");
        assert_eq!(h.rent(size), expected_rent, "{name} rent");
    }
    Ok(())
}

#[test]
fn addresses_are_derived_from_the_documented_seeds() {
    let owner = Pubkey::new_unique();
    assert_ne!(locker_pda(&owner), locker_pda(&Pubkey::new_unique()));
    assert_ne!(match_pda(1), match_pda(2));
    assert_ne!(config_pda(), fee_vault_pda());
}

#[test]
fn a_consistent_state_passes_the_invariants() -> TestResult {
    let mut h = Harness::new()?;
    h.check_invariants()?;
    let (alice, bob) = (Pubkey::new_unique(), Pubkey::new_unique());
    let stake: u64 = 17_650_000;
    put(&mut h, config_pda(), &config(500_000_000 + 2 * stake), sizes::CONFIG, 0)?;
    put(
        &mut h,
        locker_pda(&alice),
        &locker(alice, 500_000_000),
        sizes::LOCKER,
        500_000_000,
    )?;
    // A few lamports sent straight to a locker are allowed (they go back on close).
    put(&mut h, locker_pda(&bob), &locker(bob, 0), sizes::LOCKER, 7)?;
    let game = Match {
        version: ACCOUNT_VERSION,
        bump: 255,
        match_id: 1,
        player_a: alice,
        player_b: bob,
        stake,
        fee_bps: 1_000,
        opened_at: 0,
        expires_at: 1_200,
        rent_payer: Pubkey::new_unique(),
        reserved: [0; 32],
    };
    put(
        &mut h,
        match_pda(1),
        &game,
        sizes::MATCH,
        i64::try_from(2 * stake).map_err(|e| e.to_string())?,
    )?;
    let vault = FeeVault {
        version: ACCOUNT_VERSION,
        bump: 255,
        accrued: 3_530_000,
        total_collected: 0,
        reserved: [0; 32],
    };
    put(&mut h, fee_vault_pda(), &vault, sizes::FEE_VAULT, 3_530_000)?;
    h.check_invariants()
}

#[test]
fn the_invariant_checker_catches_broken_states() -> TestResult {
    let alice = Pubkey::new_unique();

    // A locker holding less than its balance plus rent.
    let mut h = Harness::new()?;
    put(&mut h, config_pda(), &config(100), sizes::CONFIG, 0)?;
    put(&mut h, locker_pda(&alice), &locker(alice, 100), sizes::LOCKER, 99)?;
    assert!(h.check_invariants().is_err_and(|e| e.contains("balance")));

    // A Config total that does not match the lockers.
    let mut h = Harness::new()?;
    put(&mut h, config_pda(), &config(101), sizes::CONFIG, 0)?;
    put(&mut h, locker_pda(&alice), &locker(alice, 100), sizes::LOCKER, 100)?;
    assert!(h.check_invariants().is_err_and(|e| e.contains("Config total")));

    // An account below rent exemption.
    let mut h = Harness::new()?;
    put(&mut h, config_pda(), &config(0), sizes::CONFIG, -1)?;
    assert!(h.check_invariants().is_err());

    // Money in a locker with no Config.
    let mut h = Harness::new()?;
    put(&mut h, locker_pda(&alice), &locker(alice, 5), sizes::LOCKER, 5)?;
    assert!(h.check_invariants().is_err_and(|e| e.contains("without a Config")));
    Ok(())
}
