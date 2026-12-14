//! Story 3.8, `open_match` (spec §5.5–5.6): both stakes locked atomically
//! with both players' signed acceptances. Reused, forged and mismatched
//! acceptances; Ed25519 instructions laid out to cheat; not enough in a
//! locker; a player against themselves; paused; the wrong signer; the
//! acceptance deadline; busy players and old match ids. Invariants checked
//! after every step.

use flickball::constants::MAX_ACCEPT_WINDOW_SECS;
use flickball::error::FlickballError;
use flickball::events::MatchOpened;
use flickball::instructions::OpenMatchArgs;
use flickball::state::{sizes, Config, Locker, Match};
use flickball_tests::{
    accept, acceptance, code, config_pda, custom_error, deposit_ix, ed25519_ix, events, locker_pda, match_pda,
    match_terms, open_match_ix, settle_authority, Harness, Outcome, SOL,
};
use solana_keypair::Keypair;
use solana_signer::Signer;

type TestResult = Result<(), String>;

const STAKE: u64 = SOL / 10;

/// An initialized program and two players with 1 SOL each in their lockers.
fn two_players() -> Result<(Harness, Keypair, Keypair), String> {
    let (mut h, _) = Harness::initialized()?;
    let alice = h.player(5 * SOL)?;
    let bob = h.player(5 * SOL)?;
    for p in [&alice, &bob] {
        h.send(&[deposit_ix(p.pubkey(), locker_pda(&p.pubkey()), SOL)], &[p])
            .map_err(|e| format!("deposit failed: {e:?}"))?;
    }
    Ok((h, alice, bob))
}

fn terms(h: &Harness, id: u64, a: &Keypair, b: &Keypair) -> OpenMatchArgs {
    match_terms(id, a.pubkey(), b.pubkey(), STAKE, h.now())
}

/// The index of the instruction the transaction failed in, if it failed.
fn failed_at(outcome: &Outcome) -> Option<u8> {
    match outcome {
        Err(failed) => match &failed.err {
            solana_transaction_error::TransactionError::InstructionError(index, _) => Some(*index),
            _ => None,
        },
        Ok(_) => None,
    }
}

fn locker(h: &Harness, p: &Keypair) -> Result<Locker, String> {
    h.read(&locker_pda(&p.pubkey()))
}

/// Sends `instructions` signed by the settle authority (the fee payer).
fn send_as_server(
    h: &mut Harness,
    args: &OpenMatchArgs,
    instructions: Vec<anchor_lang::solana_program::instruction::Instruction>,
) -> Outcome {
    let settle = settle_authority();
    h.track(match_pda(args.match_id));
    h.send(&instructions, &[&settle])
}

/// Nothing was locked: both lockers still hold 1 SOL, unbusy, and no match exists.
fn nothing_locked(h: &Harness, a: &Keypair, b: &Keypair, id: u64) -> TestResult {
    for p in [a, b] {
        let l = locker(h, p)?;
        assert_eq!((l.balance, l.active_match), (SOL, 0), "{}", p.pubkey());
    }
    assert!(h.read::<Match>(&match_pda(id)).is_err(), "match {id} exists");
    Ok(())
}

