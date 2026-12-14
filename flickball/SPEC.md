# FlickBall locker program: specification

> Story 3.1 · Version 1.1 · **approved 2026-12-11**; 1.1 (2026-12-14): both acceptances in one Ed25519 instruction (§5.5), so `open_match` fits Solana's transaction size limit
>
> This document is the source of truth for the program (manifest §5.2). Every contract pull request names the section it implements and the invariants it touches; if behaviour changes, this document changes in the same pull request.

## 1. Purpose and scope

One Solana program (Rust + Anchor) that holds players' SOL in **lockers**, locks both stakes while a staked match is played, and pays the result. It is **non-custodial**: nobody but a locker's owner can take SOL out of it, except through the match rules both players signed.

The program does **not** know the game. Physics, rules, the winner, prices in USD, bans and daily limits live on the game server. The program trusts the server's **settle authority** only to name one of the two players as winner of a match both of them accepted, and only before the match expires; everything else is enforced on-chain.

Out of scope: tokens other than SOL, more than two players per match. There are no draws: the game rules always produce a winner well before expiry (Q5, story 2.20); a match the server cannot finish is refunded.

## 2. Guarantees

The program must make these true whatever any key holder does (except upgrading the program, see §9):

| # | Guarantee | Enforced by |
|---|---|---|
| G1 | No instruction lets the admin or the server take user funds. The operator only receives match fees, and only to the treasury address. | §5, invariants I4–I6 |
| G2 | Pausing (the emergency stop) blocks only new matches and new deposits. Withdrawals, closing a locker, settling played matches and refunds always work. | §5.10 |
| G3 | Every locked stake either goes to the match's winner (minus the fee) or back to its player. After expiry, **anyone** can return it. | §5.8, §5.9 |
| G4 | A locker's owner can withdraw and close their locker with only their wallet, a block explorer and the published IDL, without the website or the server. | §5.3, §5.4 |
| G5 | Only deposits are capped. Winnings may take a locker above the cap; withdrawals are never limited. | §5.2 |
| G6 | Lowering caps is immediate; raising them is public and takes effect only after 7 days. | §5.11–§5.14 |
| G7 | Not a single lamport is created or lost: every movement is checked integer arithmetic with an exact split. | invariants I1–I3, I8 |

## 3. Roles

| Role | Who holds it | Can |
|---|---|---|
| **Player** | Any wallet | Create, fund, withdraw from and close **their own** locker; accept matches by signing a message (off-chain) |
| **Settle authority** | The game server's key, held in AWS KMS (story 3.22) | Submit `open_match` with both players' signatures, `settle_match` before expiry, `void_match`; pays match rent |
| **Admin** | A Squads multisig on mainnet (a plain key on devnet) | `initialize` (once), `collect_fees`, `pause`, `unpause`, `void_match` while paused, `lower_caps`, the cap-raise and treasury-change proposals, `set_settle_authority` |
| **Anyone** | Any wallet | `refund_expired` after a match's expiry |

No role can sign for a player. The admin cannot change the fee, the admin itself or the match expiry after `initialize` (§10 Q3); the treasury changes only through a 7-day timelock (§5.18). Rotating the people behind the admin is done inside the Squads multisig, so the admin address stays the same.

## 4. Accounts

All program accounts are PDAs with fixed sizes, a `version` byte (1) and the canonical `bump` stored at creation. Amounts are `u64` lamports; times are `i64` Unix seconds from the `Clock` sysvar. Sizes include Anchor's 8-byte discriminator and are checked by a test (story 3.2); rent is the standard rate, (size + 128) × 6,960 lamports, measured on devnet in story 3.27.

### 4.1 Config: seeds `["config"]`, one

| Field | Type | Meaning |
|---|---|---|
| `version`, `bump` | u8, u8 | |
| `admin` | Pubkey | The admin (multisig) |
| `settle_authority` | Pubkey | The server's key |
| `treasury` | Pubkey | The only address fees can go to |
| `fee_bps` | u16 | Match fee in basis points (1,000 = 10 %); ≤ `MAX_FEE_BPS` |
| `locker_cap` | u64 | Largest locker balance a deposit may reach |
| `contract_cap` | u64 | Largest `total_user_funds` a deposit may reach |
| `total_user_funds` | u64 | Σ locker balances + Σ match pots (I2) |
| `match_expiry_secs` | i64 | Time from opening to expiry; within `MATCH_EXPIRY_BOUNDS` |
| `cluster` | u8 | 0 devnet, 1 mainnet, 2 localnet; part of the signed message |
| `paused` | bool | Emergency stop: blocks `open_match` and `deposit` only |
| `pending_raise` | Option&lt;CapRaise&gt; | `{ locker_cap, contract_cap, executable_at }` |
| `pending_treasury` | Option&lt;TreasuryChange&gt; | `{ treasury, executable_at }` |
| `reserved` | [u8; 32] | Zeroed, for future fields |

