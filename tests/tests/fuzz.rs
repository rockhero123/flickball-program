//! Stateful fuzzing of the locker program (story T.3): long random
//! sequences of instructions from random signers, with random and boundary
//! arguments and forged accounts, run against the compiled program. After
//! every step the spec's invariants must hold and the outcome must match a
//! small model of the spec: what should succeed succeeds and changes what it
//! should, and a failed transaction changes no program account.
//!
//! `FUZZ_RUNS` (default 64) sequences of `FUZZ_STEPS` (default 60) steps,
//! from `FUZZ_SEED` (default fixed, so CI is reproducible). Releases run a
//! long campaign, e.g. `FUZZ_RUNS=20000 FUZZ_SEED=$RANDOM` (programs/README.md).
//! A failure prints the sequence's seed and step; `FUZZ_REPLAY=<seed>` replays
//! just that sequence. With `FUZZ_SECONDS` set, it runs sequences until that
//! much time has passed instead of `FUZZ_RUNS` (the 24-hour campaign of story
//! 3.19, `scripts/fuzz-campaign.sh`), printing progress every 1,000.
//!
//! Each instruction story adds its operations to [`Op`] and the model.

use std::collections::BTreeMap;

use anchor_lang::prelude::Pubkey;
use flickball::constants::{
    CAP_RAISE_DELAY_SECS, MAX_ACCEPT_WINDOW_SECS, MAX_FEE_BPS, MAX_MATCH_EXPIRY_SECS, MIN_MATCH_EXPIRY_SECS,
};
use flickball::instructions::{InitializeArgs, OpenMatchArgs};
use flickball::state::{Config, FeeVault, Locker};
use flickball_tests::{
    cancel_cap_raise_ix, cancel_treasury_change_ix, close_locker_ix, collect_fees_ix, config_pda, create_locker_ix,
    deposit_ix, ed25519_ix, execute_cap_raise_ix, execute_treasury_change_ix, fee_vault_pda, initialize_ix,
    launch_settings, locker_pda, lower_caps_ix, match_pda, match_terms, open_match_ix, pause_ix, program_data_address,
    program_id, propose_cap_raise_ix, propose_treasury_change_ix, refund_expired_ix, set_settle_authority_ix,
    settle_authority, settle_match_ix, signed, unpause_ix, void_match_ix, withdraw_ix, Harness, SOL,
};
use solana_keypair::Keypair;
use solana_signer::Signer;

type TestResult = Result<(), String>;

/// A small deterministic random generator (xorshift64*), so a seed replays exactly.
struct Rng(u64);

impl Rng {
    fn next(&mut self) -> u64 {
        self.0 ^= self.0 >> 12;
        self.0 ^= self.0 << 25;
        self.0 ^= self.0 >> 27;
        self.0.wrapping_mul(0x2545_F491_4F6C_DD1D)
    }
    fn below(&mut self, n: u64) -> u64 {
        self.next() % n.max(1)
    }
    fn chance(&mut self, percent: u64) -> bool {
        self.below(100) < percent
    }
}

fn env(name: &str, default: u64) -> u64 {
    std::env::var(name).ok().and_then(|v| v.parse().ok()).unwrap_or(default)
}

/// One step of a sequence.
#[derive(Debug, Clone)]
enum Op {
    /// `initialize` from actor `signer` with these settings.
    Initialize {
        signer: usize,
        args: InitializeArgs,
        forged_program_data: bool,
    },
    /// `create_locker` signed by `signer` for the locker of `target` (itself or another actor), or a random address.
    CreateLocker {
        signer: usize,
        target: usize,
        random_address: bool,
    },
    /// Someone sends lamports straight to an address (a locker-to-be, a locker, Config).
    Gift { to: usize, lamports: u64 },
    /// `deposit` of `amount` signed by `signer` into the locker of `target`.
    Deposit { signer: usize, target: usize, amount: u64 },
    /// `lower_caps` signed by the admin (`by_admin`) or actor `other`; each
    /// cap is not given (`None`) or a value near an edge (zero, the current
    /// cap, one above it, the current total) or random below it.
    LowerCaps {
        by_admin: bool,
        other: usize,
        locker: Option<u64>,
        contract: Option<u64>,
    },
    /// A treasury change signed by the admin (`by_admin`) or actor `other`:
    /// `kind` 0 proposes actor `to`'s address (or the current treasury when
    /// `to_current`), 1 executes (with `jump` 1-3 moving the clock to one
    /// second before, on or after the pending change's `executable_at`
    /// first), 2 cancels.
    Treasury {
        by_admin: bool,
        other: usize,
        kind: u64,
        to: usize,
        to_current: bool,
        jump: u64,
    },
    /// `cancel_cap_raise` signed by the admin (`by_admin`) or actor `other`.
    CancelRaise { by_admin: bool, other: usize },
    /// `execute_cap_raise` signed by the admin (`by_admin`) or actor `other`;
    /// with `jump` 1-3, first moves the clock to one second before, on, or
    /// after the pending proposal's `executable_at` (when still ahead).
    ExecuteRaise { by_admin: bool, other: usize, jump: u64 },
    /// `propose_cap_raise` signed by the admin (`by_admin`) or actor `other`.
    ProposeRaise {
        by_admin: bool,
        other: usize,
        locker: u64,
        contract: u64,
    },
    /// `pause` (or, with `unpause`, `unpause`) signed by the admin
    /// (`by_admin`) or actor `other`.
    Pause {
        by_admin: bool,
        other: usize,
        unpause: bool,
    },
    /// `withdraw` of `amount` signed by `signer` from the locker of `target`.
    Withdraw { signer: usize, target: usize, amount: u64 },
    /// `open_match` between `a` and `b`, sent by the settle authority with
    /// both acceptances; `id` picks a fresh, reused or zero match id and
    /// `tamper` (0 = none) spoils the acceptances or the deadline.
    OpenMatch {
        a: usize,
        b: usize,
        stake: u64,
        id: u64,
        tamper: u64,
    },
    /// Ends the `nth` open match with both stakes refunded (directly, as
    /// `void_match`/`refund_expired` will: stories 3.10a, 3.11).
    EndMatch { nth: usize },
    /// `close_locker` signed by `signer` for the locker of `target`.
    /// With `jump` 1 or 2, first moves the clock to the end of that
    /// locker's 5-minute window, or one second past it (when still ahead).
    Close { signer: usize, target: usize, jump: u64 },
    /// Time passes.
    Advance { seconds: i64 },
    /// `settle_match` of the `nth` open match; `pick` 0 names player A, 1
    /// player B, 2 the actor `other` (a player or not).
    /// With `stale`, signed by the server key that is not the current one.
    Settle {
        nth: usize,
        pick: u64,
        other: usize,
        stale: bool,
    },
    /// `set_settle_authority` to server key `to` (0 or 1), signed by the
    /// admin (`by_admin`) or actor `other`.
    SetAuthority { by_admin: bool, other: usize, to: usize },
    /// `refund_expired` of the `nth` open match, sent by `caller` (anyone);
    /// with `jump` 1-3, first moves the clock to one second before, on, or
    /// after that match's expiry (when still ahead), where an off-by-one hides.
    Refund { nth: usize, caller: usize, jump: u64 },
    /// `void_match` of the `nth` open match, signed by the settle authority
    /// (`who` 0), the admin (1) or actor `other` (2); `jump` as in `Refund`.
    /// `collect_fees` signed by the admin (`by_admin`) or actor `other`, to
    /// the treasury or (not `to_treasury`) to actor `other`; `amount` 0 is
    /// zero, 1 all fees, 2 one more, 3 `u64::MAX`, else part of them.
    Collect {
        by_admin: bool,
        other: usize,
        to_treasury: bool,
        amount: u64,
    },
    /// With `pause`, the contract is paused first (the emergency stop),
    /// since a paused contract opens no matches to void otherwise.
    Void {
        nth: usize,
        who: u64,
        other: usize,
        jump: u64,
        pause: bool,
    },
}

