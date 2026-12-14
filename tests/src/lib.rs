//! Test harness for the locker program (story 3.2).
//!
//! Loads the compiled program (`target/deploy/flickball.so`, built by
//! `anchor build`) into LiteSVM, a fast in-process Solana VM, and checks the
//! spec's invariants (spec §8) after every test: lamports in each account
//! match what it records, every account stays rent-exempt, and the Config
//! running total equals the money in lockers and matches.

use anchor_lang::{prelude::Pubkey, AccountDeserialize, Discriminator};
use flickball::constants::{CONFIG_SEED, FEE_VAULT_SEED, LOCKER_SEED, MATCH_SEED};
use flickball::state::{Config, FeeVault, Locker, Match};
use litesvm::LiteSVM;

/// Where `anchor build` writes the program.
pub const PROGRAM_PATH: &str = concat!(env!("CARGO_MANIFEST_DIR"), "/../target/deploy/flickball.so");

/// The compiled program the tests load: `FLICKBALL_SO` when set (the
/// unoptimised coverage build), otherwise [`PROGRAM_PATH`].
pub fn program_path() -> String {
    std::env::var("FLICKBALL_SO").unwrap_or_else(|_| PROGRAM_PATH.to_string())
}

/// A LiteSVM with the program loaded, and the program accounts a test made.
pub struct Harness {
    /// The VM.
    pub svm: LiteSVM,
    /// Program accounts to check after each step.
    tracked: Vec<Pubkey>,
}

/// The program's id.
pub fn program_id() -> Pubkey {
    flickball::ID
}

/// The Config address.
pub fn config_pda() -> Pubkey {
    Pubkey::find_program_address(&[CONFIG_SEED], &program_id()).0
}

/// The fee vault address.
pub fn fee_vault_pda() -> Pubkey {
    Pubkey::find_program_address(&[FEE_VAULT_SEED], &program_id()).0
}

/// A wallet's locker address.
pub fn locker_pda(owner: &Pubkey) -> Pubkey {
    Pubkey::find_program_address(&[LOCKER_SEED, owner.as_ref()], &program_id()).0
}

/// A match's address.
pub fn match_pda(match_id: u64) -> Pubkey {
    Pubkey::find_program_address(&[MATCH_SEED, &match_id.to_le_bytes()], &program_id()).0
}

impl Harness {
    /// A VM with the program loaded.
    ///
    /// # Errors
    /// When the program has not been built (`anchor build`) or cannot load.
    pub fn new() -> Result<Self, String> {
        let mut svm = LiteSVM::new();
        // The coverage run loads the unoptimised debug build, which needs
        // several times the compute of the release program (open_match is
        // ~42k units in release, over the default 200k in debug).
        #[cfg(feature = "coverage")]
        {
            svm = svm.with_compute_budget(solana_compute_budget::compute_budget::ComputeBudget {
                compute_unit_limit: 1_400_000,
                ..solana_compute_budget::compute_budget::ComputeBudget::new_with_defaults(true)
            });
        }
        // LiteSVM's default rent is lower than the standard rate (6,960
        // lamports per byte of size + 128, two years) that the manifest's
        // cost estimates use; tests run at the standard rate. The real rate
        // is measured on devnet in story 3.27.
        svm.set_sysvar(&solana_rent::Rent::default());
        // A realistic date instead of LiteSVM's 0, so time checks behave as on a real network.
        let mut clock: anchor_lang::prelude::Clock = svm.get_sysvar();
        clock.unix_timestamp = START_TIME;
        svm.set_sysvar(&clock);
        let path = program_path();
        svm.add_program_from_file(program_id(), &path)
            .map_err(|e| format!("cannot load {path} (run `anchor build`): {e:?}"))?;
        Ok(Self {
            svm,
            tracked: Vec::new(),
        })
    }

    /// Minimum balance for an account of `size` bytes to be rent-exempt.
    pub fn rent(&self, size: usize) -> u64 {
        self.svm.minimum_balance_for_rent_exemption(size)
    }

    /// Adds an account to the ones checked by [`Harness::check_invariants`].
    pub fn track(&mut self, address: Pubkey) {
        if !self.tracked.contains(&address) {
            self.tracked.push(address);
        }
    }