#[test]
fn both_stakes_move_into_the_match() -> TestResult {
    let (mut h, alice, bob) = two_players()?;
    let args = terms(&h, 7, &alice, &bob);
    let settle = settle_authority().pubkey();
    let server_before = h.svm.get_balance(&settle).unwrap_or(0);
    let (la, lb) = (locker_pda(&alice.pubkey()), locker_pda(&bob.pubkey()));
    let held = (h.svm.get_balance(&la).unwrap_or(0), h.svm.get_balance(&lb).unwrap_or(0));

    let outcome = h.open_match(&alice, &bob, args);
    let meta = outcome.as_ref().map_err(|e| format!("{e:?}"))?;
    println!("open_match compute units: {}", meta.compute_units_consumed);
    // Well inside the default budget (the coverage run uses the debug build).
    if cfg!(not(feature = "coverage")) {
        assert!(meta.compute_units_consumed < 100_000);
    }

    let game: Match = h.read(&match_pda(7))?;
    let now = h.now();
    assert_eq!(
        (
            game.match_id,
            game.player_a,
            game.player_b,
            game.stake,
            game.fee_bps,
            game.opened_at,
            game.expires_at,
            game.rent_payer
        ),
        (7, alice.pubkey(), bob.pubkey(), STAKE, 1_000, now, now + 1_200, settle)
    );
    assert_eq!(h.svm.get_balance(&match_pda(7)), Some(h.rent(sizes::MATCH) + 2 * STAKE));
    assert_eq!(h.svm.get_balance(&la), Some(held.0 - STAKE));
    assert_eq!(h.svm.get_balance(&lb), Some(held.1 - STAKE));
    // The server pays the match rent and the fee (two Ed25519 signatures count too).
    assert_eq!(
        h.svm.get_balance(&settle),
        Some(server_before - h.rent(sizes::MATCH) - 3 * 5_000)
    );
    for p in [&alice, &bob] {
        let l = locker(&h, p)?;
        assert_eq!(
            (l.balance, l.active_match, l.last_match_id, l.last_opened_at),
            (SOL - STAKE, 7, 7, now)
        );
    }
    // Funds only moved from lockers into a match.
    assert_eq!(h.read::<Config>(&config_pda())?.total_user_funds, 2 * SOL);
    let emitted = events::<MatchOpened>(&outcome);
    assert_eq!(
        emitted
            .iter()
            .map(|e| (e.match_id, e.player_a, e.player_b, e.stake, e.expires_at))
            .collect::<Vec<_>>(),
        vec![(7, alice.pubkey(), bob.pubkey(), STAKE, now + 1_200)]
    );
    h.check_invariants()
}

#[test]
fn a_reused_acceptance_cannot_open_a_match_again() -> TestResult {
    let (mut h, alice, bob) = two_players()?;
    let args = terms(&h, 7, &alice, &bob);
    assert!(h.open_match(&alice, &bob, args).is_ok());
    h.end_match(7)?;
    // The same signed acceptances, sent again once the match is over.
    let outcome = h.open_match(&alice, &bob, args);
    assert_eq!(custom_error(&outcome), Some(code(FlickballError::MatchIdNotNew)));
    // Or under a new id: the signature no longer fits the terms.
    let message = acceptance(&args);
    let newer = OpenMatchArgs { match_id: 8, ..args };
    let outcome = send_as_server(
        &mut h,
        &newer,
        vec![
            accept(&alice, &message),
            accept(&bob, &message),
            open_match_ix(settle_authority().pubkey(), newer),
        ],
    );
    assert_eq!(custom_error(&outcome), Some(code(FlickballError::BadSignature)));
    h.check_invariants()
}

