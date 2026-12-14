//! Deployment helper for the FlickBall program (story 3.20).
//!
//! `deploy.sh` does the network work (build, upload, RPC calls) with the
//! Solana CLI and `curl`; this tool only does what needs the program's own
//! types, offline:
//!
//! - `addresses`: prints the program, Config, fee vault and program-data
//!   addresses.
//! - `initialize-tx`: builds and signs the `initialize` transaction from a
//!   settings file and prints it in base64, ready for `sendTransaction`.
//! - `check-config`: decodes the Config account (base64, as `getAccountInfo`
//!   returns it) and fails unless every setting matches what was asked.
//! - `set-settle-authority-tx`: builds and signs the admin's
//!   `set_settle_authority` transaction (story 3.22: moving the game server's
//!   key into AWS KMS) and prints it in base64.
//!
//! Keeping the transaction building here, in Rust, means it uses exactly the
//! instruction layout the program and its tests use.

use std::collections::HashMap;
use std::process::ExitCode;
use std::str::FromStr;

use anchor_lang::prelude::Pubkey;
use anchor_lang::{AccountDeserialize, InstructionData, ToAccountMetas};
use base64::Engine;
use flickball::constants::{CONFIG_SEED, FEE_VAULT_SEED};
use flickball::instructions::InitializeArgs;
use flickball::state::Config;
use serde::Deserialize;
use solana_signer::Signer;

/// The settings of one deployment, as kept in `deployments/<cluster>.settings.json`.
/// The three role addresses are not in the file: they come from key files on
/// the deploying machine and are passed on the command line.
#[derive(Debug, Deserialize)]
#[serde(deny_unknown_fields)]
struct Settings {
    /// Which cluster the settings are for: "devnet", "mainnet" or "localnet".
    cluster: String,
    /// Match fee in basis points (1000 = 10 %).
    fee_bps: u16,
    /// Deposit cap per locker, in lamports.
    locker_cap: u64,
    /// Deposit cap for the whole contract, in lamports.
    contract_cap: u64,
    /// Seconds from a match's start until it can only be refunded.
    match_expiry_secs: i64,
    /// What the caps were worked out from; for people only.
    #[allow(dead_code)]
    note: String,
}

impl Settings {
    /// The cluster number stored in Config (constants `CLUSTER_*`).
    fn cluster_id(&self) -> Result<u8, String> {
        match self.cluster.as_str() {
            "devnet" => Ok(flickball::constants::CLUSTER_DEVNET),
            "mainnet" => Ok(flickball::constants::CLUSTER_MAINNET),
            "localnet" => Ok(flickball::constants::CLUSTER_LOCALNET),
            other => Err(format!("unknown cluster {other:?}")),
        }
    }
}

/// The program's address-derived accounts.
fn addresses() -> (Pubkey, Pubkey, Pubkey) {
    let config = Pubkey::find_program_address(&[CONFIG_SEED], &flickball::ID).0;
    let fee_vault = Pubkey::find_program_address(&[FEE_VAULT_SEED], &flickball::ID).0;
    let program_data = Pubkey::find_program_address(
        &[flickball::ID.as_ref()],
        &anchor_lang::solana_program::bpf_loader_upgradeable::ID,
    )
    .0;
    (config, fee_vault, program_data)
}

/// Reads `--name value` pairs; every flag needs a value.
fn flags(args: &[String]) -> Result<HashMap<String, String>, String> {
    let mut out = HashMap::new();
    let mut rest = args.iter();
    while let Some(flag) = rest.next() {
        let name = flag
            .strip_prefix("--")
            .ok_or_else(|| format!("expected a --flag, got {flag:?}"))?;
        let value = rest.next().ok_or_else(|| format!("--{name} needs a value"))?;
        out.insert(name.to_owned(), value.clone());
    }
    Ok(out)
}

/// The value of a required flag.
fn flag<'a>(flags: &'a HashMap<String, String>, name: &str) -> Result<&'a str, String> {
    flags
        .get(name)
        .map(String::as_str)
        .ok_or_else(|| format!("missing --{name}"))
}

/// A required flag holding an address.
fn pubkey_flag(flags: &HashMap<String, String>, name: &str) -> Result<Pubkey, String> {
    Pubkey::from_str(flag(flags, name)?).map_err(|e| format!("--{name}: {e}"))
}

/// Loads and checks a settings file.
fn read_settings(path: &str) -> Result<Settings, String> {
    let text = std::fs::read_to_string(path).map_err(|e| format!("{path}: {e}"))?;
    serde_json::from_str(&text).map_err(|e| format!("{path}: {e}"))
}

/// The `initialize` arguments for these settings and role addresses, checked
/// with the program's own validation so a bad file fails before any upload.
fn initialize_args(settings: &Settings, flags: &HashMap<String, String>) -> Result<InitializeArgs, String> {
    let args = InitializeArgs {
        admin: pubkey_flag(flags, "admin")?,
        settle_authority: pubkey_flag(flags, "settle-authority")?,
        treasury: pubkey_flag(flags, "treasury")?,
        fee_bps: settings.fee_bps,
        locker_cap: settings.locker_cap,
        contract_cap: settings.contract_cap,
        match_expiry_secs: settings.match_expiry_secs,
        cluster: settings.cluster_id()?,
    };
    flickball::instructions::initialize::validate(&args)
        .map_err(|e| format!("settings refused by the program: {e}"))?;
    if args.locker_cap > args.contract_cap {
        return Err("locker_cap is above contract_cap".into());
    }
    Ok(args)
}