    /// Checks the spec's invariants over every tracked account (spec §8: I2
    /// and I3; the others are checked by the instruction tests that move
    /// money).
    ///
    /// # Errors
    /// A description of the first invariant broken.
    pub fn check_invariants(&self) -> Result<(), String> {
        let mut in_lockers_and_matches: u128 = 0;
        let mut config: Option<Config> = None;
        for address in &self.tracked {
            let Some(account) = self.svm.get_account(address) else {
                continue; // closed accounts are fine
            };
            // Lamports sent to an address before its account is created leave
            // a plain, empty system account there: not the program's yet.
            if account.owner == anchor_lang::system_program::ID && account.data.is_empty() {
                continue;
            }
            if account.owner != program_id() {
                return Err(format!("{address} is not owned by the program"));
            }
            let rent = self.rent(account.data.len());
            let data = account.data.as_slice();
            let discriminator = data.get(..8).ok_or(format!("{address} has no discriminator"))?;
            let at_least = |held: u64, what: &str| -> Result<(), String> {
                let needed = u128::from(rent) + u128::from(held);
                if u128::from(account.lamports) < needed {
                    return Err(format!(
                        "{address}: {} lamports, needs rent {rent} + {what} {held}",
                        account.lamports
                    ));
                }
                Ok(())
            };
            if discriminator == Locker::DISCRIMINATOR {
                let locker = Locker::try_deserialize(&mut &data[..]).map_err(|e| format!("{address}: {e}"))?;
                at_least(locker.balance, "balance")?;
                in_lockers_and_matches += u128::from(locker.balance);
            } else if discriminator == Match::DISCRIMINATOR {
                let game = Match::try_deserialize(&mut &data[..]).map_err(|e| format!("{address}: {e}"))?;
                let pot = u128::from(game.stake) * 2;
                // At least rent + pot: anyone can send lamports to the account
                // (stray lamports, returned to the rent payer on close).
                if u128::from(account.lamports) < u128::from(rent) + pot {
                    return Err(format!(
                        "{address}: {} lamports, needs rent {rent} + pot {pot}",
                        account.lamports
                    ));
                }
                in_lockers_and_matches += pot;
            } else if discriminator == FeeVault::DISCRIMINATOR {
                let vault = FeeVault::try_deserialize(&mut &data[..]).map_err(|e| format!("{address}: {e}"))?;
                at_least(vault.accrued, "accrued fees")?;
            } else if discriminator == Config::DISCRIMINATOR {
                at_least(0, "nothing")?;
                config = Some(Config::try_deserialize(&mut &data[..]).map_err(|e| format!("{address}: {e}"))?);
            } else {
                return Err(format!("{address} is not a program account"));
            }
        }
        match config {
            Some(config) if u128::from(config.total_user_funds) != in_lockers_and_matches => Err(format!(
                "Config total {} differs from lockers + matches {in_lockers_and_matches}",
                config.total_user_funds
            )),
            None if in_lockers_and_matches != 0 => Err("money in lockers or matches without a Config".to_string()),
            _ => Ok(()),
        }
    }
}

/// What a failed transaction returned: the program's custom error code, if any.
pub type Outcome = Result<litesvm::types::TransactionMetadata, litesvm::types::FailedTransactionMetadata>;

impl Harness {
    /// Makes `authority` the program's upgrade authority (LiteSVM loads
    /// programs with none), as on a real deployment.
    ///
    /// # Errors
    /// When the program-data account is missing or malformed.
    pub fn set_upgrade_authority(&mut self, authority: Option<&Pubkey>) -> Result<(), String> {
        let address = program_data_address();
        let mut account = self.svm.get_account(&address).ok_or("no program-data account")?;
        // ProgramData layout (bincode): u32 tag 3, u64 slot, Option<Pubkey>.
        let metadata = account.data.get_mut(12..45).ok_or("program data too short")?;
        metadata.fill(0);
        if let Some(key) = authority {
            let (tag, rest) = metadata.split_first_mut().ok_or("empty")?;
            *tag = 1;
            rest.copy_from_slice(key.as_ref());
        }
        self.svm.set_account(address, account).map_err(|e| format!("{e:?}"))
    }

    /// Sends one transaction with these instructions, paid by the first signer.
    pub fn send(
        &mut self,
        instructions: &[anchor_lang::solana_program::instruction::Instruction],
        signers: &[&solana_keypair::Keypair],
    ) -> Outcome {
        use solana_signer::Signer;
        let payer = signers.first().map(|s| s.pubkey());
        let message =
            solana_message::Message::new_with_blockhash(instructions, payer.as_ref(), &self.svm.latest_blockhash());
        let transaction = solana_transaction::Transaction::new(signers, message, self.svm.latest_blockhash());
        let outcome = self.svm.send_transaction(transaction);
        self.svm.expire_blockhash();
        outcome
    }
}

