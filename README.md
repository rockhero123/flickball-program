# FlickBall locker program

> **Archived (2026-12-17).** FlickBall became a free game with no money and no web3, so this contract is no longer used or maintained. It was only ever deployed on Solana devnet, never on mainnet, and held no real funds. The code stays here read-only for reference.

The Solana program that holds players' SOL in non-custodial lockers and pays staked matches. **[SPEC.md](flickball/SPEC.md) is the source of truth.** Each instruction is its own story and pull request (manifest §5.1).

This folder is mirrored on its own to the public repository [rockhero123/flickball-program](https://github.com/rockhero123/flickball-program) (story 3.20); nothing outside it is. Licence: [Apache-2.0](LICENSE). Reporting vulnerabilities: [SECURITY.md](SECURITY.md).

## Deployments

| Cluster | Program | Upgrade authority |
|---|---|---|
| devnet | `324VgTKPAKw8Fd3Mdx81msArXYsG8HTjQ85DSvnARikp` | A plain key, the deployer (decision D5); details in [`deployments/devnet.json`](deployments/devnet.json) |
| mainnet | Not deployed | The Squads multisig with a 7-day time lock, set up and published before launch |

## Layout

| Path | What |
|---|---|
| `flickball/` | The program: accounts (`state.rs`), errors, events, constants; the spec |
| `tests/` | Tests on LiteSVM against the compiled program, with the spec's invariant checks |
| `Anchor.toml`, `rust-toolchain.toml` | Pinned Anchor 1.2.2 and Rust 1.100.1 (Solana CLI 4.4.2 is pinned in `.github/workflows/contract.yml`) |
| `deny.toml`, `.cargo/audit.toml` | Dependency, licence and advisory rules; every ignored advisory has a written reason |
| `deploy/` | `deploy.sh` (verifiable build, upload, hash check, `initialize`, Config check), `set-settle-authority.sh` (replaces the game server's key) and their offline helper |
| `deployments/` | The settings each cluster is initialized with, and the record of each deployment |

## Commands (run in this folder)

```sh
anchor build --no-docs            # program + release IDL without doc comments
cargo test -p flickball-tests     # needs the build above
cargo fmt --all -- --check
cargo clippy --workspace --all-targets -- -D warnings
cargo audit && cargo deny check
```

From the repository root, the full set of checks (what CI runs): `npm run ci:local -- --contract`. Separately:

| Check | Command (repository root) |
|---|---|
| Coverage of the compiled program (gate: hand-written lines ≥ 95 %) | `./scripts/contract-coverage.sh`; report in `programs/target/sbf-trace/merged.lcov` |
| Every program error triggered by a test | `node scripts/check-contract-errors.mjs` |
| Static analysis against the reviewed findings in `static-analysis.json` | `node scripts/check-static-analysis.mjs` |
| Long fuzzing campaign (before releases; 24 h for story 3.19) | `scripts/fuzz-campaign.sh [hours] [seed]` from the repository root: random seed, low priority, keeps macOS awake, log in `programs/target/` |

A fuzzing failure prints the failing sequence's seed and step; replay exactly that sequence with `FUZZ_REPLAY=<seed> cargo test -p flickball-tests --test fuzz`.

The program keypair (`target/deploy/flickball-keypair.json`) is a deployment secret and is never committed.

## Deploying (devnet)

```sh
deploy/deploy.sh devnet          # needs Docker for the verifiable build
```

Keys are read from `~/.config/flickball/devnet/` (`program-keypair.json`, `deployer.json`, `settle-authority.json`, `treasury.json`), never from the repository; the deployer needs about 3 devnet SOL. Rehearse first against a local validator: `solana-test-validator --reset`, then `SKIP_VERIFIABLE_BUILD=1 deploy/deploy.sh rehearsal` (after `anchor build`).

The game server's key (the settle authority) is replaced with `deploy/set-settle-authority.sh devnet <address>`: the admin signs `set_settle_authority`, Config is checked again, and the change is kept in the record (`roles.settle_authority`, `settle_authority_changes`), which later upgrades keep. On devnet it is now the game server's AWS KMS key; `settle-authority.json` is only the first one.
