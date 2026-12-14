//! Story 3.3, `initialize` (spec §5.17): happy path, every error, attacks
//! (wrong signer, forged accounts, an immutable program, replay) and limits,
//! with the spec's invariants checked after every step.

use anchor_lang::{prelude::Pubkey, AccountDeserialize, InstructionData, ToAccountMetas};
use flickball::constants::{MAX_FEE_BPS, MAX_MATCH_EXPIRY_SECS, MIN_MATCH_EXPIRY_SECS};
use flickball::error::FlickballError;
use flickball::events::Initialized;
use flickball::instructions::InitializeArgs;
use flickball::state::{sizes, Config, FeeVault};
use flickball_tests::{
    code, config_pda, custom_error, events, fee_vault_pda, program_data_address, program_id, Harness, Outcome,
};
use solana_keypair::Keypair;
use solana_signer::Signer;

type TestResult = Result<(), String>;

const SOL: u64 = 1_000_000_000;

/// A harness whose upgrade authority is a funded `deployer`.
fn setup() -> Result<(Harness, Keypair), String> {
    let mut h = Harness::new()?;
    let deployer = Keypair::new();
    h.svm
        .airdrop(&deployer.pubkey(), 10 * SOL)
        .map_err(|e| format!("{e:?}"))?;
    h.set_upgrade_authority(Some(&deployer.pubkey()))?;
    h.track(config_pda());
    h.track(fee_vault_pda());
    Ok((h, deployer))
}

fn args() -> InitializeArgs {
    InitializeArgs {
        admin: Pubkey::new_unique(),
        settle_authority: Pubkey::new_unique(),
        treasury: Pubkey::new_unique(),
        fee_bps: 1_000,
        locker_cap: 1_765_000_000,
        contract_cap: 176_500_000_000,
        match_expiry_secs: 1_200,
        cluster: 2,
    }
}

/// The instruction, with overridable accounts for the attack tests.
fn instruction(
    authority: Pubkey,
    config: Pubkey,
    program_data: Pubkey,
    args: InitializeArgs,
) -> anchor_lang::solana_program::instruction::Instruction {
    anchor_lang::solana_program::instruction::Instruction {
        program_id: program_id(),
        accounts: flickball::accounts::Initialize {
            authority,
            config,
            fee_vault: fee_vault_pda(),
            program: program_id(),
            program_data,
            system_program: anchor_lang::system_program::ID,
        }
        .to_account_metas(None),
        data: flickball::instruction::Initialize { args }.data(),
    }
}

fn initialize(h: &mut Harness, signer: &Keypair, args: InitializeArgs) -> Outcome {
    let ix = instruction(signer.pubkey(), config_pda(), program_data_address(), args);
    h.send(&[ix], &[signer])
}

fn read<T: AccountDeserialize>(h: &Harness, address: &Pubkey) -> Result<T, String> {
    let account = h.svm.get_account(address).ok_or(format!("{address} missing"))?;
    T::try_deserialize(&mut account.data.as_slice()).map_err(|e| e.to_string())
}

#[test]
fn the_upgrade_authority_creates_config_and_the_fee_vault() -> TestResult {
    let (mut h, deployer) = setup()?;
    let before = h.svm.get_balance(&deployer.pubkey()).unwrap_or(0);
    let a = args();
    let outcome = initialize(&mut h, &deployer, a);
    assert!(outcome.is_ok(), "{outcome:?}");

    let config: Config = read(&h, &config_pda())?;
    assert_eq!(
        (config.admin, config.settle_authority, config.treasury),
        (a.admin, a.settle_authority, a.treasury)
    );
    assert_eq!(
        (config.fee_bps, config.locker_cap, config.contract_cap),
        (1_000, a.locker_cap, a.contract_cap)
    );
    assert_eq!((config.match_expiry_secs, config.cluster), (1_200, 2));
    assert_eq!((config.total_user_funds, config.paused, config.version), (0, false, 1));
    assert!(config.pending_raise.is_none() && config.pending_treasury.is_none());
    assert_eq!(config.bump, Pubkey::find_program_address(&[b"config"], &program_id()).1);

    let vault: FeeVault = read(&h, &fee_vault_pda())?;
    assert_eq!((vault.accrued, vault.total_collected, vault.version), (0, 0, 1));
    assert_eq!(
        vault.bump,
        Pubkey::find_program_address(&[b"fee_vault"], &program_id()).1
    );

    // The deployer paid exactly both accounts' rent plus the transaction fee.
    let rent = h.rent(sizes::CONFIG) + h.rent(sizes::FEE_VAULT);
    let after = h.svm.get_balance(&deployer.pubkey()).unwrap_or(0);
    assert_eq!(before - after - rent, 5_000);
    assert_eq!(h.svm.get_balance(&config_pda()), Some(h.rent(sizes::CONFIG)));

    let emitted = events::<Initialized>(&outcome);
    assert_eq!(emitted.len(), 1);
    assert_eq!(
        emitted.first().map(|e| (e.admin, e.fee_bps, e.cluster)),
        Some((a.admin, 1_000, 2))
    );
    h.check_invariants()
}

#[test]
fn it_can_only_run_once() -> TestResult {
    let (mut h, deployer) = setup()?;
    assert!(initialize(&mut h, &deployer, args()).is_ok());
    let first: Config = read(&h, &config_pda())?;
    // A second call, even with other settings, fails and changes nothing.
    let again = initialize(&mut h, &deployer, InitializeArgs { fee_bps: 0, ..args() });
    assert!(again.is_err());
    assert_eq!(read::<Config>(&h, &config_pda())?, first);
    h.check_invariants()
}

