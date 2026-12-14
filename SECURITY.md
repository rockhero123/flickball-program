# Security policy

This repository holds the FlickBall locker program: the Solana program that keeps players' SOL in their own lockers and pays staked matches. Its behaviour is defined in [`flickball/SPEC.md`](flickball/SPEC.md).

## Reporting a vulnerability

Please report privately through GitHub: **[Report a vulnerability](https://github.com/rockhero123/flickball-program/security/advisories/new)** (the repository's *Security* tab). Do not open a public issue, and do not test against other people's funds.

Include what you found, the affected instruction or account, and a way to reproduce it (a LiteSVM test like those in `tests/` is ideal). You will get an answer within 3 working days.

## Scope

- In scope: the program in `flickball/` as deployed at the addresses in `deployments/`, and anything that lets someone move, lock or freeze SOL other than as `SPEC.md` describes.
- Out of scope: the game's website and servers (report those through the same form, but they are not part of this code), attacks that need the operator's keys, and denial of service on the Solana network itself.

The program is on **devnet** (test SOL, no real value). A paid bug bounty will open before the mainnet launch; until then, valid reports are credited in the release notes if you wish.

## Verifying the deployed program

Each deployment in `deployments/` records the commit, the build image and the program's hash. Anyone can rebuild it and compare:

```sh
solana-verify build --library-name flickball --base-image <build_image>
solana-verify get-executable-hash target/deploy/flickball.so
solana-verify get-program-hash --url devnet <program_id>
```
