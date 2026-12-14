//! `open_match` (spec §5.5–5.6, story 3.8): with both players' signed
//! acceptances, the settle authority locks the same stake from each locker
//! into a new Match account in one atomic step. Blocked while paused.
//!
//! The acceptances are Ed25519 signatures over a text the program rebuilds
//! from the arguments and Config, so a signature only fits these exact terms.
//! Solana's Ed25519 program verifies both in one instruction right before
//! this one (one shared copy of the text keeps the transaction under
//! Solana's size limit); this instruction checks that they are the expected
//! players, A then B, signing exactly that text.

use anchor_lang::prelude::*;
use solana_instructions_sysvar::{load_current_index_checked, load_instruction_at_checked};

use crate::constants::{
    ACCOUNT_VERSION, CLUSTER_DEVNET, CLUSTER_LOCALNET, CLUSTER_MAINNET, CONFIG_SEED, LOCKER_SEED, MATCH_SEED,
    MAX_ACCEPT_WINDOW_SECS,
};
use crate::error::FlickballError;
use crate::events::MatchOpened;
use crate::state::{sizes, Config, Locker, Match};

/// Lamports in one SOL, for the acceptance text only.
const LAMPORTS_PER_SOL: u64 = 1_000_000_000;

/// The terms both players accepted (spec §5.5).
#[derive(AnchorSerialize, AnchorDeserialize, Clone, Copy, Debug, PartialEq, Eq)]
pub struct OpenMatchArgs {
    /// The match id the server assigned (> 0, higher than both lockers' last).
    pub match_id: u64,
    /// The first player's wallet.
    pub player_a: Pubkey,
    /// The second player's wallet.
    pub player_b: Pubkey,
    /// Each player's stake in lamports.
    pub stake: u64,
    /// The stake's approximate value in US cents: shown in the signed text, never used in arithmetic.
    pub usd_cents: u64,
    /// The last moment (unix seconds) the match may be opened.
    pub accept_by: i64,
}

/// Accounts of `open_match`.
#[derive(Accounts)]
#[instruction(args: OpenMatchArgs)]
pub struct OpenMatch<'info> {
    /// Config: settle authority, pause flag, fee, expiry and network.
    #[account(seeds = [CONFIG_SEED], bump = config.bump)]
    pub config: Account<'info, Config>,
    /// The game server's key; pays the Match account's rent.
    #[account(mut, address = config.settle_authority @ FlickballError::Unauthorized)]
    pub settle_authority: Signer<'info>,
    /// The new match, at the address derived from its id.
    #[account(
        init,
        payer = settle_authority,
        space = sizes::MATCH,
        seeds = [MATCH_SEED, args.match_id.to_le_bytes().as_ref()],
        bump,
    )]
    pub game: Account<'info, Match>,
    /// Player A's locker (address from their wallet, stored owner must match).
    #[account(
        mut,
        seeds = [LOCKER_SEED, args.player_a.as_ref()],
        bump = locker_a.bump,
        constraint = locker_a.owner == args.player_a @ FlickballError::Unauthorized,
    )]
    pub locker_a: Account<'info, Locker>,
    /// Player B's locker (address from their wallet, stored owner must match).
    /// A player against themselves is refused before any check here: both
    /// lockers would be the same writable account, which Anchor rejects
    /// (`ConstraintDuplicateMutableAccount`).
    #[account(
        mut,
        seeds = [LOCKER_SEED, args.player_b.as_ref()],
        bump = locker_b.bump,
        constraint = locker_b.owner == args.player_b @ FlickballError::Unauthorized,
    )]
    pub locker_b: Account<'info, Locker>,
    /// CHECK: the Instructions sysvar (address checked), read for the Ed25519 checks.
    #[account(address = solana_sdk_ids::sysvar::instructions::ID)]
    pub instructions: UncheckedAccount<'info>,
    /// System program, to create the Match account.
    pub system_program: Program<'info, System>,
}

/// The exact acceptance text of spec §5.5 that both players sign.
///
/// # Errors
/// `BadCluster` for an unknown network code.
pub fn acceptance_message(program: &Pubkey, cluster: u8, args: &OpenMatchArgs) -> Result<String> {
    let network = match cluster {
        CLUSTER_DEVNET => "devnet",
        CLUSTER_MAINNET => "mainnet",
        CLUSTER_LOCALNET => "localnet",
        _ => return err!(FlickballError::BadCluster),
    };
    let sol_whole = args
        .stake
        .checked_div(LAMPORTS_PER_SOL)
        .ok_or(FlickballError::MathOverflow)?;
    let sol_part = args
        .stake
        .checked_rem(LAMPORTS_PER_SOL)
        .ok_or(FlickballError::MathOverflow)?;
    let usd_whole = args.usd_cents.checked_div(100).ok_or(FlickballError::MathOverflow)?;
    let usd_part = args.usd_cents.checked_rem(100).ok_or(FlickballError::MathOverflow)?;
    Ok(format!(
        "FlickBall: accept staked match\n\
         Program: {program}\n\
         Network: {network}\n\
         Match: {}\n\
         Stake: {} lamports ({sol_whole}.{sol_part:09} SOL, about {usd_whole}.{usd_part:02} USD)\n\
         Player A: {}\n\
         Player B: {}\n\
         Accept by: {}\n",
        args.match_id, args.stake, args.player_a, args.player_b, args.accept_by
    ))
}