/// The program-data account of the program (upgradeable loader).
pub fn program_data_address() -> Pubkey {
    Pubkey::find_program_address(
        &[program_id().as_ref()],
        &anchor_lang::solana_program::bpf_loader_upgradeable::ID,
    )
    .0
}

/// The program's custom error code in a failed transaction, if that is why it failed.
pub fn custom_error(outcome: &Outcome) -> Option<u32> {
    match outcome {
        Err(failed) => match &failed.err {
            solana_transaction_error::TransactionError::InstructionError(
                _,
                solana_instruction_error::InstructionError::Custom(code),
            ) => Some(*code),
            _ => None,
        },
        Ok(_) => None,
    }
}

/// The code a program error has on-chain.
pub fn code(error: flickball::error::FlickballError) -> u32 {
    anchor_lang::error::ERROR_CODE_OFFSET + error as u32
}

/// The events of type `E` a successful transaction emitted.
pub fn events<E: anchor_lang::Event + anchor_lang::AnchorDeserialize>(outcome: &Outcome) -> Vec<E> {
    use base64::Engine;
    let Ok(meta) = outcome else { return Vec::new() };
    meta.logs
        .iter()
        .filter_map(|line| line.strip_prefix("Program data: "))
        .filter_map(|data| base64::engine::general_purpose::STANDARD.decode(data).ok())
        .filter_map(|bytes| {
            let body = bytes.strip_prefix(E::DISCRIMINATOR)?;
            E::try_from_slice(body).ok()
        })
        .collect()
}

/// The tests' starting time (2026-12-01 00:00 UTC).
pub const START_TIME: i64 = 1_796_083_200;

/// One SOL in lamports.
pub const SOL: u64 = 1_000_000_000;

/// The launch settings of spec §11 (caps for SOL at about $57), with fresh keys.
pub fn launch_settings() -> flickball::instructions::InitializeArgs {
    use solana_signer::Signer;
    flickball::instructions::InitializeArgs {
        admin: Pubkey::new_unique(),
        settle_authority: settle_authority().pubkey(),
        treasury: Pubkey::new_unique(),
        fee_bps: 1_000,
        locker_cap: 1_765_000_000,
        contract_cap: 176_500_000_000,
        match_expiry_secs: 1_200,
        cluster: 2,
    }
}

/// The `initialize` instruction signed by `authority`.
pub fn initialize_ix(
    authority: Pubkey,
    args: flickball::instructions::InitializeArgs,
) -> anchor_lang::solana_program::instruction::Instruction {
    use anchor_lang::{InstructionData, ToAccountMetas};
    anchor_lang::solana_program::instruction::Instruction {
        program_id: program_id(),
        accounts: flickball::accounts::Initialize {
            authority,
            config: config_pda(),
            fee_vault: fee_vault_pda(),
            program: program_id(),
            program_data: program_data_address(),
            system_program: anchor_lang::system_program::ID,
        }
        .to_account_metas(None),
        data: flickball::instruction::Initialize { args }.data(),
    }
}

/// The `create_locker` instruction for `owner`'s locker at `locker`
/// (normally `locker_pda(&owner)`; tests pass others to attack it).
pub fn create_locker_ix(owner: Pubkey, locker: Pubkey) -> anchor_lang::solana_program::instruction::Instruction {
    use anchor_lang::{InstructionData, ToAccountMetas};
    anchor_lang::solana_program::instruction::Instruction {
        program_id: program_id(),
        accounts: flickball::accounts::CreateLocker {
            owner,
            config: config_pda(),
            locker,
            system_program: anchor_lang::system_program::ID,
        }
        .to_account_metas(None),
        data: flickball::instruction::CreateLocker {}.data(),
    }
}

impl Harness {
    /// A deployed and initialized program with the launch settings, as on
    /// a fresh network; returns the harness and the deployer.
    ///
    /// # Errors
    /// When any setup step fails.
    pub fn initialized() -> Result<(Self, solana_keypair::Keypair), String> {
        use solana_signer::Signer;
        let mut h = Self::new()?;
        let deployer = solana_keypair::Keypair::new();
        h.svm
            .airdrop(&deployer.pubkey(), 10 * SOL)
            .map_err(|e| format!("{e:?}"))?;
        h.set_upgrade_authority(Some(&deployer.pubkey()))?;
        h.track(config_pda());
        h.track(fee_vault_pda());
        h.send(&[initialize_ix(deployer.pubkey(), launch_settings())], &[&deployer])
            .map_err(|e| format!("initialize failed: {e:?}"))?;
        h.svm
            .airdrop(&settle_authority().pubkey(), 10 * SOL)
            .map_err(|e| format!("{e:?}"))?;
        Ok((h, deployer))
    }

