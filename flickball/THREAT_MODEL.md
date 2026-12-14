# FlickBall locker program: threat model

Story 3.19. This describes what the locker program protects, who could attack it, what each party is trusted with, and which control stops each threat. `SPEC.md` is the source of truth for behaviour; `SECURITY_REVIEW.md` records the internal review of the code against this model.

## 1. What the program protects

| Asset | Where it lives | Promise |
|---|---|---|
| Players' balances | Each player's locker (PDA `["locker", owner]`) | Only the owner can take money out (`withdraw`, `close_locker`); it is never frozen (G2). |
| Stakes in play | A match account (PDA `["match", id]`) | They only go to one of the two players (minus the fee) or back to both; after expiry anyone can return them. |
| Collected fees | The fee vault (PDA `["fee_vault"]`) | They only go to the treasury in Config. |
| The rules | Config (PDA `["config"]`) | Caps can only rise after a public 7-day time lock; fee and match expiry are fixed; the treasury changes only after 7 days. |

Every lamport the program holds is in one of these four kinds of account. Invariants I1–I9 (spec §8) state the accounting exactly; tests check them after every step and the fuzzer checks them on random sequences.

## 2. Actors and what they are trusted with

| Actor | Key | Can | Cannot |
|---|---|---|---|
| Player | Their own wallet | Create, fund, withdraw from and close their own locker; sign acceptances for matches | Touch another locker; open a match alone; settle |
| Game server | `settle_authority` (AWS KMS in production, story 3.22) | Open a match **with both players' signed acceptances**; name the winner before expiry; void a match before expiry | Move money out of a locker except into a match both players accepted; pay anyone but the two players; settle after expiry; change any setting |
| Admin | `admin` (Squads multisig on mainnet, D5) | Pause/unpause; lower caps at once; propose/execute/cancel cap raises and treasury changes (7 days); replace the server key; collect fees to the treasury; void matches while paused | Withdraw or move any player's balance or stake; raise caps or change the treasury without 7 days' notice; change the fee or expiry; block withdrawals |
| Upgrade authority | Deployer key on devnet; Squads multisig + 7-day time lock on mainnet (D5) | Replace the program code (after the time lock on mainnet) | Nothing inside the program; its power is outside it, see §4 |
| Anyone | Any wallet | Refund an expired match; send lamports to any address | Anything else |

## 3. Threats and controls

| # | Threat | Control | Tested by |
|---|---|---|---|
| T1 | Someone withdraws or closes another player's locker | Locker address derived from the signer (`seeds` + `has_one owner`) | Each locker instruction's "someone else's locker" tests, three ways each |
| T2 | The server (or a stolen server key) locks a player's funds without consent | `open_match` requires one Ed25519 instruction right before it, verifying a signature by each player (A, then B) over the exact text (program, network, match id, stake, both players, deadline) | `open_match` forged/mismatched acceptance tests, including a crafted offset attack the Ed25519 program accepts |
| T3 | A signed acceptance is replayed | Match id must exceed the locker's `last_match_id`; one match per locker; acceptances expire within 5 minutes; a locker cannot be closed (and reopened with a fresh counter) until 5 minutes after its last match opened | Replay tests in `open_match` and `close_locker`; fuzzer |
| T4 | A stolen server key names the wrong winner | Damage bounded to matches in progress (at most one stake each); the winner must be one of the two players; admin replaces the key at once (`set_settle_authority`); off-chain reconciliation of every `MatchSettled` event with the server's records (story 3.28) | `settle_match` and `set_settle_authority` tests; fuzzer rotates server keys |
| T5 | The server disappears and stakes stay locked | Every match expires (20 min at launch, bounded 5–60 min); from expiry anyone can `refund_expired` | `refund_expired` tests; fuzzer jumps to expiry |
| T6 | The operator takes player funds | No instruction moves a balance or stake anywhere but to its players; the admin can only touch fees, settings and keys | Review of every instruction (`SECURITY_REVIEW.md`); invariants I4–I6 |
| T7 | The operator blocks withdrawals | `withdraw` and `close_locker` read no pause flag and no cap | Paused and over-cap withdrawal tests |
| T8 | The operator raises risk suddenly (caps, treasury) | 7-day public time lock with events; lowering is immediate | Time-lock edge tests (one second before, exactly at) |
| T9 | Someone front-runs `initialize` to become admin | Only the program's upgrade authority can call it | `initialize` attack tests |
| T10 | Fake accounts (wrong owner, wrong address, substituted PDA) | Anchor account types check owner and discriminator; every PDA checked by seeds and stored bump; `address =` on Config keys | Substitution tests in every instruction; fuzzer forges accounts |
| T11 | Arithmetic overflow or rounding steals lamports | Checked arithmetic everywhere (Clippy denies the unchecked kind); `prize + fee = pot` exactly, the odd lamport to the winner | Unit test of the split; limits 0, 1, cap, cap + 1, `u64::MAX` |
| T12 | Lamports sent directly to a program account distort the books | Balances and payouts come only from stored fields, never from an account's lamports; the excess returns on close | Gift tests (locker, match); fuzzer `Gift` operation |
| T13 | Someone blocks a player's locker by pre-funding its address | Anchor's `init` tops up a pre-funded address instead of failing | `create_locker` pre-funded test |
| T14 | Fees sent to an account where they are stuck | Fees only go to the treasury, which must be a plain wallet (security review L-1) | `collect_fees` "never into a program account" test |
| T15 | Abuse while paused | Pause blocks only new matches and deposits; matches in progress can still settle or refund | Paused tests in every instruction |

## 4. Trust assumptions and residual risks

These are outside what the program can enforce; each has a mitigation outside the code.

1. **The server decides who won.** The game runs off-chain, so the contract trusts the settle key to report the real winner. Mitigations: the key lives in AWS KMS (3.22), every result is reconciled with the server's database and alerts on a mismatch (3.28), match replays and the simulation audit (2.13) make results checkable, and stakes per match are small ($1–$5).
2. **The upgrade authority can replace the code.** On mainnet it is a Squads multisig with a 7-day time lock, and every upgrade is a verified build of the public source announced when proposed, so players can withdraw before a change they dislike takes effect (D5).
3. **The admin multisig could be compromised.** It still cannot take player funds (T6, T7); its worst cases are pausing new matches, collecting fees, rotating the server key, and, after 7 public days, raising caps or redirecting future fees.
4. **Solana itself** (validators, the Ed25519 precompile, the runtime's lamport checks, clock accuracy within seconds) is trusted.
5. **Players' own keys:** a player who loses their seed phrase loses access to their locker; nobody, including the operator, can recover it.
6. **Unknown bugs:** reduced by this review, the fuzzing campaign and coverage gate, then an external audit and bug bounty before mainnet (Phase 4).