/// The transaction fee of a one-signature transaction.
const FEE: u64 = 5_000;
/// The least a plain wallet may hold after paying, unless it is emptied.
const WALLET_MIN: u64 = 890_880;

/// A value at or just past a bound, or anywhere in range.
fn edgy_i64(rng: &mut Rng, low: i64, high: i64) -> i64 {
    match rng.below(8) {
        0 => low,
        1 => high,
        2 => low.saturating_sub(1),
        3 => high.saturating_add(1),
        4 => i64::MIN,
        5 => i64::MAX,
        _ => low.saturating_add(
            i64::try_from(rng.below(u64::try_from(high.saturating_sub(low)).unwrap_or(1))).unwrap_or(0),
        ),
    }
}

fn random_args(rng: &mut Rng) -> InitializeArgs {
    let base = launch_settings();
    let fee_bps = match rng.below(5) {
        0 => 0,
        1 => MAX_FEE_BPS,
        2 => MAX_FEE_BPS.saturating_add(1),
        3 => u16::MAX,
        _ => u16::try_from(rng.below(u64::from(MAX_FEE_BPS) + 1)).unwrap_or(0),
    };
    let cap = |rng: &mut Rng, launch: u64| match rng.below(6) {
        0 => 0,
        1 => u64::MAX,
        2 => rng.below(10 * SOL),
        _ => launch,
    };
    let contract = rng.below(4 * SOL);
    InitializeArgs {
        fee_bps,
        locker_cap: cap(rng, base.locker_cap),
        contract_cap: cap(rng, contract),
        match_expiry_secs: edgy_i64(rng, MIN_MATCH_EXPIRY_SECS, MAX_MATCH_EXPIRY_SECS),
        cluster: u8::try_from(rng.below(5)).unwrap_or(0),
        ..base
    }
}

/// What the spec says the program's state should be.
#[derive(Default)]
struct Model {
    config: Option<InitializeArgs>,
    /// Locker address → (owner, balance).
    lockers: BTreeMap<Pubkey, (Pubkey, u64)>,
    total: u64,
    paused: bool,
    /// Lockers that have stakes in a match (`active_match` ≠ 0).
    in_match: std::collections::BTreeSet<Pubkey>,
    next_match: u64,
    /// When each locker last entered a match (absent = never).
    last_opened: BTreeMap<Pubkey, i64>,
    /// Each locker's last match id (absent = 0; a new locker starts again).
    last_ids: BTreeMap<Pubkey, u64>,
    /// Open matches: id → (locker a, locker b, stake).
    matches: BTreeMap<u64, (Pubkey, Pubkey, u64)>,
    /// Open matches: id → (expires_at, fee_bps copied at opening).
    terms: BTreeMap<u64, (i64, u16)>,
    /// Fees in the vault.
    accrued: u64,
    /// The pending cap raise: `(locker_cap, contract_cap, executable_at)`.
    pending_raise: Option<(u64, u64, i64)>,
    /// The pending treasury change: `(treasury, executable_at)`.
    pending_treasury: Option<(Pubkey, i64)>,
}

fn valid(args: &InitializeArgs) -> bool {
    args.fee_bps <= MAX_FEE_BPS
        && (MIN_MATCH_EXPIRY_SECS..=MAX_MATCH_EXPIRY_SECS).contains(&args.match_expiry_secs)
        && args.cluster <= 2
}

/// The data of every program-owned account, to check a failure changed nothing.
fn snapshot(h: &Harness, addresses: &[Pubkey]) -> Vec<Option<Vec<u8>>> {
    addresses
        .iter()
        .map(|a| {
            h.svm
                .get_account(a)
                .filter(|acc| acc.owner == program_id())
                .map(|acc| acc.data)
        })
        .collect()
}

