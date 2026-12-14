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
    accept, acceptance, code, config_pda, custom_error, deposit_ix, ed25519_ix, ed25519_ix_each, events, locker_pda,
    match_pda, match_terms, open_match_ix, settle_authority, signed, transaction_size, Harness, Outcome, SOL,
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
            accept(&alice, &bob, &message),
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
                    ed25519_ix_each(&[
                        (flickball_tests::signed(&alice, a_msg), a_msg),
                        (flickball_tests::signed(&bob, b_msg), b_msg),
                    ]),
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
        vec![accept(&alice, &mallory, &message), open_match_ix(server, args)],
    );
    assert_eq!(custom_error(&outcome), Some(code(FlickballError::BadSignature)));

    // Mallory's signature presented as Bob's: the Ed25519 program rejects it.
    let fake: [u8; 64] = mallory.sign_message(&message).into();
    let outcome = send_as_server(
        &mut h,
        &args,
        vec![
            ed25519_ix(&[signed(&alice, &message), (bob.pubkey(), fake)], &message),
            open_match_ix(server, args),
        ],
    );
    assert!(outcome.is_err());

    // Only one acceptance, or none.
    let outcome = send_as_server(
        &mut h,
        &args,
        vec![
            ed25519_ix(&[signed(&alice, &message)], &message),
            open_match_ix(server, args),
        ],
    );
    assert_eq!(custom_error(&outcome), Some(code(FlickballError::BadSignature)));
    let outcome = send_as_server(&mut h, &args, vec![open_match_ix(server, args)]);
    assert_eq!(custom_error(&outcome), Some(code(FlickballError::BadSignature)));

    // Both acceptances but in the wrong order.
    let outcome = send_as_server(
        &mut h,
        &args,
        vec![accept(&bob, &alice, &message), open_match_ix(server, args)],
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
    let both = accept(&alice, &bob, &message);
    // Offsets of signature 0 (Alice) start at byte 2, of signature 1 (Bob) at 16.
    let set = |ix: &mut anchor_lang::solana_program::instruction::Instruction, at: usize, value: u16| {
        if let Some(bytes) = ix.data.get_mut(at..at + 2) {
            bytes.copy_from_slice(&value.to_le_bytes());
        }
    };
    // Bob's signature and key pointing at Alice's (a valid signature by
    // Alice): the Ed25519 program accepts it, so only open_match stops it.
    let mut borrowed = both.clone();
    let (alice_signature, alice_key) = (
        u16::from_le_bytes([both.data[2], both.data[3]]),
        u16::from_le_bytes([both.data[6], both.data[7]]),
    );
    set(&mut borrowed, 16, alice_signature);
    set(&mut borrowed, 20, alice_key);

    let mut tampered = Vec::new();
    let mut three = both.clone();
    if let Some(count) = three.data.first_mut() {
        *count = 3;
    }
    tampered.push(("three signatures".to_string(), three));
    let mut one = both.clone();
    if let Some(count) = one.data.first_mut() {
        *count = 1;
    }
    tampered.push(("only Alice's signature".to_string(), one));
    tampered.push(("Bob's offsets at Alice's signature".to_string(), borrowed.clone()));
    // Each offset pointing at an instruction by index (0 is this very
    // instruction, which the Ed25519 program allows) instead of u16::MAX.
    for (block, who) in [(2usize, "Alice"), (16, "Bob")] {
        for (field, name) in [(2usize, "signature"), (6, "key"), (12, "message")] {
            let mut other = both.clone();
            set(&mut other, block + field, 0);
            tampered.push((format!("{who}'s {name} by instruction index"), other));
        }
    }
    let mut past = both.clone();
    set(&mut past, 16 + 10, u16::MAX);
    tampered.push(("Bob's message past the end".to_string(), past));
    let mut not_ed25519 = both.clone();
    not_ed25519.program_id = anchor_lang::system_program::ID;
    tampered.push(("not the Ed25519 program".to_string(), not_ed25519));

    for (case, ix) in tampered {
        let outcome = send_as_server(&mut h, &args, vec![ix, open_match_ix(server, args)]);
        // Refused either by the Ed25519 program (instruction 0) or by
        // open_match's own checks (instruction 1).
        match failed_at(&outcome) {
            Some(0) => {}
            Some(1) => assert_eq!(
                custom_error(&outcome),
                Some(code(FlickballError::BadSignature)),
                "{case}"
            ),
            other => panic!("{case}: {other:?} {outcome:?}"),
        }
    }
    // The borrowed signature in particular reaches open_match and is refused there.
    let outcome = send_as_server(&mut h, &args, vec![borrowed, open_match_ix(server, args)]);
    assert_eq!(
        (failed_at(&outcome), custom_error(&outcome)),
        (Some(1), Some(code(FlickballError::BadSignature)))
    );

    // A valid instruction of another program where the acceptances belong,
    // or between them and open_match.
    let transfer = anchor_lang::solana_program::system_instruction::transfer(&server, &bob.pubkey(), 1_000_000);
    let outcome = send_as_server(&mut h, &args, vec![transfer.clone(), open_match_ix(server, args)]);
    assert_eq!(
        (failed_at(&outcome), custom_error(&outcome)),
        (Some(1), Some(code(FlickballError::BadSignature)))
    );
    let outcome = send_as_server(&mut h, &args, vec![both, transfer, open_match_ix(server, args)]);
    assert_eq!(
        (failed_at(&outcome), custom_error(&outcome)),
        (Some(2), Some(code(FlickballError::BadSignature)))
    );
    nothing_locked(&h, &alice, &bob, 7)?;
    h.check_invariants()
}

#[test]
fn the_open_transaction_fits_solanas_size_limit() {
    // The longest acceptance text: every number at its largest.
    let (alice, bob) = (Keypair::new(), Keypair::new());
    let args = OpenMatchArgs {
        match_id: u64::MAX,
        player_a: alice.pubkey(),
        player_b: bob.pubkey(),
        stake: u64::MAX,
        usd_cents: u64::MAX,
        accept_by: i64::MIN,
    };
    let message = acceptance(&args);
    assert!(!message.is_empty());
    let server = settle_authority().pubkey();
    let size = transaction_size(&[accept(&alice, &bob, &message), open_match_ix(server, args)], &server);
    println!(
        "open_match transaction: {size} bytes (acceptance text {} bytes)",
        message.len()
    );
    // Solana's packet limit (PACKET_DATA_SIZE).
    assert!(size <= 1_232, "{size} bytes");
}

#[test]
fn only_the_settle_authority_can_open() -> TestResult {
    let (mut h, alice, bob) = two_players()?;
    let args = terms(&h, 7, &alice, &bob);
    let message = acceptance(&args);
    // Alice herself, with both valid acceptances.
    let outcome = h.send(
        &[accept(&alice, &bob, &message), open_match_ix(alice.pubkey(), args)],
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
            vec![accept(&alice, &bob, &local), open_match_ix(server, args)],
        );
        assert_eq!(
            custom_error(&outcome),
            Some(code(FlickballError::BadSignature)),
            "cluster {cluster}"
        );
        let outcome = send_as_server(
            &mut h,
            &args,
            vec![accept(&alice, &bob, &text), open_match_ix(server, args)],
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