/// `initialize-tx`: prints the signed transaction in base64.
fn initialize_tx(flags: &HashMap<String, String>) -> Result<(), String> {
    let settings = read_settings(flag(flags, "settings")?)?;
    let args = initialize_args(&settings, flags)?;
    let deployer =
        solana_keypair::read_keypair_file(flag(flags, "deployer")?).map_err(|e| format!("--deployer: {e}"))?;
    let blockhash = solana_hash::Hash::from_str(flag(flags, "blockhash")?).map_err(|e| format!("--blockhash: {e}"))?;
    let (config, fee_vault, program_data) = addresses();
    let instruction = anchor_lang::solana_program::instruction::Instruction {
        program_id: flickball::ID,
        accounts: flickball::accounts::Initialize {
            authority: deployer.pubkey(),
            config,
            fee_vault,
            program: flickball::ID,
            program_data,
            system_program: anchor_lang::system_program::ID,
        }
        .to_account_metas(None),
        data: flickball::instruction::Initialize { args }.data(),
    };
    print_signed(instruction, &deployer, blockhash)
}

/// Signs a one-instruction transaction paid by `signer` and prints it in base64.
fn print_signed(
    instruction: anchor_lang::solana_program::instruction::Instruction,
    signer: &solana_keypair::Keypair,
    blockhash: solana_hash::Hash,
) -> Result<(), String> {
    let message = solana_message::Message::new_with_blockhash(&[instruction], Some(&signer.pubkey()), &blockhash);
    let transaction = solana_transaction::Transaction::new(&[signer], message, blockhash);
    let bytes = bincode_transaction(&transaction)?;
    println!("{}", base64::engine::general_purpose::STANDARD.encode(bytes));
    Ok(())
}

/// `set-settle-authority-tx`: the admin replaces the settle authority with
/// `--new`; prints the signed transaction in base64.
fn set_settle_authority_tx(flags: &HashMap<String, String>) -> Result<(), String> {
    let admin =
        solana_keypair::read_keypair_file(flag(flags, "admin-key")?).map_err(|e| format!("--admin-key: {e}"))?;
    let new = pubkey_flag(flags, "new")?;
    let blockhash = solana_hash::Hash::from_str(flag(flags, "blockhash")?).map_err(|e| format!("--blockhash: {e}"))?;
    let (config, _, _) = addresses();
    let instruction = anchor_lang::solana_program::instruction::Instruction {
        program_id: flickball::ID,
        accounts: flickball::accounts::SetSettleAuthority {
            config,
            admin: admin.pubkey(),
        }
        .to_account_metas(None),
        data: flickball::instruction::SetSettleAuthority { new }.data(),
    };
    print_signed(instruction, &admin, blockhash)
}

/// The wire form of a legacy transaction, as `sendTransaction` expects it:
/// the signature count (compact-u16; one byte below 128), the signatures,
/// then the serialised message.
fn bincode_transaction(transaction: &solana_transaction::Transaction) -> Result<Vec<u8>, String> {
    let count = u8::try_from(transaction.signatures.len())
        .ok()
        .filter(|n| *n < 0x80)
        .ok_or("too many signatures")?;
    let mut bytes = vec![count];
    for signature in &transaction.signatures {
        bytes.extend_from_slice(signature.as_ref());
    }
    bytes.extend_from_slice(&transaction.message.serialize());
    Ok(bytes)
}

/// `check-config`: compares the live Config with the settings.
fn check_config(flags: &HashMap<String, String>) -> Result<(), String> {
    let settings = read_settings(flag(flags, "settings")?)?;
    let wanted = initialize_args(&settings, flags)?;
    let data = base64::engine::general_purpose::STANDARD
        .decode(flag(flags, "config-base64")?)
        .map_err(|e| format!("--config-base64: {e}"))?;
    let config = Config::try_deserialize(&mut data.as_slice()).map_err(|e| format!("not a Config account: {e}"))?;
    let checks = [
        ("admin", config.admin == wanted.admin),
        ("settle_authority", config.settle_authority == wanted.settle_authority),
        ("treasury", config.treasury == wanted.treasury),
        ("fee_bps", config.fee_bps == wanted.fee_bps),
        ("locker_cap", config.locker_cap == wanted.locker_cap),
        ("contract_cap", config.contract_cap == wanted.contract_cap),
        (
            "match_expiry_secs",
            config.match_expiry_secs == wanted.match_expiry_secs,
        ),
        ("cluster", config.cluster == wanted.cluster),
        ("not paused", !config.paused),
    ];
    let wrong: Vec<&str> = checks.iter().filter(|(_, ok)| !ok).map(|(name, _)| *name).collect();
    if !wrong.is_empty() {
        return Err(format!("Config differs from the settings in: {}", wrong.join(", ")));
    }
    println!("Config matches the settings ({} checks).", checks.len());
    Ok(())
}

/// Runs one subcommand.
fn run(args: &[String]) -> Result<(), String> {
    let (command, rest) = args.split_first().ok_or(
        "usage: flickball-deploy <addresses|initialize-tx|check-config|set-settle-authority-tx> [--flag value]...",
    )?;
    let flags = flags(rest)?;
    match command.as_str() {
        "addresses" => {
            let (config, fee_vault, program_data) = addresses();
            println!(
                "program={}\nconfig={config}\nfee_vault={fee_vault}\nprogram_data={program_data}",
                flickball::ID
            );
            Ok(())
        }
        "initialize-tx" => initialize_tx(&flags),
        "check-config" => check_config(&flags),
        "set-settle-authority-tx" => set_settle_authority_tx(&flags),
        other => Err(format!("unknown command {other:?}")),
    }
}

fn main() -> ExitCode {
    let args: Vec<String> = std::env::args().skip(1).collect();
    match run(&args) {
        Ok(()) => ExitCode::SUCCESS,
        Err(message) => {
            eprintln!("flickball-deploy: {message}");
            ExitCode::FAILURE
        }
    }
}