    /// A new wallet holding `lamports`.
    ///
    /// # Errors
    /// When the airdrop fails.
    pub fn wallet(&mut self, lamports: u64) -> Result<solana_keypair::Keypair, String> {
        use solana_signer::Signer;
        let wallet = solana_keypair::Keypair::new();
        self.svm
            .airdrop(&wallet.pubkey(), lamports)
            .map_err(|e| format!("{e:?}"))?;
        Ok(wallet)
    }

    /// Reads and decodes a program account.
    ///
    /// # Errors
    /// When the account is missing or is not a `T`.
    pub fn read<T: AccountDeserialize>(&self, address: &Pubkey) -> Result<T, String> {
        let account = self.svm.get_account(address).ok_or(format!("{address} missing"))?;
        T::try_deserialize(&mut account.data.as_slice()).map_err(|e| e.to_string())
    }
}

/// The `deposit` instruction: `owner` puts `amount` lamports into `locker`.
pub fn deposit_ix(owner: Pubkey, locker: Pubkey, amount: u64) -> anchor_lang::solana_program::instruction::Instruction {
    use anchor_lang::{InstructionData, ToAccountMetas};
    anchor_lang::solana_program::instruction::Instruction {
        program_id: program_id(),
        accounts: flickball::accounts::Deposit {
            owner,
            config: config_pda(),
            locker,
            system_program: anchor_lang::system_program::ID,
        }
        .to_account_metas(None),
        data: flickball::instruction::Deposit { amount }.data(),
    }
}

impl Harness {
    /// Rewrites a stored program account through `change`, to reach states
    /// that other instructions will create (or forged ones, for attacks).
    ///
    /// # Errors
    /// When the account is missing or is not a `T`.
    pub fn edit<T: AccountDeserialize + anchor_lang::AccountSerialize>(
        &mut self,
        address: &Pubkey,
        change: impl FnOnce(&mut T),
    ) -> Result<(), String> {
        let mut account = self.svm.get_account(address).ok_or(format!("{address} missing"))?;
        let mut value: T = self.read(address)?;
        change(&mut value);
        let mut data = Vec::new();
        value.try_serialize(&mut data).map_err(|e| e.to_string())?;
        account
            .data
            .get_mut(..data.len())
            .ok_or("account too small")?
            .copy_from_slice(&data);
        self.svm.set_account(*address, account).map_err(|e| format!("{e:?}"))
    }

    /// A funded wallet with its own (empty) locker, tracked for the invariants.
    ///
    /// # Errors
    /// When funding or `create_locker` fails.
    pub fn player(&mut self, lamports: u64) -> Result<solana_keypair::Keypair, String> {
        use solana_signer::Signer;
        let player = self.wallet(lamports)?;
        let locker = locker_pda(&player.pubkey());
        self.track(locker);
        self.send(&[create_locker_ix(player.pubkey(), locker)], &[&player])
            .map_err(|e| format!("create_locker failed: {e:?}"))?;
        Ok(player)
    }
}

/// The `withdraw` instruction: `owner` takes `amount` lamports out of `locker`.
pub fn withdraw_ix(
    owner: Pubkey,
    locker: Pubkey,
    amount: u64,
) -> anchor_lang::solana_program::instruction::Instruction {
    use anchor_lang::{InstructionData, ToAccountMetas};
    anchor_lang::solana_program::instruction::Instruction {
        program_id: program_id(),
        accounts: flickball::accounts::Withdraw {
            owner,
            config: config_pda(),
            locker,
        }
        .to_account_metas(None),
        data: flickball::instruction::Withdraw { amount }.data(),
    }
}

impl Harness {
    /// The network's current time (unix seconds).
    pub fn now(&self) -> i64 {
        self.svm.get_sysvar::<anchor_lang::prelude::Clock>().unix_timestamp
    }

    /// Moves the network's clock forward by `seconds`.
    pub fn advance(&mut self, seconds: i64) {
        let mut clock: anchor_lang::prelude::Clock = self.svm.get_sysvar();
        clock.unix_timestamp = clock.unix_timestamp.saturating_add(seconds);
        clock.slot = clock.slot.saturating_add(1);
        self.svm.set_sysvar(&clock);
    }

