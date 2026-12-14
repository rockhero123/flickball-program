# FlickBall locker program: internal security review

Story 3.19. Internal review of the whole program (`flickball/src`, 25 files) at the commit that merged story 3.18a, against the security checklist of manifest §5.6 and the threat model (`THREAT_MODEL.md`). This is not an external audit; that comes before mainnet (Phase 4).

## Result

**No critical or high findings.** One low finding is fixed in this story; the informational notes are either fixed or accepted with a reason. One medium finding (M-1, no funds at risk) was found after the review by the server's end-to-end test (story 3.23) and fixed.

| Severity | Count | Open |
|---|---|---|
| Critical | 0 | 0 |
| High | 0 | 0 |
| Medium | 1 | 0 (fixed after the review) |
| Low | 1 | 0 (fixed) |
| Informational | 6 | 0 (1 fixed, 5 accepted) |

## Checklist (manifest §5.6), every instruction

| Check | Result |
|---|---|
| **Accounts validated** | Every program account is an Anchor `Account<T>` (owner + discriminator) with `seeds` and its stored `bump`. Config keys use `address =`; locker owners use `has_one` or an explicit `constraint`. The three `UncheckedAccount`s are documented: the instructions sysvar (`address =` its id), `rent_payer` (`has_one` on the match) and the treasury (`address =` Config, owner = System Program). |
| **Signers** | Players sign their own locker instructions; the server signs `open_match`, `settle_match` and `void_match`; the admin signs every setting; the upgrade authority signs `initialize`. `refund_expired` needs no signer by design (funds can only return to the players). |
| **Arithmetic** | All checked (`checked_*`, `u128` for the fee); Clippy denies unchecked arithmetic, indexing, `unwrap`, `expect` and `panic`. `split_pot` is exact (unit test across the whole range). |
| **Rent** | Balances never include rent, so every withdrawal or payout leaves an account at or above its rent-exempt minimum; closing returns rent to whoever paid it. |
| **Events** | Every state change emits exactly one event (spec §6). |
| **Invariants** | I1–I9 checked after every test and every fuzzer step. |
| **Spec updated** | Every instruction story updated `SPEC.md`; L-1 is added in this story. |
| **Static analysis** | `solana_fender`: 27 findings, each reviewed in `programs/static-analysis.json` (each with its reason: signer checks done by Anchor `address =`/`has_one`, intended permissionless refunds, and false positives). |
| **Coverage** | 99.4 % of hand-written lines; the 3 uncovered lines are debug-info artifacts of unreachable `?` branches. Every program error is triggered by a test. |

## Findings

### M-1 `open_match` could never be sent: the transaction was too large (fixed after the review)
Found on 2026-12-14 by the server's end-to-end test against a local validator (story 3.23), not by this review. Spec 1.0 asked for one Ed25519 instruction per player, each carrying its own copy of the ~300-byte acceptance text, so the open transaction was about 1,340 bytes; Solana refuses anything over 1,232. No staked match could ever open. No funds were at risk (nothing could be locked), but the core feature was unusable. The program tests did not catch it because LiteSVM does not enforce the size limit. Fixed (spec 1.1, §5.5): one Ed25519 instruction verifies both signatures, which may share one copy of the text; worst case 1,101 bytes, checked by `the_open_transaction_fits_solanas_size_limit`. The check is as strict as before (exactly two signatures, A then B, everything inside the instruction, each message equal to the rebuilt text), and the cheating-layout tests were rewritten for it, including Bob's offsets pointing at Alice's valid signature. Lesson: every instruction the server sends is now also exercised end to end on a real validator (`scripts/chain-e2e.sh`).

### L-1 Fees could be sent into a program account (fixed)
`collect_fees` accepted any account at the treasury address. If the treasury were ever set by mistake to a program-owned account (Config, the fee vault, a locker, a token account), the program would add the fees to it, where no instruction could recover them, or, for a locker, where they would end up with that locker's owner. Only the admin can set the treasury, and only behind a 7-day time lock, so this needs an operator mistake. **Fix:** the treasury must be owned by the System Program (a plain wallet, or a Squads vault); otherwise `Unauthorized`, and the fees stay in the vault until a correct treasury is set. Test: `collect_fees::never_into_a_program_account`. Spec §5.15 updated.

### I-1 Stale crate header comment (fixed)
`lib.rs` still described the story 3.2 scaffold ("it has no instructions yet"). Updated.

### I-2 Settlement does not re-check each locker's `active_match` (accepted)
`settle_match`, `refund_expired` and `void_match` set both lockers' `active_match` to 0 without checking it equals the match id. It always does: a locker in a match has `active_match` = that id (I7), can only be in one match (`PlayerBusy`), and cannot be closed while in it (`MatchInProgress`). A check that can never fail would add an unreachable branch; I7 is instead verified after every test and fuzzer step.

### I-3 The deposit cap does not count a stake in play (accepted)
`deposit` compares the locker's available balance with `locker_cap`, so a player in a match can hold up to the cap plus one stake ($5 at most). The contract cap counts everything, stakes included. Accepted: the difference is one small stake and caps exist to limit deposits, not winnings.

### I-4 Admin settings are not sanity-checked against each other (accepted)
`initialize` and the admin instructions accept, for example, a contract cap below the locker cap, or a settle key equal to the admin. None of these can move player funds; the worst case is that deposits or matches are refused until corrected. The deployment script (3.20) and the operator checklist verify the values, and every value is public in the `Initialized` event and in Config.

### I-5 The server is trusted to report the winner (accepted, by design)
The game runs off-chain, so the settle key decides who wins a match in progress (threat model §4.1). Damage from a stolen key is bounded to matches in progress and stopped by `set_settle_authority`; results are reconciled off-chain (3.28).

### I-6 A `security.txt` for the deployed program (deferred to 3.20)
Solana programs can embed contact details for security researchers (`solana-security-txt`). It needs the public repository, a contact address and the bug-bounty policy, which come with the devnet deployment (3.20) and the bug bounty (Phase 4).

## Fuzzing campaign

The stateful fuzzer (`programs/tests/tests/fuzz.rs`) runs random sequences of every instruction, from random and forged signers and accounts, and after every step checks the invariants and compares the outcome with a model of the spec. Each instruction story planted bugs in its own code to prove the fuzzer catches them (more than 30 in total, all caught).

The 24-hour campaign required by this story runs with `scripts/fuzz-campaign.sh 24` (random seed, low priority, keeps the Mac awake; about 60 sequences of 60 steps per second, so roughly 5 million sequences). Its result is recorded here when it finishes:

| Date | Commit | Seed | Duration | Sequences | Result |
|---|---|---|---|---|---|
| _pending_ | | | 24 h | | |