/// Checks the terms that need neither signatures nor lockers.
///
/// # Errors
/// `Paused`; `ZeroAmount` for a zero stake or match id; `AcceptanceExpired`
/// after `accept_by`; `AcceptWindowTooLong` if `accept_by` is more than
/// [`MAX_ACCEPT_WINDOW_SECS`] ahead (which keeps `close_locker`'s replay
/// protection sound).
pub fn check_terms(config: &Config, args: &OpenMatchArgs, now: i64) -> Result<()> {
    require!(!config.paused, FlickballError::Paused);
    require!(args.stake > 0 && args.match_id > 0, FlickballError::ZeroAmount);
    require!(now <= args.accept_by, FlickballError::AcceptanceExpired);
    let latest = now
        .checked_add(MAX_ACCEPT_WINDOW_SECS)
        .ok_or(FlickballError::MathOverflow)?;
    require!(args.accept_by <= latest, FlickballError::AcceptWindowTooLong);
    Ok(())
}

/// Checks a locker can enter match `match_id` with `stake` and returns its new balance.
///
/// # Errors
/// `PlayerBusy` while it is in a match; `MatchIdNotNew` unless the id is
/// higher than its last one (a replayed acceptance can't open a match
/// again); `InsufficientBalance` below the stake.
pub fn check_locker(locker: &Locker, match_id: u64, stake: u64) -> Result<u64> {
    require!(locker.active_match == 0, FlickballError::PlayerBusy);
    require!(match_id > locker.last_match_id, FlickballError::MatchIdNotNew);
    let balance = locker
        .balance
        .checked_sub(stake)
        .ok_or(FlickballError::InsufficientBalance)?;
    Ok(balance)
}

/// Reads the little-endian `u16` at `offset` of `data`.
fn read_u16(data: &[u8], offset: usize) -> Result<u16> {
    let end = offset.checked_add(2).ok_or(FlickballError::MathOverflow)?;
    let bytes = data.get(offset..end).ok_or(FlickballError::BadSignature)?;
    let pair: [u8; 2] = bytes.try_into().map_err(|_| FlickballError::BadSignature)?;
    Ok(u16::from_le_bytes(pair))
}

/// The `len` bytes at `offset` of `data` (both from the Ed25519 header).
fn slice(data: &[u8], offset: u16, len: usize) -> Result<&[u8]> {
    let start = usize::from(offset);
    let end = start.checked_add(len).ok_or(FlickballError::MathOverflow)?;
    Ok(data.get(start..end).ok_or(FlickballError::BadSignature)?)
}

/// Number of signatures `open_match` requires in its Ed25519 instruction:
/// player A's, then player B's.
const ED25519_SIGNATURES: u8 = 2;
/// Bytes before the first signature's offsets: the count and one padding byte.
const ED25519_OFFSETS_START: usize = 2;
/// Bytes of one signature's offsets: seven `u16`s.
const ED25519_OFFSETS_LEN: usize = 14;

/// The `field`-th `u16` (0 to 6) of the `signature`-th offsets block.
fn offset_field(data: &[u8], signature: usize, field: usize) -> Result<u16> {
    let block = signature
        .checked_mul(ED25519_OFFSETS_LEN)
        .and_then(|at| at.checked_add(ED25519_OFFSETS_START))
        .ok_or(FlickballError::MathOverflow)?;
    let at = field
        .checked_mul(2)
        .and_then(|at| at.checked_add(block))
        .ok_or(FlickballError::MathOverflow)?;
    read_u16(data, at)
}

/// Checks that an instruction is a call to the Ed25519 program that
/// verifies exactly two signatures: by `signers[0]` (player A) then by
/// `signers[1]` (player B), each over exactly `message`, with keys,
/// signatures and message all inside its own data. Both signatures may (and
/// the server's do) point at one shared copy of the message, which keeps
/// the transaction within Solana's 1,232-byte limit. The Ed25519 program
/// itself makes the transaction fail if either signature is wrong.
///
/// Its data is a count (u8), one padding byte, then per signature seven
/// u16s: signature offset and instruction, key offset and instruction,
/// message offset, size and instruction; `u16::MAX` means "this instruction".
///
/// # Errors
/// `BadSignature` for anything else.
pub fn check_ed25519(program_id: &Pubkey, data: &[u8], signers: [&Pubkey; 2], message: &[u8]) -> Result<()> {
    require_keys_eq!(
        *program_id,
        solana_sdk_ids::ed25519_program::ID,
        FlickballError::BadSignature
    );
    require!(data.first() == Some(&ED25519_SIGNATURES), FlickballError::BadSignature);
    for (index, signer) in signers.into_iter().enumerate() {
        let signature_offset = offset_field(data, index, 0)?;
        let signature_ix = offset_field(data, index, 1)?;
        let key_offset = offset_field(data, index, 2)?;
        let key_ix = offset_field(data, index, 3)?;
        let message_offset = offset_field(data, index, 4)?;
        let message_size = offset_field(data, index, 5)?;
        let message_ix = offset_field(data, index, 6)?;
        // Everything must come from the Ed25519 instruction itself, not from
        // another instruction of the transaction.
        require!(
            signature_ix == u16::MAX && key_ix == u16::MAX && message_ix == u16::MAX,
            FlickballError::BadSignature
        );
        slice(data, signature_offset, 64)?;
        require!(
            slice(data, key_offset, 32)? == signer.as_ref(),
            FlickballError::BadSignature
        );
        require!(
            slice(data, message_offset, usize::from(message_size))? == message,
            FlickballError::BadSignature
        );
    }
    Ok(())
}