    /// Ends match `match_id` by giving each player their stake back, the way
    /// `void_match` or `refund_expired` will (stories 3.10a, 3.11), by editing
    /// the accounts directly until those exist: both
    /// lockers leave the match, the Match account is closed and its rent and
    /// any stray lamports go to the rent payer's wallet.
    ///
    /// # Errors
    /// When the match or a locker is missing.
    pub fn end_match(&mut self, match_id: u64) -> Result<(), String> {
        let address = match_pda(match_id);
        let game: Match = self.read(&address)?;
        let account = self.svm.get_account(&address).ok_or("match missing")?;
        let pot = game.stake.checked_mul(2).ok_or("pot overflow")?;
        for player in [game.player_a, game.player_b] {
            let locker = locker_pda(&player);
            self.edit::<Locker>(&locker, |l| {
                l.balance += game.stake;
                l.active_match = 0;
            })?;
            let mut held = self.svm.get_account(&locker).ok_or("locker missing")?;
            held.lamports += game.stake;
            self.svm.set_account(locker, held).map_err(|e| format!("{e:?}"))?;
        }
        let rest = account.lamports - pot;
        let payer = self.svm.get_balance(&game.rent_payer).unwrap_or(0);
        self.svm
            .set_account(
                game.rent_payer,
                solana_account::Account {
                    lamports: payer + rest,
                    data: Vec::new(),
                    owner: anchor_lang::system_program::ID,
                    executable: false,
                    rent_epoch: 0,
                },
            )
            .map_err(|e| format!("{e:?}"))?;
        self.svm
            .set_account(address, solana_account::Account::default())
            .map_err(|e| format!("{e:?}"))
    }
}

/// The `close_locker` instruction: `owner` closes `locker`.
pub fn close_locker_ix(owner: Pubkey, locker: Pubkey) -> anchor_lang::solana_program::instruction::Instruction {
    use anchor_lang::{InstructionData, ToAccountMetas};
    anchor_lang::solana_program::instruction::Instruction {
        program_id: program_id(),
        accounts: flickball::accounts::CloseLocker {
            owner,
            config: config_pda(),
            locker,
        }
        .to_account_metas(None),
        data: flickball::instruction::CloseLocker {}.data(),
    }
}

/// The settle authority of [`launch_settings`]: a fixed test key, so tests
/// and the fuzzer can sign as the game server.
pub fn settle_authority() -> solana_keypair::Keypair {
    solana_keypair::Keypair::new_from_array([7; 32])
}

/// Terms for match `match_id` between `a` and `b`, accepted until one
/// minute after `now`.
pub fn match_terms(
    match_id: u64,
    a: Pubkey,
    b: Pubkey,
    stake: u64,
    now: i64,
) -> flickball::instructions::OpenMatchArgs {
    flickball::instructions::OpenMatchArgs {
        match_id,
        player_a: a,
        player_b: b,
        stake,
        usd_cents: 100,
        accept_by: now + 60,
    }
}

/// The acceptance text of `args` on the test network (spec §5.5).
pub fn acceptance(args: &flickball::instructions::OpenMatchArgs) -> Vec<u8> {
    flickball::instructions::acceptance_message(&program_id(), flickball::constants::CLUSTER_LOCALNET, args)
        .map(String::into_bytes)
        .unwrap_or_default()
}

/// An Ed25519 program instruction checking each `(key, signature)` pair
/// over one shared copy of `message`: header, then each key and signature,
/// then the message, every offset pointing inside this instruction. This is
/// how `open_match` wants both acceptances (spec §5.5).
pub fn ed25519_ix(pairs: &[Signed], message: &[u8]) -> anchor_lang::solana_program::instruction::Instruction {
    let count = u16::try_from(pairs.len()).unwrap_or(u16::MAX);
    let header = 2 + 14 * count;
    let message_offset = header + 96 * count;
    let mut data = vec![u8::try_from(count).unwrap_or(u8::MAX), 0];
    for index in 0..count {
        let key_offset = header + 96 * index;
        for field in [
            key_offset + 32,
            u16::MAX,
            key_offset,
            u16::MAX,
            message_offset,
            u16::try_from(message.len()).unwrap_or(u16::MAX),
            u16::MAX,
        ] {
            data.extend_from_slice(&field.to_le_bytes());
        }
    }
    for (key, signature) in pairs {
        data.extend_from_slice(key.as_ref());
        data.extend_from_slice(signature);
    }
    data.extend_from_slice(message);
    anchor_lang::solana_program::instruction::Instruction {
        program_id: solana_sdk_ids::ed25519_program::ID,
        accounts: Vec::new(),
        data,
    }
}

/// A signer's key and its signature.
pub type Signed = (Pubkey, [u8; 64]);

