//! `initialize` (spec §5.17, story 3.3): creates Config and the fee vault,
//! once. Only the program's upgrade authority may call it, so nobody can
//! set up the program with their own admin key before the operator does.

use anchor_lang::prelude::*;

use crate::constants::{
    ACCOUNT_VERSION, CLUSTER_LOCALNET, CONFIG_SEED, FEE_VAULT_SEED, MAX_FEE_BPS, MAX_MATCH_EXPIRY_SECS,
    MIN_MATCH_EXPIRY_SECS,
};
use crate::error::FlickballError;
use crate::events::Initialized;
use crate::program::Flickball;
use crate::state::{sizes, Config, FeeVault};

/// The settings `initialize` writes into Config.
#[derive(AnchorSerialize, AnchorDeserialize, Clone, Copy, Debug, PartialEq, Eq)]
pub struct InitializeArgs {
    /// The admin (a Squads multisig on mainnet).
    pub admin: Pubkey,
    /// The game server's key.
    pub settle_authority: Pubkey,
    /// Where fees are collected to.
    pub treasury: Pubkey,
    /// Match fee in basis points.
    pub fee_bps: u16,
    /// Locker cap in lamports.
    pub locker_cap: u64,
    /// Contract cap in lamports.
    pub contract_cap: u64,
    /// Time from opening a match to its expiry.
    pub match_expiry_secs: i64,
    /// Network (devnet, mainnet or localnet).
    pub cluster: u8,
}

/// Accounts of `initialize`.
#[derive(Accounts)]
pub struct Initialize<'info> {
    /// The program's upgrade authority; pays both accounts' rent.
    #[account(mut)]
    pub authority: Signer<'info>,
    /// Config, created here. A second call fails because it already exists.
    #[account(init, payer = authority, space = sizes::CONFIG, seeds = [CONFIG_SEED], bump)]
    pub config: Account<'info, Config>,
    /// The fee vault, created here.
    #[account(init, payer = authority, space = sizes::FEE_VAULT, seeds = [FEE_VAULT_SEED], bump)]
    pub fee_vault: Account<'info, FeeVault>,
    /// This program, to find its program-data account.
    #[account(constraint = program.programdata_address()? == Some(program_data.key()) @ FlickballError::Unauthorized)]
    pub program: Program<'info, Flickball>,
    /// The program-data account, which records the upgrade authority.
    #[account(constraint = program_data.upgrade_authority_address == Some(authority.key()) @ FlickballError::Unauthorized)]
    pub program_data: Account<'info, ProgramData>,
    /// Creates the accounts.
    pub system_program: Program<'info, System>,
}

/// Checks the settings against the program's fixed bounds.
///
/// # Errors
/// `FeeTooHigh` above [`MAX_FEE_BPS`]; `BadExpiry` outside the expiry
/// bounds; `BadCluster` for an unknown network.
pub fn validate(args: &InitializeArgs) -> Result<()> {
    require!(args.fee_bps <= MAX_FEE_BPS, FlickballError::FeeTooHigh);
    require!(
        (MIN_MATCH_EXPIRY_SECS..=MAX_MATCH_EXPIRY_SECS).contains(&args.match_expiry_secs),
        FlickballError::BadExpiry
    );
    require!(args.cluster <= CLUSTER_LOCALNET, FlickballError::BadCluster);
    Ok(())
}

/// Creates Config and the fee vault with the given settings.
///
/// # Errors
/// See [`validate`].
pub fn handler(ctx: Context<Initialize>, args: InitializeArgs) -> Result<()> {
    validate(&args)?;
    ctx.accounts.config.set_inner(Config {
        version: ACCOUNT_VERSION,
        bump: ctx.bumps.config,
        admin: args.admin,
        settle_authority: args.settle_authority,
        treasury: args.treasury,
        fee_bps: args.fee_bps,
        locker_cap: args.locker_cap,
        contract_cap: args.contract_cap,
        total_user_funds: 0,
        match_expiry_secs: args.match_expiry_secs,
        cluster: args.cluster,
        paused: false,
        pending_raise: None,
        pending_treasury: None,
        reserved: [0; 32],
    });
    ctx.accounts.fee_vault.set_inner(FeeVault {
        version: ACCOUNT_VERSION,
        bump: ctx.bumps.fee_vault,
        accrued: 0,
        total_collected: 0,
        reserved: [0; 32],
    });
    emit!(Initialized {
        admin: args.admin,
        settle_authority: args.settle_authority,
        treasury: args.treasury,
        fee_bps: args.fee_bps,
        locker_cap: args.locker_cap,
        contract_cap: args.contract_cap,
        match_expiry_secs: args.match_expiry_secs,
        cluster: args.cluster,
    });
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    fn args() -> InitializeArgs {
        InitializeArgs {
            admin: Pubkey::new_unique(),
            settle_authority: Pubkey::new_unique(),
            treasury: Pubkey::new_unique(),
            fee_bps: 1_000,
            locker_cap: 1,
            contract_cap: 1,
            match_expiry_secs: 1_200,
            cluster: 2,
        }
    }

    #[test]
    fn accepts_the_bounds_and_rejects_beyond_them() {
        for fee_bps in [0, MAX_FEE_BPS] {
            assert!(validate(&InitializeArgs { fee_bps, ..args() }).is_ok());
        }
        assert_eq!(
            validate(&InitializeArgs {
                fee_bps: MAX_FEE_BPS + 1,
                ..args()
            }),
            Err(FlickballError::FeeTooHigh.into())
        );
        for match_expiry_secs in [MIN_MATCH_EXPIRY_SECS, MAX_MATCH_EXPIRY_SECS] {
            assert!(validate(&InitializeArgs {
                match_expiry_secs,
                ..args()
            })
            .is_ok());
        }
        for match_expiry_secs in [MIN_MATCH_EXPIRY_SECS - 1, MAX_MATCH_EXPIRY_SECS + 1, 0, -1, i64::MAX] {
            assert_eq!(
                validate(&InitializeArgs {
                    match_expiry_secs,
                    ..args()
                }),
                Err(FlickballError::BadExpiry.into())
            );
        }
        for cluster in [0, 1, 2] {
            assert!(validate(&InitializeArgs { cluster, ..args() }).is_ok());
        }
        assert_eq!(
            validate(&InitializeArgs { cluster: 3, ..args() }),
            Err(FlickballError::BadCluster.into())
        );
    }
}