/// Checks the instruction right before this one: both players' acceptances
/// in one Ed25519 instruction, player A's first.
///
/// # Errors
/// `BadSignature` if it is missing or doesn't fit.
fn check_acceptances(sysvar: &AccountInfo, args: &OpenMatchArgs, message: &[u8]) -> Result<()> {
    let current = load_current_index_checked(sysvar)?;
    let previous = current.checked_sub(1).ok_or(FlickballError::BadSignature)?;
    let ix = load_instruction_at_checked(usize::from(previous), sysvar).map_err(|_| FlickballError::BadSignature)?;
    check_ed25519(&ix.program_id, &ix.data, [&args.player_a, &args.player_b], message)
}

/// Opens the match: checks the terms and both acceptances, then moves each
/// stake from its locker into the new Match account.
///
/// # Errors
/// See [`check_terms`], [`check_ed25519`] and [`check_locker`].
pub fn handler(ctx: Context<OpenMatch>, args: OpenMatchArgs) -> Result<()> {
    let now = Clock::get()?.unix_timestamp;
    let config = &ctx.accounts.config;
    check_terms(config, &args, now)?;
    let message = acceptance_message(&crate::ID, config.cluster, &args)?;
    check_acceptances(&ctx.accounts.instructions.to_account_info(), &args, message.as_bytes())?;
    let balance_a = check_locker(&ctx.accounts.locker_a, args.match_id, args.stake)?;
    let balance_b = check_locker(&ctx.accounts.locker_b, args.match_id, args.stake)?;
    let pot = args.stake.checked_mul(2).ok_or(FlickballError::MathOverflow)?;
    let expires_at = now
        .checked_add(config.match_expiry_secs)
        .ok_or(FlickballError::MathOverflow)?;
    let fee_bps = config.fee_bps;

    for (locker, balance) in [
        (&mut ctx.accounts.locker_a, balance_a),
        (&mut ctx.accounts.locker_b, balance_b),
    ] {
        locker.balance = balance;
        locker.active_match = args.match_id;
        locker.last_match_id = args.match_id;
        locker.last_opened_at = now;
    }
    ctx.accounts.game.set_inner(Match {
        version: ACCOUNT_VERSION,
        bump: ctx.bumps.game,
        match_id: args.match_id,
        player_a: args.player_a,
        player_b: args.player_b,
        stake: args.stake,
        fee_bps,
        opened_at: now,
        expires_at,
        rent_payer: ctx.accounts.settle_authority.key(),
        reserved: [0; 32],
    });
    // The program owns both lockers and the match, so it moves the lamports
    // itself (checked). `total_user_funds` is unchanged: funds only move
    // from lockers into a match.
    ctx.accounts.locker_a.sub_lamports(args.stake)?;
    ctx.accounts.locker_b.sub_lamports(args.stake)?;
    ctx.accounts.game.add_lamports(pot)?;
    emit!(MatchOpened {
        match_id: args.match_id,
        player_a: args.player_a,
        player_b: args.player_b,
        stake: args.stake,
        expires_at,
    });
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_acceptance_text_is_exactly_the_spec() -> Result<()> {
        let program = Pubkey::new_from_array([1; 32]);
        let args = OpenMatchArgs {
            match_id: 42,
            player_a: Pubkey::new_from_array([2; 32]),
            player_b: Pubkey::new_from_array([3; 32]),
            stake: 17_650_000,
            usd_cents: 105,
            accept_by: 1_796_083_260,
        };
        let text = acceptance_message(&program, CLUSTER_DEVNET, &args)?;
        assert_eq!(
            text,
            format!(
                "FlickBall: accept staked match\nProgram: {program}\nNetwork: devnet\nMatch: 42\n\
                 Stake: 17650000 lamports (0.017650000 SOL, about 1.05 USD)\nPlayer A: {}\nPlayer B: {}\n\
                 Accept by: 1796083260\n",
                args.player_a, args.player_b
            )
        );
        assert!(acceptance_message(&program, 9, &args).is_err());
        Ok(())
    }
}