/// An Ed25519 program instruction where each signer has its own message
/// (for tests where players sign different texts): header, then each key,
/// signature and message.
pub fn ed25519_ix_each(entries: &[(Signed, &[u8])]) -> anchor_lang::solana_program::instruction::Instruction {
    let count = u16::try_from(entries.len()).unwrap_or(u16::MAX);
    let mut at = 2 + 14 * count;
    let mut offsets = vec![u8::try_from(count).unwrap_or(u8::MAX), 0];
    let mut body = Vec::new();
    for ((key, signature), message) in entries {
        let size = u16::try_from(message.len()).unwrap_or(u16::MAX);
        for field in [at + 32, u16::MAX, at, u16::MAX, at + 96, size, u16::MAX] {
            offsets.extend_from_slice(&field.to_le_bytes());
        }
        body.extend_from_slice(key.as_ref());
        body.extend_from_slice(signature);
        body.extend_from_slice(message);
        at += 96 + size;
    }
    offsets.extend_from_slice(&body);
    anchor_lang::solana_program::instruction::Instruction {
        program_id: solana_sdk_ids::ed25519_program::ID,
        accounts: Vec::new(),
        data: offsets,
    }
}

/// The size in bytes of a transaction carrying `instructions` paid by
/// `payer` (its only signer), as sent over the network.
pub fn transaction_size(
    instructions: &[anchor_lang::solana_program::instruction::Instruction],
    payer: &Pubkey,
) -> usize {
    let message = solana_message::Message::new(instructions, Some(payer));
    // One signature: its count (one byte) and 64 bytes.
    1 + 64 + message.serialize().len()
}

/// `signer`'s signature of `message`, paired with its key.
pub fn signed(signer: &solana_keypair::Keypair, message: &[u8]) -> Signed {
    use solana_signer::Signer;
    (signer.pubkey(), signer.sign_message(message).into())
}

/// Both players accepting `message`: A's signature then B's, in one Ed25519
/// instruction.
pub fn accept(
    a: &solana_keypair::Keypair,
    b: &solana_keypair::Keypair,
    message: &[u8],
) -> anchor_lang::solana_program::instruction::Instruction {
    ed25519_ix(&[signed(a, message), signed(b, message)], message)
}

/// The `open_match` instruction signed by `settle`.
pub fn open_match_ix(
    settle: Pubkey,
    args: flickball::instructions::OpenMatchArgs,
) -> anchor_lang::solana_program::instruction::Instruction {
    use anchor_lang::{InstructionData, ToAccountMetas};
    anchor_lang::solana_program::instruction::Instruction {
        program_id: program_id(),
        accounts: flickball::accounts::OpenMatch {
            config: config_pda(),
            settle_authority: settle,
            game: match_pda(args.match_id),
            locker_a: locker_pda(&args.player_a),
            locker_b: locker_pda(&args.player_b),
            instructions: solana_sdk_ids::sysvar::instructions::ID,
            system_program: anchor_lang::system_program::ID,
        }
        .to_account_metas(None),
        data: flickball::instruction::OpenMatch { args }.data(),
    }
}

impl Harness {
    /// Opens a match the normal way: both players sign the acceptance text
    /// and the settle authority sends one Ed25519 instruction with both
    /// signatures followed by `open_match`. The new Match account is tracked
    /// by the invariant checks.
    pub fn open_match(
        &mut self,
        a: &solana_keypair::Keypair,
        b: &solana_keypair::Keypair,
        args: flickball::instructions::OpenMatchArgs,
    ) -> Outcome {
        let message = acceptance(&args);
        let settle = settle_authority();
        self.track(match_pda(args.match_id));
        self.send(
            &[
                accept(a, b, &message),
                open_match_ix(solana_signer::Signer::pubkey(&settle), args),
            ],
            &[&settle],
        )
    }
}

/// The `settle_match` instruction for `game` (read from the chain by
/// [`Harness::settle`]), signed by `settle`.
pub fn settle_match_ix(
    settle: Pubkey,
    match_id: u64,
    game: &Match,
    winner: Pubkey,
) -> anchor_lang::solana_program::instruction::Instruction {
    use anchor_lang::{InstructionData, ToAccountMetas};
    anchor_lang::solana_program::instruction::Instruction {
        program_id: program_id(),
        accounts: flickball::accounts::SettleMatch {
            config: config_pda(),
            settle_authority: settle,
            game: match_pda(match_id),
            locker_a: locker_pda(&game.player_a),
            locker_b: locker_pda(&game.player_b),
            fee_vault: fee_vault_pda(),
            rent_payer: game.rent_payer,
        }
        .to_account_metas(None),
        data: flickball::instruction::SettleMatch { winner }.data(),
    }
}