#[test]
fn it_rejects_settings_outside_the_bounds() -> TestResult {
    for (bad, error) in [
        (
            InitializeArgs {
                fee_bps: MAX_FEE_BPS + 1,
                ..args()
            },
            FlickballError::FeeTooHigh,
        ),
        (
            InitializeArgs {
                fee_bps: u16::MAX,
                ..args()
            },
            FlickballError::FeeTooHigh,
        ),
        (
            InitializeArgs {
                match_expiry_secs: MIN_MATCH_EXPIRY_SECS - 1,
                ..args()
            },
            FlickballError::BadExpiry,
        ),
        (
            InitializeArgs {
                match_expiry_secs: MAX_MATCH_EXPIRY_SECS + 1,
                ..args()
            },
            FlickballError::BadExpiry,
        ),
        (
            InitializeArgs {
                match_expiry_secs: i64::MIN,
                ..args()
            },
            FlickballError::BadExpiry,
        ),
        (InitializeArgs { cluster: 3, ..args() }, FlickballError::BadCluster),
        (
            InitializeArgs {
                cluster: u8::MAX,
                ..args()
            },
            FlickballError::BadCluster,
        ),
    ] {
        let (mut h, deployer) = setup()?;
        let outcome = initialize(&mut h, &deployer, bad);
        assert_eq!(custom_error(&outcome), Some(code(error)), "{bad:?}");
        assert!(h.svm.get_account(&config_pda()).is_none());
        h.check_invariants()?;
    }
    Ok(())
}

#[test]
fn it_accepts_every_boundary_value() -> TestResult {
    for good in [
        InitializeArgs { fee_bps: 0, ..args() },
        InitializeArgs {
            fee_bps: MAX_FEE_BPS,
            ..args()
        },
        InitializeArgs {
            match_expiry_secs: MIN_MATCH_EXPIRY_SECS,
            ..args()
        },
        InitializeArgs {
            match_expiry_secs: MAX_MATCH_EXPIRY_SECS,
            ..args()
        },
        InitializeArgs {
            locker_cap: 0,
            contract_cap: 0,
            ..args()
        },
        InitializeArgs {
            locker_cap: u64::MAX,
            contract_cap: u64::MAX,
            ..args()
        },
        InitializeArgs { cluster: 0, ..args() },
        InitializeArgs { cluster: 1, ..args() },
    ] {
        let (mut h, deployer) = setup()?;
        let outcome = initialize(&mut h, &deployer, good);
        assert!(outcome.is_ok(), "{good:?}: {outcome:?}");
        h.check_invariants()?;
    }
    Ok(())
}

#[test]
fn nobody_but_the_upgrade_authority_can_initialize() -> TestResult {
    let (mut h, _deployer) = setup()?;
    let stranger = Keypair::new();
    h.svm
        .airdrop(&stranger.pubkey(), 10 * SOL)
        .map_err(|e| format!("{e:?}"))?;
    let outcome = initialize(&mut h, &stranger, args());
    assert_eq!(custom_error(&outcome), Some(code(FlickballError::Unauthorized)));
    assert!(h.svm.get_account(&config_pda()).is_none());
    h.check_invariants()
}

#[test]
fn an_immutable_program_cannot_be_initialized_by_anyone() -> TestResult {
    let (mut h, deployer) = setup()?;
    h.set_upgrade_authority(None)?;
    let outcome = initialize(&mut h, &deployer, args());
    assert_eq!(custom_error(&outcome), Some(code(FlickballError::Unauthorized)));
    h.check_invariants()
}

#[test]
fn forged_accounts_are_rejected() -> TestResult {
    let (mut h, deployer) = setup()?;

    // A program-data account that is not this program's (an attacker's own
    // program, upgradeable by them) is refused.
    let fake_program_data = Pubkey::new_unique();
    let real = h.svm.get_account(&program_data_address()).ok_or("no program data")?;
    h.svm
        .set_account(fake_program_data, real)
        .map_err(|e| format!("{e:?}"))?;
    let outcome = h.send(
        &[instruction(deployer.pubkey(), config_pda(), fake_program_data, args())],
        &[&deployer],
    );
    assert_eq!(custom_error(&outcome), Some(code(FlickballError::Unauthorized)));

    // A Config at an address that is not the PDA is refused (seeds check).
    let outcome = h.send(
        &[instruction(
            deployer.pubkey(),
            Pubkey::new_unique(),
            program_data_address(),
            args(),
        )],
        &[&deployer],
    );
    assert!(outcome.is_err());
    assert!(h.svm.get_account(&config_pda()).is_none());
    h.check_invariants()
}

#[test]
fn a_replayed_transaction_does_nothing() -> TestResult {
    let (mut h, deployer) = setup()?;
    let ix = instruction(deployer.pubkey(), config_pda(), program_data_address(), args());
    let message = solana_message::Message::new_with_blockhash(
        std::slice::from_ref(&ix),
        Some(&deployer.pubkey()),
        &h.svm.latest_blockhash(),
    );
    let transaction = solana_transaction::Transaction::new(&[&deployer], message, h.svm.latest_blockhash());
    assert!(h.svm.send_transaction(transaction.clone()).is_ok());
    let first: Config = read(&h, &config_pda())?;
    assert!(h.svm.send_transaction(transaction).is_err());
    assert_eq!(read::<Config>(&h, &config_pda())?, first);
    h.check_invariants()
}