fn run(seed: u64, steps: u64) -> TestResult {
    let mut rng = Rng(seed.max(1));
    let mut h = Harness::new()?;
    // Actor 0 is the deployer (upgrade authority); the rest are players or attackers.
    let actors: Vec<Keypair> = (0..5).map(|_| h.wallet(100 * SOL)).collect::<Result<_, _>>()?;
    let deployer = actors.first().ok_or("no actors")?.pubkey();
    h.set_upgrade_authority(Some(&deployer))?;
    // Two server keys: the launch one and a spare the admin can rotate to.
    let servers = [settle_authority(), Keypair::new_from_array([8; 32])];
    for server in &servers {
        h.svm
            .airdrop(&server.pubkey(), 1_000 * SOL)
            .map_err(|e| format!("{e:?}"))?;
    }
    let mut watched = vec![config_pda(), fee_vault_pda()];
    for actor in &actors {
        watched.push(locker_pda(&actor.pubkey()));
    }
    for address in &watched {
        h.track(*address);
    }
    let mut model = Model::default();

    for step in 0..steps {
        let actor = |i: usize| actors.get(i).ok_or_else(|| format!("no actor {i}"));
        // The current settle authority among the server keys, and the other one.
        let current = model.config.map(|c| c.settle_authority);
        let settle = servers
            .iter()
            .find(|k| Some(k.pubkey()) == current)
            .or(servers.first())
            .ok_or("no server")?;
        let stale = servers
            .iter()
            .find(|k| k.pubkey() != settle.pubkey())
            .ok_or("no spare server")?;
        let n = actors.len() as u64;
        // Most runs start with a valid setup, so lockers, deposits, matches
        // and closes are reached instead of only setup failures.
        let op = if step == 0 && rng.chance(80) {
            Op::Initialize {
                signer: 0,
                // The admin is an actor, so the admin can sign (void_match).
                args: InitializeArgs {
                    admin: actor(1)?.pubkey(),
                    ..launch_settings()
                },
                forged_program_data: false,
            }
        } else {
            // Operations on a match (settle, refund, void) open one first
            // when none is open, so they act on real matches.
            let roll = rng.below(39);
            let roll = if model.matches.is_empty() && matches!(roll, 13 | 16 | 23..=29) {
                14
            } else {
                roll
            };
            match roll {
                0..=2 => Op::Initialize {
                    signer: usize::try_from(if rng.chance(60) { 0 } else { rng.below(n) }).unwrap_or(0),
                    args: random_args(&mut rng),
                    forged_program_data: rng.chance(10),
                },
                3..=7 => {
                    let signer = usize::try_from(rng.below(n)).unwrap_or(0);
                    Op::CreateLocker {
                        signer,
                        target: if rng.chance(75) {
                            signer
                        } else {
                            usize::try_from(rng.below(n)).unwrap_or(0)
                        },
                        random_address: rng.chance(10),
                    }
                }
                8 => Op::Gift {
                    to: usize::try_from(rng.below(watched.len() as u64)).unwrap_or(0),
                    lamports: WALLET_MIN + rng.below(SOL),
                },
                32 => {
                    let (locker_cap, contract_cap) = model.config.map_or((0, 0), |c| (c.locker_cap, c.contract_cap));
                    let total = model.total;
                    let mut value = |current: u64| {
                        rng.chance(70).then(|| match rng.below(6) {
                            0 => 0,
                            1 => current,
                            2 => current.saturating_add(1),
                            3 => total,
                            _ => rng.below(current.saturating_add(1)),
                        })
                    };
                    let locker = value(locker_cap);
                    let contract = value(contract_cap);
                    Op::LowerCaps {
                        by_admin: rng.chance(85),
                        other: usize::try_from(rng.below(n)).unwrap_or(0),
                        locker,
                        contract,
                    }
                }
                33 => {
                    let (locker_cap, contract_cap) = model.config.map_or((0, 0), |c| (c.locker_cap, c.contract_cap));
                    let mut value = |current: u64| match rng.below(5) {
                        0 => current,
                        1 => current.saturating_sub(1),
                        2 => current.saturating_add(1),
                        3 => u64::MAX,
                        _ => current.saturating_add(rng.below(SOL)),
                    };
                    let locker = value(locker_cap);
                    let contract = value(contract_cap);
                    Op::ProposeRaise {
                        by_admin: rng.chance(85),
                        other: usize::try_from(rng.below(n)).unwrap_or(0),
                        locker,
                        contract,
                    }
                }
                37 | 38 => Op::Treasury {
                    by_admin: rng.chance(85),
                    other: usize::try_from(rng.below(n)).unwrap_or(0),
                    kind: rng.below(3),
                    to: usize::try_from(rng.below(n)).unwrap_or(0),
                    to_current: rng.chance(10),
                    jump: rng.below(4),
                },
                34 => Op::ExecuteRaise {
                    by_admin: rng.chance(85),
                    other: usize::try_from(rng.below(n)).unwrap_or(0),
                    jump: rng.below(4),
                },
                35 => Op::CancelRaise {
                    by_admin: rng.chance(85),
                    other: usize::try_from(rng.below(n)).unwrap_or(0),
                },
                9 => Op::Pause {
                    by_admin: rng.chance(85),
                    other: usize::try_from(rng.below(n)).unwrap_or(0),
                    unpause: rng.chance(60),
                },
                10 | 11 => {
                    let signer = usize::try_from(rng.below(n)).unwrap_or(0);
                    let target = if rng.chance(85) {
                        signer
                    } else {
                        usize::try_from(rng.below(n)).unwrap_or(0)
                    };
                    let held = model
                        .lockers
                        .get(&locker_pda(&actor(target)?.pubkey()))
                        .map_or(0, |l| l.1);
                    let amount = match rng.below(6) {
                        0 => 0,
                        1 => held,
                        2 => held.saturating_add(1),
                        3 => u64::MAX,
                        _ => rng.below(held.saturating_add(1)),
                    };
                    Op::Withdraw { signer, target, amount }
                }
                16 | 23 | 24 | 25 => Op::Settle {
                    nth: usize::try_from(rng.below(model.matches.len().max(1) as u64)).unwrap_or(0),
                    pick: if rng.chance(85) { rng.below(2) } else { 2 },
                    other: usize::try_from(rng.below(n)).unwrap_or(0),
                    stale: rng.chance(10),
                },
                36 => Op::SetAuthority {
                    by_admin: rng.chance(85),
                    other: usize::try_from(rng.below(n)).unwrap_or(0),
                    to: usize::try_from(rng.below(2)).unwrap_or(0),
                },
                13 | 26 | 27 => Op::Refund {
                    nth: usize::try_from(rng.below(model.matches.len().max(1) as u64)).unwrap_or(0),
                    caller: usize::try_from(rng.below(n)).unwrap_or(0),
                    jump: rng.below(4),
                },
                30 | 31 => Op::Collect {
                    by_admin: rng.chance(80),
                    other: usize::try_from(rng.below(n)).unwrap_or(0),
                    to_treasury: rng.chance(80),
                    amount: match rng.below(6) {
                        0 => 0,
                        1 => model.accrued,
                        2 => model.accrued.saturating_add(1),
                        3 => u64::MAX,
                        _ => 1 + rng.below(model.accrued.max(1)),
                    },
                },
                28 | 29 => Op::Void {
                    nth: usize::try_from(rng.below(model.matches.len().max(1) as u64)).unwrap_or(0),
                    who: rng.below(4),
                    other: usize::try_from(rng.below(n)).unwrap_or(0),
                    jump: rng.below(4),
                    pause: rng.chance(50),
                },
                15 => Op::EndMatch {
                    nth: usize::try_from(rng.below(model.matches.len().max(1) as u64)).unwrap_or(0),
                },
                17 | 18 => Op::Close {
                    signer: usize::try_from(rng.below(n)).unwrap_or(0),
                    target: if rng.chance(85) {
                        usize::MAX
                    } else {
                        usize::try_from(rng.below(n)).unwrap_or(0)
                    },
                    jump: rng.below(3),
                },
                19 | 20 => {
                    // Often straight to an edge where off-by-ones hide: one
                    // second before, on, or after a match's expiry (settle
                    // stops, refunds start), or on / just past the end of a
                    // locker's 5-minute window (closing allowed).
                    let pick = |rng: &mut Rng, edges: &[i64]| {
                        usize::try_from(rng.below(edges.len() as u64))
                            .ok()
                            .and_then(|i| edges.get(i).copied())
                    };
                    let expiries: Vec<i64> = model.terms.values().map(|(expires_at, _)| *expires_at).collect();
                    let windows: Vec<i64> = model.last_opened.values().map(|t| t + MAX_ACCEPT_WINDOW_SECS).collect();
                    let now = h.now();
                    let seconds = match rng.below(6) {
                        0 | 1 => match pick(&mut rng, &expiries) {
                            Some(edge) if edge > now => edge - now + i64::try_from(rng.below(3)).unwrap_or(0) - 1,
                            _ => 1,
                        },
                        2 | 3 => match pick(&mut rng, &windows) {
                            Some(edge) if edge >= now => edge - now + i64::from(rng.chance(50)),
                            _ => 1,
                        },
                        4 => 1,
                        _ => i64::try_from(rng.below(400)).unwrap_or(0),
                    };
                    Op::Advance { seconds }
                }
                14 | 21 | 22 => {
                    let mut return_op: Option<Op> = None;
                    // Two players whose lockers hold something and aren't in a
                    // match, so matches actually open (random pairs rarely fit).
                    let free: Vec<(usize, u64)> = actors
                        .iter()
                        .enumerate()
                        .filter_map(|(i, k)| {
                            let address = locker_pda(&k.pubkey());
                            let balance = model.lockers.get(&address).map_or(0, |l| l.1);
                            (balance > 0 && !model.in_match.contains(&address)).then_some((i, balance))
                        })
                        .collect();
                    let pick = |rng: &mut Rng| {
                        usize::try_from(rng.below(free.len() as u64))
                            .ok()
                            .and_then(|i| free.get(i).copied())
                    };
                    // Not two funded players yet: work towards it (create or
                    // fund a locker), so runs reach matches, settlements and
                    // expiries instead of stalling at setup.
                    if free.len() < 2 && !model.paused {
                        let has = |i: &usize| {
                            actors
                                .get(*i)
                                .is_some_and(|k| model.lockers.contains_key(&locker_pda(&k.pubkey())))
                        };
                        let empty = (0..actors.len()).find(|i| {
                            has(i)
                                && actors.get(*i).is_some_and(|k| {
                                    let l = locker_pda(&k.pubkey());
                                    model.lockers.get(&l).is_some_and(|e| e.1 == 0) && !model.in_match.contains(&l)
                                })
                        });
                        let without = (0..actors.len()).find(|i| !has(i));
                        let room = model.config.map_or(0, |c| {
                            c.locker_cap
                                .min(c.contract_cap.saturating_sub(model.total))
                                .min(SOL / 2)
                        });
                        match (empty, without) {
                            (Some(i), _) if room > 0 => {
                                return_op = Some(Op::Deposit {
                                    signer: i,
                                    target: i,
                                    amount: 1 + rng.below(room),
                                })
                            }
                            (_, Some(i)) => {
                                return_op = Some(Op::CreateLocker {
                                    signer: i,
                                    target: i,
                                    random_address: false,
                                })
                            }
                            _ => {}
                        }
                    }
                    let second = |rng: &mut Rng, first: Option<(usize, u64)>| {
                        // Usually a different player than the first.
                        let others: Vec<(usize, u64)> = free
                            .iter()
                            .copied()
                            .filter(|p| Some(p.0) != first.map(|f| f.0) || rng.chance(5))
                            .collect();
                        usize::try_from(rng.below(others.len() as u64))
                            .ok()
                            .and_then(|i| others.get(i).copied())
                    };
                    let first = pick(&mut rng);
                    let second = second(&mut rng, first);
                    if let Some(op) = return_op.take() {
                        op
                    } else {
                        match (first, second) {
                            (Some((a, ba)), Some((b, bb))) => Op::OpenMatch {
                                a,
                                b,
                                stake: if rng.chance(10) {
                                    ba.min(bb).saturating_add(1)
                                } else {
                                    1 + rng.below(ba.min(bb))
                                },
                                id: rng.below(9),
                                tamper: if rng.chance(70) { 0 } else { 1 + rng.below(5) },
                            },
                            _ => Op::Advance { seconds: 1 },
                        }
                    }
                }
                _ => {
                    // Mostly a wallet that already has a locker, so balances build up.
                    let owners: Vec<usize> = (0..actors.len())
                        .filter(|i| {
                            actors
                                .get(*i)
                                .is_some_and(|k| model.lockers.contains_key(&locker_pda(&k.pubkey())))
                        })
                        .collect();
                    let signer = match usize::try_from(rng.below(owners.len() as u64))
                        .ok()
                        .and_then(|i| owners.get(i))
                    {
                        Some(owner) if rng.chance(80) => *owner,
                        _ => usize::try_from(rng.below(n)).unwrap_or(0),
                    };
                    let target = if rng.chance(85) {
                        signer
                    } else {
                        usize::try_from(rng.below(n)).unwrap_or(0)
                    };
                    let held = model
                        .lockers
                        .get(&locker_pda(&actor(target)?.pubkey()))
                        .map_or(0, |l| l.1);
                    let room = model.config.map_or(0, |c| c.locker_cap.saturating_sub(held));
                    let contract_room = model.config.map_or(0, |c| c.contract_cap.saturating_sub(model.total));
                    // Half valid amounts, half edge cases (zero, the room left under
                    // each cap and one past it, the maximum).
                    let amount = match rng.below(12) {
                        0 => 0,
                        1 => room,
                        2 => room.saturating_add(1),
                        3 => contract_room,
                        4 => contract_room.saturating_add(1),
                        5 => u64::MAX,
                        _ => 1 + rng.below(SOL),
                    };
                    Op::Deposit { signer, target, amount }
                }
            }
        };
        let before = snapshot(&h, &watched);
        let context = || format!("seed {seed}, step {step}, {op:?}");

        match &op {
            Op::Initialize {
                signer,
                args,
                forged_program_data,
            } => {
                let signer = actor(*signer)?;
                let mut ix = initialize_ix(signer.pubkey(), *args);
                if *forged_program_data {
                    // Another account holding a copy of the real program data.
                    let fake = Pubkey::new_unique();
                    let real = h.svm.get_account(&program_data_address()).ok_or("no program data")?;
                    h.svm.set_account(fake, real).map_err(|e| format!("{e:?}"))?;
                    if let Some(meta) = ix.accounts.get_mut(4) {
                        meta.pubkey = fake;
                    }
                }
                let expected =
                    model.config.is_none() && signer.pubkey() == deployer && !forged_program_data && valid(args);
                let outcome = h.send(&[ix], &[signer]);
                if outcome.is_ok() != expected {
                    return Err(format!("{}: expected success {expected}, got {outcome:?}", context()));
                }
                if expected {
                    model.config = Some(*args);
                }
            }
            Op::CreateLocker {
                signer,
                target,
                random_address,
            } => {
                let signer = actor(*signer)?;
                let target = actor(*target)?.pubkey();
                let address = if *random_address {
                    Pubkey::new_unique()
                } else {
                    locker_pda(&target)
                };
                let expected = model.config.is_some()
                    && !random_address
                    && target == signer.pubkey()
                    && !model.lockers.contains_key(&address);
                let outcome = h.send(&[create_locker_ix(signer.pubkey(), address)], &[signer]);
                if outcome.is_ok() != expected {
                    return Err(format!("{}: expected success {expected}, got {outcome:?}", context()));
                }
                if expected {
                    model.lockers.insert(address, (signer.pubkey(), 0));
                }
            }
            Op::Deposit { signer, target, amount } => {
                let signer = actor(*signer)?;
                let address = locker_pda(&actor(*target)?.pubkey());
                let wallet = h.svm.get_balance(&signer.pubkey()).unwrap_or(0);
                // What the wallet keeps after the fee and the deposit: zero or
                // at least the minimum, or the transfer is refused.
                let wallet_ok = wallet
                    .checked_sub(FEE)
                    .and_then(|w| w.checked_sub(*amount))
                    .is_some_and(|left| left == 0 || left >= WALLET_MIN);
                let locker = model.lockers.get(&address).copied();
                let expected = match (model.config, locker) {
                    (Some(config), Some((owner, balance))) => {
                        owner == signer.pubkey()
                            && !model.paused
                            && *amount > 0
                            && balance.checked_add(*amount).is_some_and(|b| b <= config.locker_cap)
                            && model
                                .total
                                .checked_add(*amount)
                                .is_some_and(|t| t <= config.contract_cap)
                            && wallet_ok
                    }
                    _ => false,
                };
                let outcome = h.send(&[deposit_ix(signer.pubkey(), address, *amount)], &[signer]);
                if outcome.is_ok() != expected {
                    return Err(format!("{}: expected success {expected}, got {outcome:?}", context()));
                }
                if let (true, Some((owner, balance))) = (expected, locker) {
                    model.lockers.insert(address, (owner, balance + amount));
                    model.total += amount;
                }
            }
            Op::Withdraw { signer, target, amount } => {
                let signer = actor(*signer)?;
                let address = locker_pda(&actor(*target)?.pubkey());
                let locker = model.lockers.get(&address).copied();
                // Never blocked by the pause flag or the caps (guarantee G2).
                let expected = model.config.is_some()
                    && locker
                        .is_some_and(|(owner, balance)| owner == signer.pubkey() && *amount > 0 && *amount <= balance);
                let outcome = h.send(&[withdraw_ix(signer.pubkey(), address, *amount)], &[signer]);
                if outcome.is_ok() != expected {
                    return Err(format!("{}: expected success {expected}, got {outcome:?}", context()));
                }
                if let (true, Some((owner, balance))) = (expected, locker) {
                    model.lockers.insert(address, (owner, balance - amount));
                    model.total -= amount;
                }
            }
            Op::OpenMatch {
                a,
                b,
                stake,
                id,
                tamper,
            } => {
                let (ka, kb) = (actor(*a)?, actor(*b)?);
                let (la, lb) = (locker_pda(&ka.pubkey()), locker_pda(&kb.pubkey()));
                // Fresh ids mostly; the latest id again often, since replaying
                // an id after its match ended is the case that matters.
                let match_id = match id {
                    0..=4 => model.next_match + 1,
                    5..=7 => model.next_match,
                    _ => 0,
                };
                let now = h.now();
                let mut args = match_terms(match_id, ka.pubkey(), kb.pubkey(), *stake, now);
                match tamper {
                    3 => args.accept_by = now - 1,
                    4 => args.accept_by = now + MAX_ACCEPT_WINDOW_SECS + 1,
                    _ => {}
                }
                let cluster = model.config.map_or(2, |c| c.cluster);
                let text = |o: &flickball::instructions::OpenMatchArgs| {
                    flickball::instructions::acceptance_message(&program_id(), cluster, o)
                        .map(String::into_bytes)
                        .unwrap_or_default()
                };
                let message = text(&args);
                // Tampering: the wrong player signs for B, B signs other
                // terms, or B's signature is missing.
                let b_signs = match tamper {
                    1 => signed(actor((*b + 1) % actors.len())?, &message),
                    2 => signed(
                        kb,
                        &text(&OpenMatchArgs {
                            stake: stake.saturating_add(1),
                            ..args
                        }),
                    ),
                    _ => signed(kb, &message),
                };
                let mut pairs = vec![signed(ka, &message), b_signs];
                if *tamper == 5 {
                    pairs.pop();
                }
                let ixs = vec![ed25519_ix(&pairs, &message), open_match_ix(settle.pubkey(), args)];
                let fits = |l: &Pubkey| {
                    model.lockers.get(l).is_some_and(|(_, balance)| balance >= stake)
                        && !model.in_match.contains(l)
                        && match_id > model.last_ids.get(l).copied().unwrap_or(0)
                };
                let expected = model.config.is_some_and(|c| c.settle_authority == settle.pubkey())
                    && !model.paused
                    && ka.pubkey() != kb.pubkey()
                    && *stake > 0
                    && match_id > 0
                    && *tamper == 0
                    && !model.matches.contains_key(&match_id)
                    && fits(&la)
                    && fits(&lb);
                let address = match_pda(match_id);
                if !watched.contains(&address) {
                    watched.push(address);
                    h.track(address);
                }
                let outcome = h.send(&ixs, &[settle]);
                if outcome.is_ok() != expected {
                    return Err(format!("{}: expected success {expected}, got {outcome:?}", context()));
                }
                if expected {
                    model.next_match = model.next_match.max(match_id);
                    for l in [la, lb] {
                        if let Some(entry) = model.lockers.get_mut(&l) {
                            entry.1 -= stake;
                        }
                        model.in_match.insert(l);
                        model.last_opened.insert(l, now);
                        model.last_ids.insert(l, match_id);
                    }
                    model.matches.insert(match_id, (la, lb, *stake));
                    let config = model.config.unwrap_or_else(launch_settings);
                    model
                        .terms
                        .insert(match_id, (now + config.match_expiry_secs, config.fee_bps));
                }
            }
            Op::EndMatch { nth } => {
                if let Some((&id, &(la, lb, stake))) = model.matches.iter().nth(*nth) {
                    h.end_match(id)?;
                    model.matches.remove(&id);
                    model.terms.remove(&id);
                    for l in [la, lb] {
                        if let Some(entry) = model.lockers.get_mut(&l) {
                            entry.1 += stake;
                        }
                        model.in_match.remove(&l);
                    }
                }
            }
            Op::Close { signer, target, jump } => {
                let signer = actor(*signer)?;
                let owner = if *target == usize::MAX {
                    signer.pubkey()
                } else {
                    actor(*target)?.pubkey()
                };
                let address = locker_pda(&owner);
                if let Some(opened) = model.last_opened.get(&address) {
                    let edge = opened + MAX_ACCEPT_WINDOW_SECS + i64::try_from(*jump).unwrap_or(0) - 1;
                    if *jump > 0 && edge > h.now() {
                        h.advance(edge - h.now());
                    }
                }
                let locker = model.lockers.get(&address).copied();
                let free = model
                    .last_opened
                    .get(&address)
                    .is_none_or(|t| h.now() > t + MAX_ACCEPT_WINDOW_SECS);
                let expected = model.config.is_some()
                    && locker.is_some_and(|(o, _)| o == signer.pubkey())
                    && !model.in_match.contains(&address)
                    && free;
                let outcome = h.send(&[close_locker_ix(signer.pubkey(), address)], &[signer]);
                if outcome.is_ok() != expected {
                    return Err(format!("{}: expected success {expected}, got {outcome:?}", context()));
                }
                if let (true, Some((_, balance))) = (expected, locker) {
                    model.lockers.remove(&address);
                    model.last_opened.remove(&address);
                    model.last_ids.remove(&address);
                    model.total -= balance;
                }
            }
            Op::Advance { seconds } => h.advance(*seconds),
            Op::Refund { nth, caller, jump } => {
                if let Some((&id, &(la, lb, stake))) = model.matches.iter().nth(*nth) {
                    let (expires_at, _) = model.terms.get(&id).copied().ok_or("match without terms")?;
                    let target = expires_at + i64::try_from(*jump).unwrap_or(0) - 2;
                    if *jump > 0 && target > h.now() {
                        h.advance(target - h.now());
                    }
                    let game: flickball::state::Match = h.read(&match_pda(id))?;
                    let caller = actor(*caller)?;
                    let outcome = h.send(&[refund_expired_ix(id, &game)], &[caller]);
                    let expected = h.now() >= expires_at;
                    if outcome.is_ok() != expected {
                        return Err(format!("{}: expected success {expected}, got {outcome:?}", context()));
                    }
                    if expected {
                        for l in [la, lb] {
                            if let Some(entry) = model.lockers.get_mut(&l) {
                                entry.1 += stake;
                            }
                            model.in_match.remove(&l);
                        }
                        model.matches.remove(&id);
                        model.terms.remove(&id);
                    }
                }
            }
            Op::Collect {
                by_admin,
                other,
                to_treasury,
                amount,
            } => {
                if let Some(config) = model.config {
                    let admin = match actors.iter().find(|k| k.pubkey() == config.admin) {
                        Some(k) => k,
                        None => actor(1)?,
                    };
                    let signer = if *by_admin { admin } else { actor(*other)? };
                    let target = if *to_treasury {
                        config.treasury
                    } else {
                        actor(*other)?.pubkey()
                    };
                    // A real treasury is an existing wallet; an empty address
                    // would refuse amounts below its rent-exempt minimum.
                    if h.svm.get_balance(&target).unwrap_or(0) == 0 {
                        h.svm
                            .airdrop(&target, SOL)
                            .map_err(|e| format!("{}: {e:?}", context()))?;
                    }
                    let before = h.svm.get_balance(&target).unwrap_or(0);
                    let outcome = h.send(&[collect_fees_ix(signer.pubkey(), target, *amount)], &[signer]);
                    let expected = signer.pubkey() == config.admin
                        && target == config.treasury
                        && *amount > 0
                        && *amount <= model.accrued;
                    if outcome.is_ok() != expected {
                        return Err(format!("{}: expected success {expected}, got {outcome:?}", context()));
                    }
                    if expected {
                        model.accrued -= amount;
                        // The treasury gets exactly the amount (the admin pays the fee).
                        let after = h.svm.get_balance(&target).unwrap_or(0);
                        let paid = if target == signer.pubkey() { 5_000 } else { 0 };
                        if after + paid != before + amount {
                            return Err(format!(
                                "{}: treasury got {} instead of {amount}",
                                context(),
                                after + paid - before
                            ));
                        }
                    }
                }
            }
            Op::Void {
                nth,
                who,
                other,
                jump,
                pause,
            } => {
                if let Some((&id, &(la, lb, stake))) = model.matches.iter().nth(*nth) {
                    if *pause {
                        h.edit::<Config>(&config_pda(), |c| c.paused = true)?;
                        model.paused = true;
                    }
                    let (expires_at, _) = model.terms.get(&id).copied().ok_or("match without terms")?;
                    let target = expires_at + i64::try_from(*jump).unwrap_or(0) - 2;
                    if *jump > 0 && target > h.now() {
                        h.advance(target - h.now());
                    }
                    let config = model.config.ok_or("match without config")?;
                    let admin = match actors.iter().find(|k| k.pubkey() == config.admin) {
                        Some(k) => k,
                        None => actor(1)?,
                    };
                    let signer = match who {
                        0 => settle,
                        3 => stale,
                        1 => admin,
                        _ => actor(*other)?,
                    };
                    let game: flickball::state::Match = h.read(&match_pda(id))?;
                    let outcome = h.send(&[void_match_ix(signer.pubkey(), id, &game)], &[signer]);
                    let allowed =
                        signer.pubkey() == config.settle_authority || (model.paused && signer.pubkey() == config.admin);
                    let expected = allowed && h.now() < expires_at;
                    if outcome.is_ok() != expected {
                        return Err(format!("{}: expected success {expected}, got {outcome:?}", context()));
                    }
                    if expected {
                        for l in [la, lb] {
                            if let Some(entry) = model.lockers.get_mut(&l) {
                                entry.1 += stake;
                            }
                            model.in_match.remove(&l);
                        }
                        model.matches.remove(&id);
                        model.terms.remove(&id);
                    }
                }
            }
            Op::SetAuthority { by_admin, other, to } => {
                if let Some(config) = model.config {
                    let admin = match actors.iter().find(|k| k.pubkey() == config.admin) {
                        Some(k) => k,
                        None => actor(1)?,
                    };
                    let signer = if *by_admin { admin } else { actor(*other)? };
                    let new = servers.get(*to).ok_or("no server")?.pubkey();
                    let outcome = h.send(&[set_settle_authority_ix(signer.pubkey(), new)], &[signer]);
                    let expected = signer.pubkey() == config.admin && new != config.settle_authority;
                    if outcome.is_ok() != expected {
                        return Err(format!("{}: expected success {expected}, got {outcome:?}", context()));
                    }
                    if let (true, Some(cfg)) = (expected, model.config.as_mut()) {
                        cfg.settle_authority = new;
                    }
                }
            }
            Op::Settle {
                nth,
                pick,
                other,
                stale: use_stale,
            } => {
                if let Some((&id, &(la, lb, stake))) = model.matches.iter().nth(*nth) {
                    let (expires_at, fee_bps) = model.terms.get(&id).copied().ok_or("match without terms")?;
                    let owner = |l: &Pubkey| model.lockers.get(l).map(|e| e.0).ok_or("locker of a match missing");
                    let winner = match pick {
                        0 => owner(&la)?,
                        1 => owner(&lb)?,
                        _ => actor(*other)?.pubkey(),
                    };
                    let game: flickball::state::Match = h.read(&match_pda(id))?;
                    let signer = if *use_stale { stale } else { settle };
                    let outcome = h.send(&[settle_match_ix(signer.pubkey(), id, &game, winner)], &[signer]);
                    let winner_locker = locker_pda(&winner);
                    let expected = !*use_stale
                        && model.config.is_some_and(|c| c.settle_authority == signer.pubkey())
                        && h.now() < expires_at
                        && (winner_locker == la || winner_locker == lb);
                    if outcome.is_ok() != expected {
                        return Err(format!("{}: expected success {expected}, got {outcome:?}", context()));
                    }
                    if expected {
                        let (prize, fee) =
                            flickball::instructions::split_pot(stake, fee_bps).map_err(|e| e.to_string())?;
                        if let Some(entry) = model.lockers.get_mut(&winner_locker) {
                            entry.1 += prize;
                        }
                        for l in [la, lb] {
                            model.in_match.remove(&l);
                        }
                        model.matches.remove(&id);
                        model.terms.remove(&id);
                        model.total -= fee;
                        model.accrued += fee;
                    }
                }
            }
            Op::Treasury {
                by_admin,
                other,
                kind,
                to,
                to_current,
                jump,
            } => {
                if let Some(config) = model.config {
                    if let (1, Some((_, executable_at))) = (*kind, model.pending_treasury) {
                        let target = executable_at + i64::try_from(*jump).unwrap_or(0) - 2;
                        if *jump > 0 && target > h.now() {
                            h.advance(target - h.now());
                        }
                    }
                    let admin = match actors.iter().find(|k| k.pubkey() == config.admin) {
                        Some(k) => k,
                        None => actor(1)?,
                    };
                    let signer = if *by_admin { admin } else { actor(*other)? };
                    let is_admin = signer.pubkey() == config.admin;
                    let new = if *to_current {
                        config.treasury
                    } else {
                        actor(*to)?.pubkey()
                    };
                    let (ix, expected) = match kind {
                        0 => (
                            propose_treasury_change_ix(signer.pubkey(), new),
                            is_admin && model.pending_treasury.is_none() && new != config.treasury,
                        ),
                        1 => (
                            execute_treasury_change_ix(signer.pubkey()),
                            is_admin && model.pending_treasury.is_some_and(|p| h.now() >= p.1),
                        ),
                        _ => (
                            cancel_treasury_change_ix(signer.pubkey()),
                            is_admin && model.pending_treasury.is_some(),
                        ),
                    };
                    let outcome = h.send(&[ix], &[signer]);
                    if outcome.is_ok() != expected {
                        return Err(format!("{}: expected success {expected}, got {outcome:?}", context()));
                    }
                    if expected {
                        match kind {
                            0 => model.pending_treasury = Some((new, h.now() + CAP_RAISE_DELAY_SECS)),
                            1 => {
                                if let (Some((treasury, _)), Some(cfg)) =
                                    (model.pending_treasury.take(), model.config.as_mut())
                                {
                                    cfg.treasury = treasury;
                                }
                            }
                            _ => model.pending_treasury = None,
                        }
                    }
                }
            }
            Op::CancelRaise { by_admin, other } => {
                if let Some(config) = model.config {
                    let admin = match actors.iter().find(|k| k.pubkey() == config.admin) {
                        Some(k) => k,
                        None => actor(1)?,
                    };
                    let signer = if *by_admin { admin } else { actor(*other)? };
                    let outcome = h.send(&[cancel_cap_raise_ix(signer.pubkey())], &[signer]);
                    let expected = signer.pubkey() == config.admin && model.pending_raise.is_some();
                    if outcome.is_ok() != expected {
                        return Err(format!("{}: expected success {expected}, got {outcome:?}", context()));
                    }
                    if expected {
                        model.pending_raise = None;
                    }
                }
            }
            Op::ExecuteRaise { by_admin, other, jump } => {
                if let Some(config) = model.config {
                    if let Some((_, _, executable_at)) = model.pending_raise {
                        let target = executable_at + i64::try_from(*jump).unwrap_or(0) - 2;
                        if *jump > 0 && target > h.now() {
                            h.advance(target - h.now());
                        }
                    }
                    let admin = match actors.iter().find(|k| k.pubkey() == config.admin) {
                        Some(k) => k,
                        None => actor(1)?,
                    };
                    let signer = if *by_admin { admin } else { actor(*other)? };
                    let outcome = h.send(&[execute_cap_raise_ix(signer.pubkey())], &[signer]);
                    let raise = model.pending_raise.filter(|r| h.now() >= r.2);
                    let expected = signer.pubkey() == config.admin && raise.is_some();
                    if outcome.is_ok() != expected {
                        return Err(format!("{}: expected success {expected}, got {outcome:?}", context()));
                    }
                    if let (true, Some((locker, contract, _))) = (expected, raise) {
                        if let Some(cfg) = model.config.as_mut() {
                            cfg.locker_cap = locker;
                            cfg.contract_cap = contract;
                        }
                        model.pending_raise = None;
                    }
                }
            }
            Op::ProposeRaise {
                by_admin,
                other,
                locker,
                contract,
            } => {
                if let Some(config) = model.config {
                    let admin = match actors.iter().find(|k| k.pubkey() == config.admin) {
                        Some(k) => k,
                        None => actor(1)?,
                    };
                    let signer = if *by_admin { admin } else { actor(*other)? };
                    let outcome = h.send(&[propose_cap_raise_ix(signer.pubkey(), *locker, *contract)], &[signer]);
                    let expected = signer.pubkey() == config.admin
                        && model.pending_raise.is_none()
                        && *locker >= config.locker_cap
                        && *contract >= config.contract_cap
                        && (*locker > config.locker_cap || *contract > config.contract_cap);
                    if outcome.is_ok() != expected {
                        return Err(format!("{}: expected success {expected}, got {outcome:?}", context()));
                    }
                    if expected {
                        model.pending_raise = Some((*locker, *contract, h.now() + CAP_RAISE_DELAY_SECS));
                    }
                }
            }
            Op::LowerCaps {
                by_admin,
                other,
                locker,
                contract,
            } => {
                if let Some(config) = model.config {
                    let admin = match actors.iter().find(|k| k.pubkey() == config.admin) {
                        Some(k) => k,
                        None => actor(1)?,
                    };
                    let signer = if *by_admin { admin } else { actor(*other)? };
                    let outcome = h.send(&[lower_caps_ix(signer.pubkey(), *locker, *contract)], &[signer]);
                    let expected = signer.pubkey() == config.admin
                        && (locker.is_some() || contract.is_some())
                        && locker.is_none_or(|v| v <= config.locker_cap)
                        && contract.is_none_or(|v| v <= config.contract_cap);
                    if outcome.is_ok() != expected {
                        return Err(format!("{}: expected success {expected}, got {outcome:?}", context()));
                    }
                    if expected {
                        if let Some(cfg) = model.config.as_mut() {
                            cfg.locker_cap = locker.unwrap_or(cfg.locker_cap);
                            cfg.contract_cap = contract.unwrap_or(cfg.contract_cap);
                        }
                    }
                }
            }
            Op::Pause {
                by_admin,
                other,
                unpause,
            } => {
                if let Some(config) = model.config {
                    let admin = match actors.iter().find(|k| k.pubkey() == config.admin) {
                        Some(k) => k,
                        None => actor(1)?,
                    };
                    let signer = if *by_admin { admin } else { actor(*other)? };
                    let ix = if *unpause {
                        unpause_ix(signer.pubkey())
                    } else {
                        pause_ix(signer.pubkey())
                    };
                    let outcome = h.send(&[ix], &[signer]);
                    // Succeeds only for the admin, and only if it changes the flag.
                    let expected = signer.pubkey() == config.admin && model.paused == *unpause;
                    if outcome.is_ok() != expected {
                        return Err(format!("{}: expected success {expected}, got {outcome:?}", context()));
                    }
                    if expected {
                        model.paused = !*unpause;
                    }
                }
            }
            Op::Gift { to, lamports } => {
                let address = *watched.get(*to).ok_or("no address")?;
                h.svm
                    .airdrop(&address, *lamports)
                    .map_err(|e| format!("{}: {e:?}", context()))?;
            }
        }

        // Invariants of the spec, and the state the model expects.
        h.check_invariants().map_err(|e| format!("{}: {e}", context()))?;
        match (
            &model.config,
            h.svm.get_account(&config_pda()).filter(|a| a.owner == program_id()),
        ) {
            (Some(args), Some(_)) => {
                let config: Config = h.read(&config_pda())?;
                let stored = (
                    config.admin,
                    config.treasury,
                    config.fee_bps,
                    config.locker_cap,
                    config.contract_cap,
                    config.match_expiry_secs,
                    config.cluster,
                );
                let wanted = (
                    args.admin,
                    args.treasury,
                    args.fee_bps,
                    args.locker_cap,
                    args.contract_cap,
                    args.match_expiry_secs,
                    args.cluster,
                );
                let accrued = h.read::<FeeVault>(&fee_vault_pda())?.accrued;
                if stored != wanted
                    || config.total_user_funds != model.total
                    || config.paused != model.paused
                    || accrued != model.accrued
                    || config
                        .pending_raise
                        .map(|r| (r.locker_cap, r.contract_cap, r.executable_at))
                        != model.pending_raise
                    || config.pending_treasury.map(|p| (p.treasury, p.executable_at)) != model.pending_treasury
                {
                    return Err(format!("{}: Config {stored:?} differs from {wanted:?}", context()));
                }
            }
            (None, None) => {}
            (wanted, _) => {
                return Err(format!(
                    "{}: Config exists differs from model {}",
                    context(),
                    wanted.is_some()
                ))
            }
        }
        for actor in &actors {
            let address = locker_pda(&actor.pubkey());
            let exists = h.svm.get_account(&address).is_some_and(|a| a.owner == program_id());
            match model.lockers.get(&address) {
                Some((owner, balance)) if exists => {
                    let locker: Locker = h.read(&address)?;
                    if locker.owner != *owner || locker.balance != *balance {
                        return Err(format!("{}: locker {address} is {locker:?}", context()));
                    }
                }
                None if !exists => {}
                _ => {
                    return Err(format!(
                        "{}: locker {address} exists {exists}, model differs",
                        context()
                    ))
                }
            }
        }
        // Program accounts change only by a successful instruction (gifts
        // change lamports, never data).
        let after = snapshot(&h, &watched);
        if matches!(op, Op::Gift { .. }) && after != before {
            return Err(format!("{}: a gift changed program data", context()));
        }
    }
    Ok(())
}