impl Harness {
    /// Settles match `match_id` for `winner`, sent by the launch settle authority.
    ///
    /// # Errors
    /// When the match account can't be read.
    pub fn settle(&mut self, match_id: u64, winner: Pubkey) -> Result<Outcome, String> {
        let game: Match = self.read(&match_pda(match_id))?;
        let settle = settle_authority();
        let ix = settle_match_ix(solana_signer::Signer::pubkey(&settle), match_id, &game, winner);
        Ok(self.send(&[ix], &[&settle]))
    }
}

/// The `refund_expired` instruction for `game` (as read from the chain).
pub fn refund_expired_ix(match_id: u64, game: &Match) -> anchor_lang::solana_program::instruction::Instruction {
    use anchor_lang::{InstructionData, ToAccountMetas};
    anchor_lang::solana_program::instruction::Instruction {
        program_id: program_id(),
        accounts: flickball::accounts::RefundExpired {
            game: match_pda(match_id),
            locker_a: locker_pda(&game.player_a),
            locker_b: locker_pda(&game.player_b),
            rent_payer: game.rent_payer,
        }
        .to_account_metas(None),
        data: flickball::instruction::RefundExpired {}.data(),
    }
}

/// The `void_match` instruction for `game` (as read from the chain), signed
/// by `authority`.
pub fn void_match_ix(
    authority: Pubkey,
    match_id: u64,
    game: &Match,
) -> anchor_lang::solana_program::instruction::Instruction {
    use anchor_lang::{InstructionData, ToAccountMetas};
    anchor_lang::solana_program::instruction::Instruction {
        program_id: program_id(),
        accounts: flickball::accounts::VoidMatch {
            config: config_pda(),
            authority,
            game: match_pda(match_id),
            locker_a: locker_pda(&game.player_a),
            locker_b: locker_pda(&game.player_b),
            rent_payer: game.rent_payer,
        }
        .to_account_metas(None),
        data: flickball::instruction::VoidMatch {}.data(),
    }
}

impl Harness {
    /// Makes a new funded wallet the contract's admin (the launch settings
    /// use a key nobody holds) and returns it.
    ///
    /// # Errors
    /// If the wallet or Config cannot be written.
    pub fn take_admin(&mut self) -> Result<solana_keypair::Keypair, String> {
        use solana_signer::Signer;
        let admin = self.wallet(SOL)?;
        let key = admin.pubkey();
        self.edit::<Config>(&config_pda(), |c| c.admin = key)?;
        Ok(admin)
    }

    /// The treasury address stored in Config.
    ///
    /// # Errors
    /// If Config cannot be read.
    pub fn treasury(&self) -> Result<Pubkey, String> {
        Ok(self.read::<Config>(&config_pda())?.treasury)
    }
}

/// The `collect_fees` instruction: `admin` sends `amount` lamports of fees
/// to `treasury`.
pub fn collect_fees_ix(
    admin: Pubkey,
    treasury: Pubkey,
    amount: u64,
) -> anchor_lang::solana_program::instruction::Instruction {
    use anchor_lang::{InstructionData, ToAccountMetas};
    anchor_lang::solana_program::instruction::Instruction {
        program_id: program_id(),
        accounts: flickball::accounts::CollectFees {
            config: config_pda(),
            admin,
            fee_vault: fee_vault_pda(),
            treasury,
        }
        .to_account_metas(None),
        data: flickball::instruction::CollectFees { amount }.data(),
    }
}

/// The `pause` instruction, signed by `admin`.
pub fn pause_ix(admin: Pubkey) -> anchor_lang::solana_program::instruction::Instruction {
    use anchor_lang::{InstructionData, ToAccountMetas};
    anchor_lang::solana_program::instruction::Instruction {
        program_id: program_id(),
        accounts: flickball::accounts::SetPaused {
            config: config_pda(),
            admin,
        }
        .to_account_metas(None),
        data: flickball::instruction::Pause {}.data(),
    }
}

/// The `unpause` instruction, signed by `admin`.
pub fn unpause_ix(admin: Pubkey) -> anchor_lang::solana_program::instruction::Instruction {
    use anchor_lang::{InstructionData, ToAccountMetas};
    anchor_lang::solana_program::instruction::Instruction {
        program_id: program_id(),
        accounts: flickball::accounts::SetPaused {
            config: config_pda(),
            admin,
        }
        .to_account_metas(None),
        data: flickball::instruction::Unpause {}.data(),
    }
}