#[test]
fn mismatched_acceptances_are_refused() -> TestResult {
    let (mut h, alice, bob) = two_players()?;
    let carol = h.player(5 * SOL)?;
    let args = terms(&h, 7, &alice, &bob);
    let signed = |o: OpenMatchArgs| acceptance(&o);
    let cases = [
        ("other match", signed(OpenMatchArgs { match_id: 8, ..args })),
        (
            "other amount",
            signed(OpenMatchArgs {
                stake: STAKE + 1,
                ..args
            }),
        ),
        (
            "other player",
            signed(OpenMatchArgs {
                player_b: carol.pubkey(),
                ..args
            }),
        ),
        (
            "players swapped",
            signed(OpenMatchArgs {
                player_a: bob.pubkey(),
                player_b: alice.pubkey(),
                ..args
            }),
        ),
        ("other USD figure", signed(OpenMatchArgs { usd_cents: 101, ..args })),
        (
            "other deadline",
            signed(OpenMatchArgs {
                accept_by: args.accept_by + 1,
                ..args
            }),
        ),
        (
            "other network",
            flickball::instructions::acceptance_message(&flickball_tests::program_id(), 1, &args)
                .map(String::into_bytes)
                .map_err(|e| e.to_string())?,
        ),
        (
            "other program",
            flickball::instructions::acceptance_message(&anchor_lang::prelude::Pubkey::new_unique(), 2, &args)
                .map(String::into_bytes)
                .map_err(|e| e.to_string())?,
        ),
    ];
    let good = acceptance(&args);
    for (case, wrong) in cases {
        // Bob signs the wrong terms; Alice the right ones (and the other way round).
        for (a_msg, b_msg) in [(&good, &wrong), (&wrong, &good)] {
            let outcome = send_as_server(
                &mut h,
                &args,
                vec![
                    accept(&alice, a_msg),
                    accept(&bob, b_msg),
                    open_match_ix(settle_authority().pubkey(), args),
                ],
            );
            assert_eq!(
                custom_error(&outcome),
                Some(code(FlickballError::BadSignature)),
                "{case}"
            );
        }
    }
    nothing_locked(&h, &alice, &bob, 7)?;
    h.check_invariants()
}

#[test]
fn forged_acceptances_are_refused() -> TestResult {
    let (mut h, alice, bob) = two_players()?;
    let mallory = Keypair::new();
    let args = terms(&h, 7, &alice, &bob);
    let message = acceptance(&args);
    let server = settle_authority().pubkey();

    // Mallory signs in Bob's place with her own key: wrong signer.
    let outcome = send_as_server(
        &mut h,
        &args,
        vec![
            accept(&alice, &message),
            accept(&mallory, &message),
            open_match_ix(server, args),
        ],
    );
    assert_eq!(custom_error(&outcome), Some(code(FlickballError::BadSignature)));

    // Mallory's signature presented as Bob's: the Ed25519 program rejects it.
    let fake: [u8; 64] = mallory.sign_message(&message).into();
    let outcome = send_as_server(
        &mut h,
        &args,
        vec![
            accept(&alice, &message),
            ed25519_ix(&bob.pubkey(), &fake, &message),
            open_match_ix(server, args),
        ],
    );
    assert!(outcome.is_err());

    // Only one acceptance, or none.
    let outcome = send_as_server(
        &mut h,
        &args,
        vec![accept(&alice, &message), open_match_ix(server, args)],
    );
    assert_eq!(custom_error(&outcome), Some(code(FlickballError::BadSignature)));
    let outcome = send_as_server(&mut h, &args, vec![open_match_ix(server, args)]);
    assert_eq!(custom_error(&outcome), Some(code(FlickballError::BadSignature)));

    // Both acceptances but in the wrong order.
    let outcome = send_as_server(
        &mut h,
        &args,
        vec![
            accept(&bob, &message),
            accept(&alice, &message),
            open_match_ix(server, args),
        ],
    );
    assert_eq!(custom_error(&outcome), Some(code(FlickballError::BadSignature)));

    nothing_locked(&h, &alice, &bob, 7)?;
    h.check_invariants()
}