**240 bytes**; rent 2,561,280 lamports (≈ 0.0026 SOL), paid once by the admin.

### 4.2 Fee vault: seeds `["fee_vault"]`, one

| Field | Type | Meaning |
|---|---|---|
| `version`, `bump` | u8, u8 | |
| `accrued` | u64 | Fees not yet collected (lamports above rent) |
| `total_collected` | u64 | Lifetime fees sent to the treasury, for reconciliation |
| `reserved` | [u8; 32] | |

**58 bytes**; rent 1,294,560 lamports (≈ 0.0013 SOL), paid once by the admin.

### 4.3 Locker: seeds `["locker", owner]`, one per wallet

| Field | Type | Meaning |
|---|---|---|
| `version`, `bump` | u8, u8 | |
| `owner` | Pubkey | The wallet; only it can withdraw or close |
| `balance` | u64 | Available SOL, excluding rent and stakes locked in a match |
| `active_match` | u64 | Id of the match this locker is in, 0 when none |
| `last_match_id` | u64 | Highest match id this locker has entered; match ids must grow (stops replays) |
| `last_opened_at` | i64 | When this locker last entered a match (0 if never) |
| `reserved` | [u8; 32] | |

**106 bytes**; rent 1,628,640 lamports (≈ 0.0016 SOL), paid by the player and returned by `close_locker`. The account's lamports are rent + `balance` + any lamports sent to it directly (stray lamports, returned to the owner on close).

### 4.4 Match: seeds `["match", match_id as u64 little-endian]`, one per match in progress

| Field | Type | Meaning |
|---|---|---|
| `version`, `bump` | u8, u8 | |
| `match_id` | u64 | Assigned by the server; > 0 |
| `player_a`, `player_b` | Pubkey | The two wallets (different) |
| `stake` | u64 | Each player's stake; the pot is 2 × `stake` |
| `fee_bps` | u16 | Copied from Config at opening, so a match is settled on the terms it was opened with |
| `opened_at`, `expires_at` | i64 | `expires_at` = `opened_at` + `match_expiry_secs` |
| `rent_payer` | Pubkey | The settle authority that paid the rent; gets it back on close |
| `reserved` | [u8; 32] | |

**172 bytes**; rent 2,088,000 lamports (≈ 0.0021 SOL), paid by the server and returned when the match closes. The account's lamports are rent + 2 × `stake` + any lamports sent to it directly (stray lamports, returned to `rent_payer` when the match closes). Prizes, refunds and fees are always computed from `stake`, never from the account's lamports, so a gift can't change who gets what.

## 5. Instructions

Each instruction runs **checks → state updates → lamport transfers** (manifest §5.4), validates every account with Anchor constraints (seeds + stored bump, `has_one`, owner, `Signer`), and emits one event (§6). "Fails with X" means the instruction returns error X (§7) and changes nothing.

### 5.1 `create_locker` (story 3.4)
Signer: `owner` (pays rent). Accounts: Config, Locker (init, seeds from `owner`), System program.
- Creates the locker with `balance` 0. A second call for the same wallet fails (account already exists).
- The seeds come from the signer, so nobody can create a locker for another wallet.
- Requires an initialized program (Config). Lamports sent to the locker address before it exists don't block it: the owner pays only what the rent still needs, and any excess stays as stray lamports (never `balance`), returned on close.
- Event `LockerCreated { owner }`. Works while paused.

### 5.2 `deposit(amount)` (story 3.5)
Signer: `owner`. Accounts: Config (mut), Locker (mut, `has_one = owner`), System program.
- Fails with `Paused` if paused; `ZeroAmount` if `amount` = 0.
- Fails with `LockerCapExceeded` if `balance + amount > locker_cap`, and with `ContractCapExceeded` if `total_user_funds + amount > contract_cap`. Landing exactly on a cap is allowed.
- Updates `balance += amount` and `total_user_funds += amount` (checked; `MathOverflow`), then transfers `amount` from the owner's wallet to the locker (System program); if the transfer fails (not enough SOL) the whole instruction is undone. Lamports sent to the locker directly never count as `balance` or toward the caps.
- Event `Deposited { owner, amount, balance }`.