#[test]
fn random_instruction_sequences_keep_the_spec() -> TestResult {
    let runs = env("FUZZ_RUNS", 64);
    let steps = env("FUZZ_STEPS", 60);
    if let Ok(replay) = std::env::var("FUZZ_REPLAY") {
        return run(replay.parse().map_err(|e| format!("FUZZ_REPLAY: {e}"))?, steps);
    }
    let seed = env("FUZZ_SEED", 0x5EED_F11C_BA11);
    let mut seeds = Rng(seed);
    let seconds = env("FUZZ_SECONDS", 0);
    if seconds == 0 {
        for _ in 0..runs {
            run(seeds.next(), steps)?;
        }
        return Ok(());
    }
    // Time-boxed campaign: as many sequences as fit, with progress lines so a
    // long run shows it is alive (run with --nocapture).
    let start = std::time::Instant::now();
    let mut done: u64 = 0;
    while start.elapsed().as_secs() < seconds {
        run(seeds.next(), steps)?;
        done += 1;
        if done.is_multiple_of(1_000) {
            println!("fuzz: {done} sequences, {} s, seed {seed}", start.elapsed().as_secs());
        }
    }
    println!(
        "fuzz: finished {done} sequences of {steps} steps in {} s, seed {seed}, no failures",
        start.elapsed().as_secs()
    );
    Ok(())
}