#[test]
fn ed25519_instructions_laid_out_to_cheat_are_refused() -> TestResult {
    let (mut h, alice, bob) = two_players()?;
    let args = terms(&h, 7, &alice, &bob);
    let message = acceptance(&args);
    let server = settle_authority().pubkey();
    let alice_ix = accept(&alice, &message);
    let bob_ix = accept(&bob, &message);

    let mut tampered = Vec::new();
    // Two signatures in one instruction.
    let mut two = bob_ix.clone();
    if let Some(count) = two.data.first_mut() {
        *count = 2;
    }
    tampered.push(("two signatures", two));
    // Bob's instruction pointing entirely at Alice's (a valid signature by
    // Alice): the Ed25519 program accepts it, so only open_match stops it.
    let mut borrowed = bob_ix.clone();
    for field in [4usize, 8, 14] {
        if let Some(bytes) = borrowed.data.get_mut(field..field + 2) {
            bytes.copy_from_slice(&0u16.to_le_bytes());
        }
    }
    tampered.push(("all offsets at Alice's instruction", borrowed));
    // Each offset pointing at another instruction of the transaction.
    for (field, name) in [(4usize, "signature"), (8, "key"), (14, "message")] {
        let mut other = bob_ix.clone();
        if let Some(bytes) = other.data.get_mut(field..field + 2) {
            bytes.copy_from_slice(&0u16.to_le_bytes());
        }
        tampered.push((name, other));
    }
    // Offsets running past the end of the data.
    let mut past = bob_ix.clone();
    if let Some(bytes) = past.data.get_mut(12..14) {
        bytes.copy_from_slice(&u16::MAX.to_le_bytes());
    }
    tampered.push(("message past the end", past));
    // A different program with the same data.
    let mut not_ed25519 = bob_ix.clone();
    not_ed25519.program_id = anchor_lang::system_program::ID;
    tampered.push(("not the Ed25519 program", not_ed25519));

    for (case, ix) in tampered {
        let outcome = send_as_server(&mut h, &args, vec![alice_ix.clone(), ix, open_match_ix(server, args)]);
        // Refused either by the Ed25519 program (instruction 1) or by
        // open_match's own checks (instruction 2).
        match failed_at(&outcome) {
            Some(1) => {}
            Some(2) => assert_eq!(
                custom_error(&outcome),
                Some(code(FlickballError::BadSignature)),
                "{case}"
            ),
            other => panic!("{case}: {other:?} {outcome:?}"),
        }
    }
    // The borrowed signature in particular reaches open_match and is refused there.
    let mut borrowed = bob_ix.clone();
    for field in [4usize, 8, 14] {
        if let Some(bytes) = borrowed.data.get_mut(field..field + 2) {
            bytes.copy_from_slice(&0u16.to_le_bytes());
        }
    }
    let outcome = send_as_server(
        &mut h,
        &args,
        vec![alice_ix.clone(), borrowed, open_match_ix(server, args)],
    );
    assert_eq!(
        (failed_at(&outcome), custom_error(&outcome)),
        (Some(2), Some(code(FlickballError::BadSignature)))
    );

    // A valid instruction of another program where Bob's acceptance belongs.
    let transfer = anchor_lang::solana_program::system_instruction::transfer(&server, &bob.pubkey(), 1_000_000);
    let outcome = send_as_server(
        &mut h,
        &args,
        vec![alice_ix.clone(), transfer, open_match_ix(server, args)],
    );
    assert_eq!(
        (failed_at(&outcome), custom_error(&outcome)),
        (Some(2), Some(code(FlickballError::BadSignature)))
    );

    // The acceptances present but not right before open_match.
    let mut later = vec![alice_ix.clone(), bob_ix.clone()];
    later.push(anchor_lang::solana_program::system_instruction::transfer(
        &server,
        &alice.pubkey(),
        1_000_000,
    ));
    later.push(open_match_ix(server, args));
    let outcome = send_as_server(&mut h, &args, later);
    assert_eq!(custom_error(&outcome), Some(code(FlickballError::BadSignature)));

    nothing_locked(&h, &alice, &bob, 7)?;
    h.check_invariants()
}

#[test]
fn not_enough_in_either_locker_locks_nothing() -> TestResult {
    let (mut h, alice, bob) = two_players()?;
    for (a, b) in [(&alice, &bob), (&bob, &alice)] {
        let args = OpenMatchArgs {
            stake: SOL + 1,
            ..terms(&h, 7, a, b)
        };
        // Give the first player enough so only the second falls short.
        h.edit::<Locker>(&locker_pda(&a.pubkey()), |l| l.balance = 2 * SOL)?;
        let outcome = h.open_match(a, b, args);
        assert_eq!(custom_error(&outcome), Some(code(FlickballError::InsufficientBalance)));
        h.edit::<Locker>(&locker_pda(&a.pubkey()), |l| l.balance = SOL)?;
    }
    nothing_locked(&h, &alice, &bob, 7)?;
    // Exactly the whole balance is fine.
    let args = OpenMatchArgs {
        stake: SOL,
        ..terms(&h, 7, &alice, &bob)
    };
    assert!(h.open_match(&alice, &bob, args).is_ok());
    assert_eq!(locker(&h, &alice)?.balance, 0);
    h.check_invariants()
}