### 5.3 `withdraw(amount)` (story 3.6)
Signer: `owner`. Accounts: Config (mut), Locker (mut, `has_one = owner`), owner's wallet (mut).
- Fails with `ZeroAmount` if 0, `InsufficientBalance` if `amount > balance`. Rent and locked stakes are never part of `balance`, so they cannot be withdrawn.
- `balance -= amount`, `total_user_funds -= amount` (checked), then the program moves `amount` lamports from the locker (which it owns) to the owner's wallet. The locker always keeps its rent, since rent is never `balance`; stray lamports stay until `close_locker`.
- Never checks pause or caps. Event `Withdrawn { owner, amount, balance }`.

### 5.4 `close_locker` (story 3.7)
Signer: `owner`. Accounts: Config (mut), Locker (mut, `has_one = owner`, `close = owner`).
- Fails with `MatchInProgress` if `active_match ≠ 0`, and with `CloseTooSoon` if now ≤ `last_opened_at` + `MAX_ACCEPT_WINDOW_SECS` (at most 5 minutes after the locker's last match opened).
- `total_user_funds -= balance`; closes the account, so **all** its lamports (balance, rent, stray lamports) go to the owner.
- Event `LockerClosed { owner, returned }`. Works while paused. The owner can create a new locker later; its `last_match_id` starts from 0 again. That is safe because of the wait above: every acceptance of an earlier match had `accept_by` ≤ its opening time + `MAX_ACCEPT_WINDOW_SECS`, so none can still be valid (§5.6).

### 5.5 Acceptance message (signed off-chain by both players)
Before a match opens, each player signs this exact UTF-8 text with their wallet (Phantom `signMessage`, free, no transaction). Lines end with `\n`; amounts and times are decimal; keys are base58.

```
FlickBall: accept staked match
Program: <program id>
Network: <devnet|mainnet|localnet>
Match: <match_id>
Stake: <lamports> lamports (<SOL with 9 decimals> SOL, about <usd> USD)
Player A: <player_a>
Player B: <player_b>
Accept by: <accept_by>
```

- The program **rebuilds** the message from the instruction's arguments and Config, so a signature only matches these exact values. The USD figure is display only: it is passed as an argument (`usd_cents`), included in the signed text, and never used in arithmetic.
- `accept_by` is the last moment the match may be opened (the server sets it about 60 s after it asks; at most `MAX_ACCEPT_WINDOW_SECS` ahead).
- Signatures are checked through Solana's Ed25519 program: the transaction carries **one** Ed25519 instruction verifying both players' signatures, **immediately** before `open_match`, and `open_match` reads it from the Instructions sysvar. It checks that the instruction verifies exactly two signatures, player A's then player B's; that each signature's public key, signature and message all point inside that same instruction's data (offset instruction indexes = `u16::MAX`); that each key is the expected player; and that each message equals the rebuilt bytes. Both signatures may point at one shared copy of the message, and the server's do.
- Size: a Solana transaction is at most 1,232 bytes. With one shared copy of the text, the open transaction is about 1,000 bytes, and 1,101 bytes with every number at its largest (tested). Version 1.0 had one Ed25519 instruction per player, each with its own copy of the text: about 1,340 bytes, which Solana refuses (found by the server's end-to-end test, story 3.23; the program tests' simulator does not check the size).

### 5.6 `open_match(match_id, player_a, player_b, stake, usd_cents, accept_by)` (story 3.8)
Signer: settle authority (pays the match rent). Accounts: Config, Match (init), Locker A (mut), Locker B (mut), Instructions sysvar, System program.
- A = B is refused before anything else: both lockers would be the same writable account, which Anchor's duplicate-account check rejects (`ConstraintDuplicateMutableAccount`, 2040). `SamePlayer` stays in the error list, reserved.
- Fails with `Paused` if paused; `Unauthorized` unless the signer is `settle_authority`; `ZeroAmount` if `stake` = 0 or `match_id` = 0.
- Fails with `AcceptanceExpired` if now > `accept_by`, `AcceptWindowTooLong` if `accept_by` > now + `MAX_ACCEPT_WINDOW_SECS`.
- Fails with `BadSignature` unless both Ed25519 checks of §5.5 pass for the rebuilt message.
- Fails with `PlayerBusy` if either locker's `active_match ≠ 0`; with `MatchIdNotNew` unless `match_id > last_match_id` for both lockers (a replayed or reordered acceptance can never open a match again).
- Fails with `InsufficientBalance` if either `balance < stake`; nothing is locked (the transaction is atomic).
- Effects: both `balance -= stake`; both `active_match = last_match_id = match_id` and `last_opened_at` = now; Match created with `fee_bps`, `opened_at` = now, `expires_at` = now + `match_expiry_secs`, `rent_payer` = signer; moves `stake` lamports from each locker to the Match. `total_user_funds` is unchanged (funds move from lockers to a match).
- Event `MatchOpened { match_id, player_a, player_b, stake, expires_at }`.
- Cost: about 42,500 compute units (measured on LiteSVM), well inside the default 200,000; the server needs no compute-budget instruction.

### 5.7 `settle_match(winner)` (story 3.9)
Signer: settle authority. Accounts: Config (mut), Match (mut, `close = rent_payer`), Locker A (mut), Locker B (mut), Fee vault (mut), `rent_payer` (mut).
- Fails with `Unauthorized` unless the signer is the **current** `settle_authority`; `MatchExpired` if now ≥ `expires_at`; `NotAPlayer` unless `winner` is `player_a` or `player_b`. The lockers must be the two players' lockers (seeds).
- `pot = 2 × stake`; `fee = pot × fee_bps / 10,000` (rounded down); `prize = pot − fee`.
- Effects: winner's `balance += prize` (may exceed `locker_cap`); both `active_match = 0`; `accrued += fee`; `total_user_funds -= fee`; moves `prize` to the winner's locker and `fee` to the fee vault; closes the Match (rent to `rent_payer`). A settled match no longer exists, so it cannot be settled or refunded again.
- The Match's leftover lamports (its rent and any stray lamports) go to `rent_payer`, which must be the account stored in the Match (`Unauthorized` otherwise): the server that paid the rent gets it back even if the settle authority has been replaced since. The fee rounds down, so an odd lamport goes to the winner; prize and fee always come from the Match's own `stake` and `fee_bps`, never from its lamports or the current Config.
- Event `MatchSettled { match_id, winner, prize, fee }`. Works while paused. Cost: about 18,500 compute units.

### 5.8 `void_match` (story 3.10a)
Signer: the settle authority, or the admin **while paused** (so the emergency stop can refund matches even when the server is down or its key is suspect). Accounts: Config (read only), the signer, then the same accounts as `refund_expired`. Works whether or not the contract is paused. Fails with `Unauthorized` otherwise, `MatchExpired` if now ≥ `expires_at` (use `refund_expired`). Returns each stake to its player and closes the Match, with no fee; `total_user_funds` unchanged. For matches the server cannot finish (it restarted, or lost the match's state), so players don't wait for expiry. Never used for a played match: every played match has a winner (Q5). Event `MatchVoided { match_id }`.

### 5.9 `refund_expired` (story 3.10)
Signer: anyone (pays only the transaction fee; no signing account is needed, since the money can only go back to the two players). Accounts: Match (mut, `close = rent_payer`, `has_one = rent_payer`), Locker A (mut), Locker B (mut), `rent_payer` (mut). Config is not needed: nothing in it is read or changed.
- Fails with `NotExpired` if now < `expires_at`.
- Effects: each player's `balance += stake`; both `active_match = 0`; moves each stake back; closes the Match (rent to `rent_payer`). `total_user_funds` unchanged.
- If a player has closed their wallet's locker in the meantime, that is impossible: `close_locker` fails while `active_match ≠ 0`.
- Event `MatchRefunded { match_id }`. Works while paused.

### 5.10 `pause` / `unpause`: the emergency stop (stories 3.12, 3.13)
Signer: admin. Set `paused` to true / false. Only `open_match` and `deposit` read it; caps are untouched, so `unpause` restores everything at once with no timelock. While paused the admin may also `void_match`. Fails with `AlreadyInState` if unchanged. Events `Paused`, `Unpaused`.

Incident playbook: (1) the server stops matchmaking (off-chain); (2) the admin calls `pause`; (3) the server or the admin calls `void_match` on each open match, or anyone calls `refund_expired` after expiry; (4) players can withdraw throughout; (5) `unpause` when resolved.

### 5.11 `lower_caps(locker_cap?, contract_cap?)` (story 3.14)
Signer: admin. Each given value must be ≤ the current one (`NotALowering` otherwise); at least one must be given. Takes effect at once and only limits future deposits: balances above the new caps are untouched. 0 is allowed (stops all deposits). Event `CapsLowered { locker_cap, contract_cap }`.

### 5.12 `propose_cap_raise(locker_cap, contract_cap)` (story 3.15)
Signer: admin. Fails with `RaisePending` if a proposal exists, `NotARaise` unless both values are ≥ current and at least one is higher. Stores `pending_raise` with `executable_at` = now + `CAP_RAISE_DELAY_SECS` (7 days). Event `CapRaiseProposed { locker_cap, contract_cap, executable_at }`.

### 5.13 `execute_cap_raise` (story 3.16)
Signer: admin. Fails with `NoPendingRaise` if none, `TimelockActive` if now < `executable_at`. Sets both caps to the proposal's values (if caps were lowered meanwhile, the proposal still sets exactly its values) and clears it. Event `CapsRaised { locker_cap, contract_cap }`.

### 5.14 `cancel_cap_raise` (story 3.17)
Signer: admin. Fails with `NoPendingRaise` if none. Clears the proposal; a cleared proposal can never be executed. Event `CapRaiseCancelled`.

### 5.15 `collect_fees(amount)` (story 3.11)
Signer: admin. Accounts: Config, Fee vault (mut), treasury (mut, must equal `config.treasury` and be owned by the System Program, i.e. a plain wallet or a Squads vault; otherwise `Unauthorized`, so fees can never land in a program account where they would be stuck: security review L-1).
- Fails with `ZeroAmount` if 0, `InsufficientFees` if `amount > accrued`.
- `accrued -= amount`, `total_collected += amount`; moves `amount` from the fee vault (which keeps its rent) to the treasury. No other account can be debited.
- Works while paused (pausing only blocks new matches and deposits).
- The treasury must be an existing account (a funded wallet): Solana refuses to create a new account below its rent-exempt minimum, so a collection to an empty address would fail for small amounts.
- Event `FeesCollected { amount, treasury }`.

### 5.16 `set_settle_authority(new)` (story 3.18)
Signer: admin. Fails with `AlreadyInState` if `new` equals the current key. Takes effect at once: the old key can no longer open, settle or void. Matches in progress keep their `rent_payer` (their rent returns there) and can still be refunded after expiry. Event `SettleAuthorityChanged { old, new }`.

### 5.18 Treasury change: `propose_treasury_change(new)`, `execute_treasury_change`, `cancel_treasury_change` (story 3.18a)
Signer: admin. Same pattern as the cap raise (§5.12–§5.14): one pending change at a time (`ChangePending`), the new address must differ from the current one (`AlreadyInState`), public event `TreasuryChangeProposed { treasury, executable_at }`, executable only after `CAP_RAISE_DELAY_SECS` (`TimelockActive`), cancellable until then (`NoPendingChange`). Fees already collected are unaffected; fees still in the vault and all future `collect_fees` go to the new address, which must be an existing funded account when fees are collected (§5.15). Works while paused. Events `TreasuryChanged { old, new }`, `TreasuryChangeCancelled`.

### 5.17 `initialize(admin, settle_authority, treasury, fee_bps, locker_cap, contract_cap, match_expiry_secs, cluster)` (story 3.3)
Signer: the program's upgrade authority (so nobody can front-run the first call); it pays the rent. Creates Config and the fee vault; a second call fails because Config exists. Fails with `Unauthorized` unless the signer is the upgrade authority recorded in this program's program-data account (an immutable program cannot be initialized), `FeeTooHigh` if `fee_bps > MAX_FEE_BPS`, `BadExpiry` outside `MATCH_EXPIRY_BOUNDS`, `BadCluster` if `cluster` > 2. Event `Initialized { … all values }`.

## 6. Events
Every state change emits exactly one Anchor event (listed with each instruction), carrying the match id or owner, amounts and resulting balances. The server stores each with its transaction signature in `chain_transactions` (story 3.23); the operator panel reconciles them with the database (story 3.28).

## 7. Errors
One enum, each with a clear message: `Unauthorized`, `Paused`, `ZeroAmount`, `InsufficientBalance`, `LockerCapExceeded`, `ContractCapExceeded`, `MatchInProgress`, `CloseTooSoon`, `SamePlayer`, `PlayerBusy`, `MatchIdNotNew`, `AcceptanceExpired`, `AcceptWindowTooLong`, `BadSignature`, `MatchExpired`, `NotExpired`, `NotAPlayer`, `InsufficientFees`, `NotALowering`, `NotARaise`, `RaisePending`, `NoPendingRaise`, `ChangePending`, `NoPendingChange`, `TimelockActive`, `FeeTooHigh`, `BadExpiry`, `BadCluster`, `AlreadyInState`, `MathOverflow` (a checked operation failed; should be unreachable).

## 8. Invariants
Checked after every test (manifest §5.5) and by the fuzzing campaign (story 3.19):

| # | Invariant |
|---|---|
| I1 | Lamports are conserved: what users deposit equals what they withdraw + what is still in lockers and matches + fees (in the vault or collected). |
| I2 | `total_user_funds` = Σ locker `balance` + Σ match 2 × `stake`. |
| I3 | Every program account stays rent-exempt; a locker's lamports ≥ rent + `balance`; a match's ≥ rent + 2 × `stake` (the excess is stray lamports); the vault's ≥ rent + `accrued`. |
| I4 | A locker's `balance` only decreases through `withdraw` (signed by its owner), `close_locker` (owner) or `open_match` (with the owner's acceptance signature). |
| I5 | A match's pot only goes to its two players' lockers, and to the fee vault at most `fee_bps` of it (≤ `MAX_FEE_BPS`). |
| I6 | The fee vault only pays the treasury in Config. |
| I7 | `active_match ≠ 0` on a locker ⇔ an open Match lists that player with that id. |
| I8 | On settlement `prize + fee = pot` exactly. |
| I9 | A match id opens at most once per locker; `last_match_id` never decreases while the locker exists, and a locker cannot be closed while an acceptance it signed could still open a match. |

## 9. Upgrades (decision D5)
- **Devnet:** upgradeable by a plain deployer key, for quick fixes with test money.
- **Mainnet:** upgradeable only through a **Squads multisig** (for example 2 of 3, keys on different people and devices) with a **7-day time lock** on its transactions; every upgrade is a verified build (`solana-verify`) of the public source, announced when proposed. Players then have 7 days to withdraw if they disagree.
- Solana's own upgrade mechanism has no delay; the delay comes from the multisig's time lock, so its configuration is checked and published at deployment (story 3.20 and Phase 4).
- Later, after a long clean record on mainnet, the operator may make the program immutable (a separate, announced decision).

## 10. Decisions (approved 2026-12-11)
| # | Question | Decision |
|---|---|---|
| Q1 | Add `void_match` (§5.8) so the server can refund a match it cannot finish (a restart) without waiting for expiry? It can only return stakes, never move them elsewhere. | **Yes**: story 3.10a |
| Q2 | Should the admin be able to change the treasury address (e.g. if its key is lost)? It only affects fees, never user funds. | **Yes, behind the 7-day timelock** (§5.18): story 3.18a |
| Q3 | Fee and match expiry are fixed at `initialize`. Changing them later needs a program upgrade (multisig + 7 days). | **Keep fixed** |
| Q4 | One match at a time per locker (`PlayerBusy`). | **Yes**: matches the server's rule and simplifies closing |
| Q5 | Matches have no time limit today, and simulations show long ones can pass 15 minutes. The expiry must never cut a real match short. | **Decided 2026-12-11: always a winner, skill first, well within the expiry** (story 2.20): 10 min of normal time → golden goal for up to 3 min → shootout (best of 3, then sudden death for up to 5 rounds) → territory (longer time with the ball in the opponent's half). At most about 16 min; expiry **20 min**, only a safety net |
| Q6 | One action for an incident: stop new games, block deposits, refund open matches, without a 7-day wait to restart. | **Yes**: `pause` blocks matches and deposits, `unpause` restores both, the admin may `void_match` while paused (§5.10); withdrawals always work |

## 11. Constants

| Name | Value |
|---|---|
| `MAX_FEE_BPS` | 1,000 (10 %) |
| `CAP_RAISE_DELAY_SECS` | 604,800 (7 days) |
| `MATCH_EXPIRY_BOUNDS` | 300 – 3,600 s (launch value 1,200 = 20 min; see Q5) |
| `MAX_ACCEPT_WINDOW_SECS` | 300 |

Initial values (set at `initialize`, in lamports from the SOL price on that day): `fee_bps` 1,000; `locker_cap` ≈ $100; `contract_cap` ≈ $10,000; `match_expiry_secs` 1,200.