/// The `lower_caps` instruction, signed by `admin`.
pub fn lower_caps_ix(
    admin: Pubkey,
    locker_cap: Option<u64>,
    contract_cap: Option<u64>,
) -> anchor_lang::solana_program::instruction::Instruction {
    use anchor_lang::{InstructionData, ToAccountMetas};
    anchor_lang::solana_program::instruction::Instruction {
        program_id: program_id(),
        accounts: flickball::accounts::LowerCaps {
            config: config_pda(),
            admin,
        }
        .to_account_metas(None),
        data: flickball::instruction::LowerCaps {
            locker_cap,
            contract_cap,
        }
        .data(),
    }
}

/// The `propose_cap_raise` instruction, signed by `admin`.
pub fn propose_cap_raise_ix(
    admin: Pubkey,
    locker_cap: u64,
    contract_cap: u64,
) -> anchor_lang::solana_program::instruction::Instruction {
    use anchor_lang::{InstructionData, ToAccountMetas};
    anchor_lang::solana_program::instruction::Instruction {
        program_id: program_id(),
        accounts: flickball::accounts::CapRaiseAdmin {
            config: config_pda(),
            admin,
        }
        .to_account_metas(None),
        data: flickball::instruction::ProposeCapRaise {
            locker_cap,
            contract_cap,
        }
        .data(),
    }
}

/// The `execute_cap_raise` instruction, signed by `admin`.
pub fn execute_cap_raise_ix(admin: Pubkey) -> anchor_lang::solana_program::instruction::Instruction {
    use anchor_lang::{InstructionData, ToAccountMetas};
    anchor_lang::solana_program::instruction::Instruction {
        program_id: program_id(),
        accounts: flickball::accounts::CapRaiseAdmin {
            config: config_pda(),
            admin,
        }
        .to_account_metas(None),
        data: flickball::instruction::ExecuteCapRaise {}.data(),
    }
}

/// The `cancel_cap_raise` instruction, signed by `admin`.
pub fn cancel_cap_raise_ix(admin: Pubkey) -> anchor_lang::solana_program::instruction::Instruction {
    use anchor_lang::{InstructionData, ToAccountMetas};
    anchor_lang::solana_program::instruction::Instruction {
        program_id: program_id(),
        accounts: flickball::accounts::CapRaiseAdmin {
            config: config_pda(),
            admin,
        }
        .to_account_metas(None),
        data: flickball::instruction::CancelCapRaise {}.data(),
    }
}

/// The `set_settle_authority` instruction, signed by `admin`.
pub fn set_settle_authority_ix(admin: Pubkey, new: Pubkey) -> anchor_lang::solana_program::instruction::Instruction {
    use anchor_lang::{InstructionData, ToAccountMetas};
    anchor_lang::solana_program::instruction::Instruction {
        program_id: program_id(),
        accounts: flickball::accounts::SetSettleAuthority {
            config: config_pda(),
            admin,
        }
        .to_account_metas(None),
        data: flickball::instruction::SetSettleAuthority { new }.data(),
    }
}

/// A treasury-change instruction (`data` is one of `ProposeTreasuryChange`,
/// `ExecuteTreasuryChange`, `CancelTreasuryChange`), signed by `admin`.
fn treasury_ix(admin: Pubkey, data: Vec<u8>) -> anchor_lang::solana_program::instruction::Instruction {
    use anchor_lang::ToAccountMetas;
    anchor_lang::solana_program::instruction::Instruction {
        program_id: program_id(),
        accounts: flickball::accounts::TreasuryAdmin {
            config: config_pda(),
            admin,
        }
        .to_account_metas(None),
        data,
    }
}

/// The `propose_treasury_change` instruction, signed by `admin`.
pub fn propose_treasury_change_ix(
    admin: Pubkey,
    treasury: Pubkey,
) -> anchor_lang::solana_program::instruction::Instruction {
    use anchor_lang::InstructionData;
    treasury_ix(admin, flickball::instruction::ProposeTreasuryChange { treasury }.data())
}

/// The `execute_treasury_change` instruction, signed by `admin`.
pub fn execute_treasury_change_ix(admin: Pubkey) -> anchor_lang::solana_program::instruction::Instruction {
    use anchor_lang::InstructionData;
    treasury_ix(admin, flickball::instruction::ExecuteTreasuryChange {}.data())
}

/// The `cancel_treasury_change` instruction, signed by `admin`.
pub fn cancel_treasury_change_ix(admin: Pubkey) -> anchor_lang::solana_program::instruction::Instruction {
    use anchor_lang::InstructionData;
    treasury_ix(admin, flickball::instruction::CancelTreasuryChange {}.data())
}