#[test]
fn a_player_cannot_play_against_themselves() -> TestResult {
    let (mut h, alice, _) = two_players()?;
    let args = terms(&h, 7, &alice, &alice);
    let outcome = h.open_match(&alice, &alice, args);
    // Both lockers are the same writable account: Anchor's duplicate check.
    assert_eq!(
        custom_error(&outcome),
        Some(anchor_lang::error::ErrorCode::ConstraintDuplicateMutableAccount as u32)
    );
    assert_eq!(locker(&h, &alice)?.balance, SOL);
    h.check_invariants()
}

#[test]
fn blocked_while_paused() -> TestResult {
    let (mut h, alice, bob) = two_players()?;
    h.edit::<Config>(&config_pda(), |c| c.paused = true)?;
    let outcome = h.open_match(&alice, &bob, terms(&h, 7, &alice, &bob));
    assert_eq!(custom_error(&outcome), Some(code(FlickballError::Paused)));
    h.edit::<Config>(&config_pda(), |c| c.paused = false)?;
    assert!(h.open_match(&alice, &bob, terms(&h, 7, &alice, &bob)).is_ok());
    h.check_invariants()
}

#[test]
fn only_the_settle_authority_can_open() -> TestResult {
    let (mut h, alice, bob) = two_players()?;
    let args = terms(&h, 7, &alice, &bob);
    let message = acceptance(&args);
    // Alice herself, with both valid acceptances.
    let outcome = h.send(
        &[
            accept(&alice, &message),
            accept(&bob, &message),
            open_match_ix(alice.pubkey(), args),
        ],
        &[&alice],
    );
    assert_eq!(custom_error(&outcome), Some(code(FlickballError::Unauthorized)));
    nothing_locked(&h, &alice, &bob, 7)?;
    h.check_invariants()
}

#[test]
fn zero_stake_or_match_id_is_refused() -> TestResult {
    let (mut h, alice, bob) = two_players()?;
    for args in [
        OpenMatchArgs {
            stake: 0,
            ..terms(&h, 7, &alice, &bob)
        },
        terms(&h, 0, &alice, &bob),
    ] {
        let outcome = h.open_match(&alice, &bob, args);
        assert_eq!(custom_error(&outcome), Some(code(FlickballError::ZeroAmount)));
    }
    h.check_invariants()
}

#[test]
fn the_acceptance_deadline_is_respected() -> TestResult {
    let (mut h, alice, bob) = two_players()?;
    let now = h.now();
    // One second late, and too far ahead.
    let late = OpenMatchArgs {
        accept_by: now - 1,
        ..terms(&h, 7, &alice, &bob)
    };
    assert_eq!(
        custom_error(&h.open_match(&alice, &bob, late)),
        Some(code(FlickballError::AcceptanceExpired))
    );
    let far = OpenMatchArgs {
        accept_by: now + MAX_ACCEPT_WINDOW_SECS + 1,
        ..terms(&h, 7, &alice, &bob)
    };
    assert_eq!(
        custom_error(&h.open_match(&alice, &bob, far)),
        Some(code(FlickballError::AcceptWindowTooLong))
    );
    // Exactly at each edge works.
    let edge = OpenMatchArgs {
        accept_by: now + MAX_ACCEPT_WINDOW_SECS,
        ..terms(&h, 7, &alice, &bob)
    };
    assert!(h.open_match(&alice, &bob, edge).is_ok());
    h.end_match(7)?;
    let at_deadline = OpenMatchArgs {
        accept_by: now + 30,
        ..terms(&h, 8, &alice, &bob)
    };
    h.advance(30);
    assert!(h.open_match(&alice, &bob, at_deadline).is_ok());
    h.check_invariants()
}

#[test]
fn busy_players_and_old_ids_are_refused() -> TestResult {
    let (mut h, alice, bob) = two_players()?;
    let carol = h.player(5 * SOL)?;
    h.send(
        &[deposit_ix(carol.pubkey(), locker_pda(&carol.pubkey()), SOL)],
        &[&carol],
    )
    .map_err(|e| format!("{e:?}"))?;
    assert!(h.open_match(&alice, &bob, terms(&h, 10, &alice, &bob)).is_ok());
    // Bob is in match 10.
    let outcome = h.open_match(&carol, &bob, terms(&h, 11, &carol, &bob));
    assert_eq!(custom_error(&outcome), Some(code(FlickballError::PlayerBusy)));
    h.end_match(10)?;
    // An id below Bob's last one, even though Carol's is new.
    let outcome = h.open_match(&carol, &bob, terms(&h, 9, &carol, &bob));
    assert_eq!(custom_error(&outcome), Some(code(FlickballError::MatchIdNotNew)));
    assert!(h.open_match(&carol, &bob, terms(&h, 11, &carol, &bob)).is_ok());
    h.check_invariants()
}

#[test]
fn a_missing_locker_is_refused() -> TestResult {
    let (mut h, alice, _) = two_players()?;
    let stranger = h.wallet(SOL)?;
    let outcome = h.open_match(&alice, &stranger, terms(&h, 7, &alice, &stranger));
    assert!(outcome.is_err());
    assert_eq!(locker(&h, &alice)?.balance, SOL);
    h.check_invariants()
}

#[test]
fn sol_sent_to_the_match_address_first_does_not_block_it() -> TestResult {
    let (mut h, alice, bob) = two_players()?;
    h.svm.airdrop(&match_pda(7), SOL).map_err(|e| format!("{e:?}"))?;
    assert!(h.open_match(&alice, &bob, terms(&h, 7, &alice, &bob)).is_ok());
    assert_eq!(h.read::<Match>(&match_pda(7))?.stake, STAKE);
    h.check_invariants()
}

#[test]
fn the_acceptance_names_the_configured_network() -> TestResult {
    let (mut h, alice, bob) = two_players()?;
    let server = settle_authority().pubkey();
    for (id, cluster) in [(1u64, 0u8), (2, 1)] {
        // Devnet, then mainnet: the text signed must name that network.
        h.edit::<Config>(&config_pda(), |c| c.cluster = cluster)?;
        let args = terms(&h, id, &alice, &bob);
        let text = flickball::instructions::acceptance_message(&flickball_tests::program_id(), cluster, &args)
            .map(String::into_bytes)
            .map_err(|e| e.to_string())?;
        let local = acceptance(&args);
        let outcome = send_as_server(
            &mut h,
            &args,
            vec![
                accept(&alice, &local),
                accept(&bob, &local),
                open_match_ix(server, args),
            ],
        );
        assert_eq!(
            custom_error(&outcome),
            Some(code(FlickballError::BadSignature)),
            "cluster {cluster}"
        );
        let outcome = send_as_server(
            &mut h,
            &args,
            vec![accept(&alice, &text), accept(&bob, &text), open_match_ix(server, args)],
        );
        assert!(outcome.is_ok(), "cluster {cluster}: {outcome:?}");
        h.end_match(id)?;
    }
    // A network code initialize would never store (forged Config).
    h.edit::<Config>(&config_pda(), |c| c.cluster = 9)?;
    let outcome = h.open_match(&alice, &bob, terms(&h, 3, &alice, &bob));
    assert_eq!(custom_error(&outcome), Some(code(FlickballError::BadCluster)));
    h.edit::<Config>(&config_pda(), |c| c.cluster = 2)?;
    h.check_invariants()
}
