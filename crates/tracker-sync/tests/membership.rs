//! The invitee's side of sharing (docs/sync-encryption.md, "Invitation" and
//! "Keyring record types for sharing"; docs/sync-wire-protocol.md, "Mailbox"
//! and "Shared project streams"; sharing design §6.2, §6.5 and §6.7):
//! reading the mailbox, accepting, declining, leaving and rejoining, and the
//! first shared project that syncs both ways, against the relay in process.

#![cfg(feature = "sharing")]
#![allow(clippy::expect_used)]

mod support;

use std::sync::{
    Arc, Mutex,
    atomic::{AtomicBool, AtomicUsize, Ordering},
};

use support::{BeforeFirstPush, InProcess, add_project, add_task, random, secrets, sharing::*};
use tracker_core::{OpKind, ProjectId};
use tracker_crypto::{
    EpochKeys, InvitationContent, InvitationHeader, KeyEpoch, ProjectKey, ProjectOpIdKey,
    verify_signature,
};
use tracker_proto::{
    Ciphertext, Invitation, InvitationId, InvitationSignature, KemAlg, KemCiphertext, PersonId,
    RosterEntry, RosterHash, RosterPush, RosterRecord, RosterSignature, Sequence, StreamId,
    SyncAccountId, device_certificate_frame,
};
use tracker_store::SharedRole;
use tracker_sync::{
    AcceptError, IncomingState, InvitationRef, Method, Request, Response, SecretStore, SenderCheck,
    ShareCode, SkippedRecord, SyncError, Transport, TransportError,
};

const OTHER: [u8; 16] = [3; 16];

fn add(device: &mut Device, project: [u8; 16], title: &str) {
    add_task(&mut device.store, project, title);
}

/// Alice owns `PROJECT` with one task; Bob is invited and has seen it.
fn invited(relay: &InProcess) -> (Device, Device) {
    let mut alice = account(relay, 1);
    add(&mut alice, PROJECT, "Write the script");
    alice.sync(relay);
    let mut bob = invitee(relay, 2);
    alice.invite(relay, &bob.code()).expect("invite");
    bob.sync(relay);
    (alice, bob)
}

/// The type `04` records of a device's confirmed keyring.
fn shared_records(device: &Device) -> usize {
    device
        .keyring_types()
        .iter()
        .filter(|kind| **kind == 4)
        .count()
}

fn pending_proposals(device: &Device) -> usize {
    device
        .store
        .keyring_entries()
        .expect("entries")
        .iter()
        .filter(|entry| entry.seq.is_none())
        .count()
}

fn state_of(device: &mut Device, relay: &InProcess, id: &InvitationRef) -> Option<IncomingState> {
    device
        .engine(relay)
        .incoming_invitations()
        .expect("invitations")
        .into_iter()
        .find(|invitation| invitation.id == *id)
        .map(|invitation| invitation.state)
}

/// A refused acceptance wrote nothing: no keyring record or proposal, no
/// op, and the invitation is still seen and in the mailbox.
fn nothing_accepted(bob: &mut Device, relay: &InProcess, id: &InvitationRef) {
    assert_eq!(shared_records(bob), 0);
    assert_eq!(pending_proposals(bob), 0);
    assert_eq!(bob.count_ops(OpKind::MemberSet), 0);
    assert_eq!(state_of(bob, relay, id), Some(IncomingState::Seen));
    assert_eq!(mailbox(relay, bob).len(), 1);
}

#[test]
fn an_invitation_is_seen_listed_and_not_accepted_by_sync() {
    let relay = sharing_relay();
    let mut alice = account(&relay, 1);
    let mut bob = invitee(&relay, 2);
    alice.invite(&relay, &bob.code()).expect("invite");

    let synced = bob.sync(&relay);

    assert_eq!(synced.sharing.new_invitations.len(), 1);
    let listed = bob.seen_invitations(&relay);
    assert_eq!(listed.len(), 1);
    let invitation = &listed[0];
    assert_eq!(invitation.sender_code, alice.code(), "the full sender code");
    assert!(!invitation.known_sender);
    let content = invitation.content.as_ref().expect("it opens");
    assert_eq!(content.project, project());
    assert_eq!(content.project_name, PROJECT_NAME);
    assert_eq!(content.owner_name, "Ray");
    assert_eq!(content.epochs, 1);
    assert_eq!(shared_records(&bob), 0, "nothing is accepted by itself");
    assert_eq!(mailbox(&relay, &bob).len(), 1);
    let again = bob.sync(&relay);
    assert!(again.sharing.new_invitations.is_empty(), "seen once");
}

#[test]
fn invite_accept_and_both_people_see_each_others_changes() {
    let relay = sharing_relay();
    let mut alice = account(&relay, 1);
    add(&mut alice, PROJECT, "Write the script");
    alice.sync(&relay);
    let mut bob = invitee(&relay, 2);
    let mut bob_laptop = second_device(&relay, 2);
    alice.invite(&relay, &bob.code()).expect("invite");

    let accepted = bob.accept_from(&relay, &alice.code()).expect("accept");

    assert_eq!(accepted.project, project());
    assert_eq!(accepted.project_name, PROJECT_NAME);
    assert_eq!(accepted.owner_name, "Ray");
    assert_eq!(accepted.owner_code, alice.code());
    assert_eq!(accepted.tasks, 1);
    assert!(!accepted.already_joined);
    assert!(accepted.name_said);
    assert!(accepted.pull.faults.is_empty());
    assert_eq!(shared_records(&bob), 1);
    assert!(mailbox(&relay, &bob).is_empty(), "deleted once confirmed");
    assert_eq!(bob.titles(PROJECT), vec!["Write the script"]);
    assert_eq!(
        bob.store.shared_projects().expect("shared")[0].role,
        SharedRole::Joined { left: false }
    );

    add(&mut bob, PROJECT, "Record the voice-over");
    bob.sync(&relay);
    alice.sync(&relay);
    add(&mut alice, PROJECT, "Cut the trailer");
    alice.sync(&relay);
    bob.sync(&relay);
    // Bob's other device picks the project up from the keyring.
    bob_laptop.sync(&relay);
    add(&mut bob_laptop, PROJECT, "Upload");
    bob_laptop.sync(&relay);
    alice.sync(&relay);
    bob.sync(&relay);

    let expected = vec![
        "Cut the trailer",
        "Record the voice-over",
        "Upload",
        "Write the script",
    ];
    for (who, device) in [
        ("Alice", &alice),
        ("Bob", &bob),
        ("Bob's laptop", &bob_laptop),
    ] {
        assert_eq!(device.titles(PROJECT), expected, "{who}");
    }
    let roster = alice
        .engine(&relay)
        .roster(project())
        .expect("roster")
        .expect("shared");
    let bob_listed = &roster.people[1];
    assert_eq!(bob_listed.name.as_deref(), Some("Dana"));
    assert!(bob_listed.accepted);
    assert_eq!(bob.count_ops(OpKind::MemberSet), 2, "Ray's and Dana's");
    assert_eq!(shared_records(&bob_laptop), 1);
    assert!(bob_laptop.seen_invitations(&relay).is_empty());

    // The relay holds only ciphertext, each signed by a certified device of
    // the owner's or the member's account.
    let stream = alice.stream(&relay);
    let entries = relay.entries(*alice.account().as_bytes(), *stream.as_bytes());
    assert!(entries.len() >= 6);
    let devices = [&alice, &bob, &bob_laptop].map(|device| {
        let enrollment = device.store.enrollment().expect("read").expect("enrolled");
        let (_, id) = device.store.local_identity().expect("read").expect("id");
        (
            tracker_proto::DeviceId::from_bytes(*id.as_bytes()),
            enrollment,
        )
    });
    for entry in &entries {
        let envelope = &entry.envelope;
        let (_, enrollment) = devices
            .iter()
            .find(|(id, _)| *id == envelope.device)
            .expect("signed by one of the devices");
        let account = SyncAccountId::from_bytes(enrollment.account_id);
        verify_signature(
            &enrollment.account_key,
            &device_certificate_frame(
                account,
                envelope.device,
                tracker_proto::DeviceKey::from_bytes(enrollment.device_key),
            ),
            &enrollment.certificate,
        )
        .expect("a certified device");
        let header = envelope
            .header(alice.account())
            .expect("the owner's header");
        verify_signature(
            &enrollment.device_key,
            &header.signature_frame(&envelope.ciphertext),
            envelope.sig.as_bytes(),
        )
        .expect("signed by that device");
        let ciphertext = envelope.ciphertext.as_bytes();
        for title in &expected {
            assert!(
                !ciphertext
                    .windows(title.len())
                    .any(|window| window == title.as_bytes()),
                "only ciphertext"
            );
        }
    }
}

#[test]
fn accepting_with_a_known_sender_needs_no_code() {
    let relay = sharing_relay();
    let mut alice = account(&relay, 1);
    let mut bob = invitee(&relay, 2);
    alice.invite(&relay, &bob.code()).expect("invite");
    bob.accept_from(&relay, &alice.code()).expect("accept");
    add_project(&mut alice.store, OTHER, "Podcast");
    alice.sync(&relay);
    alice
        .engine(&relay)
        .invite(
            ProjectId::from_bytes(OTHER),
            &bob.code(),
            Some("Ray"),
            &mut random(),
            now(),
        )
        .expect("invite");
    bob.sync(&relay);
    let listed = bob.seen_invitations(&relay);
    assert!(listed[0].known_sender);

    let accepted = bob
        .accept(&relay, &listed[0].id, SenderCheck::KnownOwner)
        .expect("a known owner");

    assert_eq!(accepted.project, ProjectId::from_bytes(OTHER));
    assert_eq!(shared_records(&bob), 2);
}

#[test]
fn accepting_an_unverified_sender_needs_the_explicit_choice() {
    let relay = sharing_relay();
    let (_alice, mut bob) = invited(&relay);
    let id = bob.invitation(&relay);

    let refused = bob
        .accept(&relay, &id, SenderCheck::KnownOwner)
        .expect_err("not verified");
    assert!(matches!(refused, AcceptError::SenderNotVerified { .. }));
    nothing_accepted(&mut bob, &relay, &id);

    bob.accept(&relay, &id, SenderCheck::Unverified)
        .expect("explicitly unverified");
    assert_eq!(shared_records(&bob), 1);
}

#[test]
fn another_share_code_than_the_senders_is_refused() {
    let relay = sharing_relay();
    let (alice, mut bob) = invited(&relay);
    let carol = invitee(&relay, 3);
    let id = bob.invitation(&relay);

    let refused = bob
        .accept(&relay, &id, SenderCheck::ShareCode(&carol.code()))
        .expect_err("another code");

    match refused {
        AcceptError::SenderMismatch { sender } => assert_eq!(sender, alice.code()),
        other => panic!("{other}"),
    }
    nothing_accepted(&mut bob, &relay, &id);
}

#[test]
fn a_name_is_needed_before_any_request() {
    let relay = sharing_relay();
    let (_alice, mut bob) = invited(&relay);
    let id = bob.invitation(&relay);
    let counting = support::Counting {
        inner: relay.clone(),
        path: "/",
        count: AtomicUsize::new(0),
    };

    let mut engine = bob.engine(&counting);
    let check = SenderCheck::Unverified;
    assert!(matches!(
        engine.accept(&id, check, None, &mut random(), now()),
        Err(AcceptError::NoDisplayName)
    ));
    assert!(matches!(
        engine.accept(&id, check, Some("Da\tna"), &mut random(), now()),
        Err(AcceptError::InvalidDisplayName(_))
    ));
    drop(engine);
    assert_eq!(counting.count.load(Ordering::SeqCst), 0);
}

/// Rewrites each invitation in the mailbox's answers.
struct MailboxRewrite<T> {
    inner: T,
    rewrite: Box<dyn Fn(&mut serde_json::Value)>,
}

impl<T: Transport> Transport for MailboxRewrite<T> {
    fn send(&self, request: Request<'_>) -> Result<Response, TransportError> {
        let read = request.method == Method::Get && request.path.starts_with("/v1/mailbox");
        let mut response = self.inner.send(request)?;
        if read && response.status == 200 {
            let mut body: serde_json::Value = serde_json::from_slice(&response.body).expect("JSON");
            (self.rewrite)(&mut body);
            response.body = serde_json::to_vec(&body).expect("JSON");
        }
        Ok(response)
    }
}

/// Changes one character of a base64url field.
fn flip(value: &mut serde_json::Value) {
    let text = value.as_str().expect("a string");
    let first = if text.starts_with('A') { 'B' } else { 'A' };
    *value = serde_json::Value::String(format!("{first}{}", &text[1..]));
}

/// Bob sees the invitation as the relay alters `field` with `alter`, then
/// accepts it with `check`.
fn altered(
    field: &'static str,
    alter: impl Fn(&mut serde_json::Value, &Accounts) + 'static,
    check: impl Fn(&Accounts) -> Option<ShareCode>,
) -> AcceptError {
    let relay = sharing_relay();
    let mut alice = account(&relay, 1);
    let mut bob = invitee(&relay, 2);
    let carol = invitee(&relay, 3);
    let accounts = Accounts {
        alice: alice.account(),
        bob: bob.account(),
        carol: carol.account(),
    };
    alice.invite(&relay, &bob.code()).expect("invite");
    let rewriting = MailboxRewrite {
        inner: relay.clone(),
        rewrite: Box::new(move |body| {
            for invitation in body["invitations"].as_array_mut().expect("items") {
                alter(&mut invitation[field], &accounts);
            }
        }),
    };
    bob.sync(&rewriting);
    let id = bob.invitation(&relay);
    let code = check(&accounts);
    let check = match &code {
        Some(code) => SenderCheck::ShareCode(code),
        None => SenderCheck::Unverified,
    };

    let error = bob
        .accept(&relay, &id, check)
        .expect_err("an altered invitation");

    assert_eq!(shared_records(&bob), 0, "{field}: {error}");
    assert_eq!(pending_proposals(&bob), 0, "{field}");
    assert_eq!(state_of(&mut bob, &relay, &id), Some(IncomingState::Seen));
    assert_eq!(
        mailbox(&relay, &bob).len(),
        1,
        "{field}: left in the mailbox"
    );
    error
}

#[derive(Clone, Copy)]
struct Accounts {
    alice: SyncAccountId,
    bob: SyncAccountId,
    carol: SyncAccountId,
}

fn account_json(account: SyncAccountId) -> serde_json::Value {
    serde_json::to_value(account).expect("JSON")
}

fn alices(accounts: &Accounts) -> Option<ShareCode> {
    Some(ShareCode::from(accounts.alice))
}

#[test]
fn step_1_refuses_a_malformed_invitation_an_unknown_alg_another_recipient_and_its_own_account() {
    let error = altered("v", |value, _| *value = 2.into(), alices);
    assert!(matches!(error, AcceptError::Malformed(_)), "{error}");
    let error = altered("alg", |value, _| *value = 2.into(), alices);
    assert!(
        matches!(error, AcceptError::UnsupportedAlgorithm(2)),
        "{error}"
    );
    let error = altered(
        "to",
        |value, accounts| *value = account_json(accounts.carol),
        alices,
    );
    assert!(matches!(error, AcceptError::WrongRecipient), "{error}");
    let error = altered(
        "from",
        |value, accounts| *value = account_json(accounts.bob),
        |_| None,
    );
    assert!(matches!(error, AcceptError::OwnSender), "{error}");
}

#[test]
fn step_2_refuses_a_sender_that_is_not_the_code_given() {
    let error = altered(
        "from",
        |value, accounts| *value = account_json(accounts.carol),
        alices,
    );
    assert!(
        matches!(error, AcceptError::SenderMismatch { .. }),
        "{error}"
    );
}

#[test]
fn step_3_refuses_a_roster_that_does_not_list_this_account() {
    // An unverified sender who is not the roster's owner has no roster.
    let error = altered(
        "from",
        |value, accounts| *value = account_json(accounts.carol),
        |_| None,
    );
    assert!(matches!(error, AcceptError::NotOnRoster), "{error}");
    let error = altered("stream", |value, _| flip(value), alices);
    assert!(matches!(error, AcceptError::NotOnRoster), "{error}");
}

#[test]
fn step_4_refuses_a_device_the_owner_did_not_certify_and_a_bad_signature() {
    let error = altered("device", |value, _| flip(value), alices);
    assert!(
        matches!(error, AcceptError::SenderDeviceNotCertified),
        "{error}"
    );
    for field in ["id", "kem_ct", "ciphertext", "sig"] {
        let error = altered(field, |value, _| flip(value), alices);
        assert!(
            matches!(error, AcceptError::BadSignature),
            "{field}: {error}"
        );
    }
}

#[test]
fn step_3_refuses_a_roster_the_relay_altered() {
    let relay = sharing_relay();
    let (alice, mut bob) = invited(&relay);
    let id = bob.invitation(&relay);
    let tampering = RosterTampering {
        inner: relay.clone(),
    };

    let error = bob
        .accept(&tampering, &id, SenderCheck::ShareCode(&alice.code()))
        .expect_err("a tampered roster");

    assert!(matches!(error, AcceptError::Roster(_)), "{error}");
    nothing_accepted(&mut bob, &relay, &id);
    assert!(
        bob.store
            .roster_entries(
                tracker_core::SyncAccountId::from_bytes(*alice.account().as_bytes()),
                invitation_stream(&bob).as_bytes()
            )
            .expect("entries")
            .is_empty(),
        "nothing of the roster is stored before acceptance"
    );
}

/// Changes the signature of each roster entry pulled after entry 1.
struct RosterTampering<T> {
    inner: T,
}

impl<T: Transport> Transport for RosterTampering<T> {
    fn send(&self, request: Request<'_>) -> Result<Response, TransportError> {
        let pull = request.method == Method::Get && request.path.contains("/roster?");
        let mut response = self.inner.send(request)?;
        if pull && response.status == 200 {
            let mut body: serde_json::Value = serde_json::from_slice(&response.body).expect("JSON");
            for entry in body["entries"]
                .as_array_mut()
                .expect("entries")
                .iter_mut()
                .skip(1)
            {
                flip(&mut entry["sig"]);
            }
            response.body = serde_json::to_vec(&body).expect("JSON");
        }
        Ok(response)
    }
}

/// What Alice's device signs and sends by hand, as a hostile or buggy
/// client of the owner could: roster entries for `stream` and an
/// invitation to Bob.
struct Crafted {
    stream: StreamId,
    /// Bob's person ID on the roster.
    person: PersonId,
    project: [u8; 16],
    /// Epochs in the invitation, all with key `[epoch; 32]`.
    epochs: u32,
    /// Whether to write the roster; a project already shared has one.
    roster: bool,
}

fn craft(relay: &InProcess, alice: &Device, bob: &Device, crafted: &Crafted) {
    let token = sign_in(relay, alice);
    let keys = secrets(alice.home.path())
        .load()
        .expect("load")
        .expect("secrets");
    let enrollment = alice.store.enrollment().expect("read").expect("enrolled");
    let (_, device) = alice.store.local_identity().expect("read").expect("id");
    let device = tracker_proto::DeviceId::from_bytes(*device.as_bytes());
    if crafted.roster {
        let bob_key = bob.store.enrollment().expect("read").expect("enrolled");
        let records = [
            RosterRecord::Owner {
                account_key: tracker_proto::AccountKey::from_bytes(enrollment.account_key),
                person_id: PersonId::from_bytes(*alice.person().as_bytes()),
                epoch: 1,
            },
            RosterRecord::Member {
                account_id: bob.account(),
                account_key: tracker_proto::AccountKey::from_bytes(bob_key.account_key),
                person_id: crafted.person,
                epoch: 1,
            },
        ];
        let mut prev = RosterHash::from_bytes([0; 32]);
        for (at, record) in records.into_iter().enumerate() {
            let index = Sequence::new(at as u64 + 1).expect("index");
            let mut entry = RosterEntry {
                v: tracker_proto::VERSION,
                owner: alice.account(),
                stream: crafted.stream,
                index,
                prev,
                device,
                record: record.encode(),
                sig: RosterSignature::from_bytes([0; 64]),
            };
            entry.sig =
                RosterSignature::from_bytes(keys.device.sign(&entry.signature_frame().expect("v")));
            prev = entry.chain_hash().expect("hash");
            let _: RosterEntry = call(
                relay,
                Method::Post,
                &format!(
                    "/v1/accounts/{}/streams/{}/roster",
                    alice.account(),
                    crafted.stream
                ),
                Some(serde_json::to_vec(&RosterPush {
                    entry,
                    if_head: Sequence::new(at as u64).expect("head"),
                    returned: false,
                })),
                Some(&token),
            )
            .expect("roster entry");
        }
    }
    let mut invite_id = [0; 32];
    getrandom::fill(&mut invite_id).expect("random");
    let header = InvitationHeader {
        sender_account: *alice.account().as_bytes(),
        recipient_account: *bob.account().as_bytes(),
        project_stream: *crafted.stream.as_bytes(),
        invite_id,
        alg: 1,
        device: *device.as_bytes(),
    };
    let keys_of = (1..=crafted.epochs)
        .map(|epoch| ProjectKey::from_bytes([u8::try_from(epoch).expect("few"); 32]))
        .collect();
    let content = InvitationContent {
        project_id: crafted.project,
        op_id_key: ProjectOpIdKey::from_bytes([5; 32]),
        keys: EpochKeys::new(keys_of).expect("keys"),
        project_name: "Crafted".to_owned(),
        owner_name: "Ray".to_owned(),
    };
    let sealed = content
        .seal(&header, &bob.seed().public_key(), &mut random())
        .expect("seal");
    let invitation = Invitation {
        v: tracker_proto::VERSION,
        id: InvitationId::from_bytes(invite_id),
        from: alice.account(),
        to: bob.account(),
        stream: crafted.stream,
        alg: KemAlg::new(1).expect("alg"),
        device,
        kem_ct: KemCiphertext::try_from(sealed.kem_ct().to_vec()).expect("kem_ct"),
        ciphertext: Ciphertext::try_from(sealed.ciphertext().to_vec()).expect("ciphertext"),
        sig: InvitationSignature::from_bytes(sealed.sign(&keys.device)),
    };
    let _: Invitation = call(
        relay,
        Method::Post,
        &format!("/v1/accounts/{}/mailbox", bob.account()),
        Some(serde_json::to_vec(&invitation)),
        Some(&token),
    )
    .expect("posted");
}

fn random_stream() -> StreamId {
    let mut bytes = [0; 32];
    getrandom::fill(&mut bytes).expect("random");
    StreamId::from_bytes(bytes)
}

/// Alice crafts an invitation; Bob sees it and accepts it with her code.
fn accept_crafted(
    setup: impl FnOnce(&mut Device, &mut Device, &InProcess) -> Crafted,
) -> (AcceptError, Device, InProcess) {
    let relay = sharing_relay();
    let mut alice = account(&relay, 1);
    let mut bob = invitee(&relay, 2);
    let crafted = setup(&mut alice, &mut bob, &relay);
    craft(&relay, &alice, &bob, &crafted);
    bob.sync(&relay);
    let id = bob
        .seen_invitations(&relay)
        .into_iter()
        .find(|seen| seen.id.stream == *crafted.stream.as_bytes())
        .expect("seen")
        .id;
    let keyring_before = bob.keyring_types();

    let error = bob
        .accept(&relay, &id, SenderCheck::ShareCode(&alice.code()))
        .expect_err("refused");

    assert_eq!(bob.keyring_types(), keyring_before, "{error}");
    assert_eq!(pending_proposals(&bob), 0, "{error}");
    assert_eq!(state_of(&mut bob, &relay, &id), Some(IncomingState::Seen));
    (error, bob, relay)
}

fn plain(bob: &Device) -> Crafted {
    Crafted {
        stream: random_stream(),
        person: PersonId::from_bytes(*bob.person().as_bytes()),
        project: [8; 16],
        epochs: 1,
        roster: true,
    }
}

#[test]
fn a_crafted_invitation_that_meets_every_check_is_accepted() {
    let relay = sharing_relay();
    let mut alice = account(&relay, 1);
    let mut bob = invitee(&relay, 2);
    let crafted = plain(&bob);
    craft(&relay, &alice, &bob, &crafted);
    bob.sync(&relay);
    let id = bob.invitation(&relay);

    let accepted = bob
        .accept(&relay, &id, SenderCheck::ShareCode(&alice.code()))
        .expect("the crafting is right");

    assert_eq!(accepted.project, ProjectId::from_bytes([8; 16]));
    assert!(!accepted.name_said, "the project has no ops on the relay");
    let _ = &mut alice;
}

#[test]
fn step_3_refuses_a_roster_that_lists_this_account_with_another_person() {
    let (error, _, _) = accept_crafted(|_, bob, _| Crafted {
        person: PersonId::from_bytes([7; 16]),
        ..plain(bob)
    });
    assert!(matches!(error, AcceptError::RosterPerson), "{error}");
}

#[test]
fn step_5_refuses_epochs_that_do_not_end_at_the_roster_epoch() {
    let (error, _, _) = accept_crafted(|_, bob, _| Crafted {
        epochs: 2,
        ..plain(bob)
    });
    assert!(
        matches!(
            error,
            AcceptError::Unreadable(tracker_crypto::InvitationError::RosterEpoch)
        ),
        "{error}"
    );
}

#[test]
fn step_6_refuses_the_keyring_stream_and_a_project_or_stream_already_held() {
    let (error, _, _) = accept_crafted(|_, bob, _| {
        let keyring = bob
            .store
            .enrollment()
            .expect("read")
            .expect("enrolled")
            .keyring_stream;
        Crafted {
            stream: StreamId::from_bytes(keyring),
            ..plain(bob)
        }
    });
    assert!(matches!(error, AcceptError::KeyringStream), "{error}");

    let (error, _, _) = accept_crafted(|_, bob, _| Crafted {
        project: INBOX,
        ..plain(bob)
    });
    assert!(matches!(error, AcceptError::ProjectHeld), "{error}");

    let (error, _, _) = accept_crafted(|_, bob, relay| {
        let inbox = bob
            .engine(relay)
            .project_key(&INBOX, KeyEpoch::FIRST)
            .expect("mapped")
            .0;
        Crafted {
            stream: StreamId::from_bytes(inbox),
            ..plain(bob)
        }
    });
    assert!(matches!(error, AcceptError::StreamHeld), "{error}");
}

#[test]
fn a_second_invitation_for_a_joined_project_with_other_keys_is_refused_without_a_keyring_error() {
    let (error, mut bob, relay) = accept_crafted(|alice, bob, relay| {
        alice.invite(relay, &bob.code()).expect("invite");
        bob.accept_from(relay, &alice.code()).expect("accept");
        Crafted {
            stream: alice.stream(relay),
            project: PROJECT,
            roster: false,
            ..plain(bob)
        }
    });
    assert!(matches!(error, AcceptError::AlreadyShared), "{error}");

    let synced = bob.sync(&relay);
    assert!(synced.pull.faults.is_empty());
    assert_eq!(shared_records(&bob), 1);
    let id = bob.invitation(&relay);
    bob.engine(&relay).decline(&id).expect("decline");
    assert!(mailbox(&relay, &bob).is_empty());
}

#[test]
fn the_same_invitation_again_for_a_joined_project_is_finished_by_sync() {
    let relay = sharing_relay();
    let (mut alice, mut bob) = invited(&relay);
    let id = bob.invitation(&relay);
    bob.accept(&relay, &id, SenderCheck::ShareCode(&alice.code()))
        .expect("accept");
    alice.invite(&relay, &bob.code()).expect("again");

    let synced = bob.sync(&relay);

    assert_eq!(synced.sharing.new_invitations.len(), 1);
    assert_eq!(synced.sharing.acceptances_finished, 1);
    assert!(mailbox(&relay, &bob).is_empty());
    assert_eq!(shared_records(&bob), 1);
    assert!(bob.seen_invitations(&relay).is_empty());
}

#[test]
fn two_devices_of_a_person_accepting_at_once_write_one_record() {
    let relay = Arc::new(sharing_relay());
    let (alice, mut bob) = invited(relay.as_ref());
    let laptop = Arc::new(Mutex::new(second_device(relay.as_ref(), 2)));
    let id = bob.invitation(relay.as_ref());
    let code = alice.code();
    let racing = BeforeFirstPush {
        inner: Arc::clone(&relay),
        hook: Mutex::new(Some(Box::new({
            let (relay, laptop, code) = (Arc::clone(&relay), Arc::clone(&laptop), code);
            move || {
                let mut laptop = laptop.lock().expect("device");
                let accepted = laptop
                    .accept(relay.as_ref(), &id, SenderCheck::ShareCode(&code))
                    .expect("the laptop wins the race");
                assert!(!accepted.already_joined);
            }
        }))),
    };

    let accepted = bob
        .accept(&racing, &id, SenderCheck::ShareCode(&code))
        .expect("the loser finds the same record");

    assert!(accepted.already_joined);
    let mut laptop = laptop.lock().expect("device");
    laptop.sync(relay.as_ref());
    bob.sync(relay.as_ref());
    for device in [&bob, &*laptop] {
        assert_eq!(shared_records(device), 1);
        assert_eq!(pending_proposals(device), 0);
        assert_eq!(device.titles(PROJECT), vec!["Write the script"]);
    }
    assert!(mailbox(relay.as_ref(), &bob).is_empty());
}

/// Interrupts an acceptance at one request, then lets a sync and a second
/// accept call finish it, and checks that nothing was done twice.
fn interrupted(
    method: Method,
    path: impl Fn(&mut Device, &Device) -> String,
    skip: usize,
    after_sending: bool,
) {
    let relay = sharing_relay();
    let (mut alice, mut bob) = invited(&relay);
    let id = bob.invitation(&relay);
    let path = path(&mut bob, &alice);
    let failing = Failing {
        inner: relay.clone(),
        method,
        path: path.clone(),
        skip: AtomicUsize::new(skip),
        after_sending,
        failed: AtomicBool::new(false),
    };

    let error = bob
        .accept(&failing, &id, SenderCheck::ShareCode(&alice.code()))
        .expect_err("interrupted");
    assert!(
        matches!(error, AcceptError::Sync(SyncError::Offline(_))),
        "{path}: {error}"
    );
    assert!(failing.failed.load(Ordering::SeqCst), "{path}: it failed");

    let synced = bob.sync(&relay);
    assert!(synced.pull.faults.is_empty(), "{path}");
    let accepted = bob
        .accept(&relay, &id, SenderCheck::ShareCode(&alice.code()))
        .expect("resumed");

    assert!(accepted.name_said, "{path}");
    assert_eq!(shared_records(&bob), 1, "{path}: one record");
    assert_eq!(pending_proposals(&bob), 0, "{path}");
    assert_eq!(
        state_of(&mut bob, &relay, &id),
        Some(IncomingState::Accepted)
    );
    assert!(mailbox(&relay, &bob).is_empty(), "{path}");
    assert_eq!(bob.titles(PROJECT), vec!["Write the script"], "{path}");
    let dana = bob
        .store
        .all_ops()
        .expect("ops")
        .iter()
        .filter(|op| op.kind == OpKind::MemberSet && op.actor.as_bytes() == bob.person().as_bytes())
        .count();
    assert_eq!(dana, 1, "{path}: the name is said once");
    alice.sync(&relay);
    let roster = alice
        .engine(&relay)
        .roster(project())
        .expect("roster")
        .expect("shared");
    assert_eq!(roster.people[1].name.as_deref(), Some("Dana"), "{path}");
    assert!(bob.sync(&relay).sharing.names_unsaid.is_empty(), "{path}");
}

/// Fails one request of `method` whose path contains `path`, after letting
/// `skip` of them through.
struct Failing<T> {
    inner: T,
    method: Method,
    path: String,
    skip: AtomicUsize,
    after_sending: bool,
    failed: AtomicBool,
}

impl<T: Transport> Transport for Failing<T> {
    fn send(&self, request: Request<'_>) -> Result<Response, TransportError> {
        if request.method == self.method
            && request.path.contains(&self.path)
            && !self.failed.load(Ordering::SeqCst)
        {
            if self.skip.load(Ordering::SeqCst) > 0 {
                self.skip.fetch_sub(1, Ordering::SeqCst);
            } else {
                self.failed.store(true, Ordering::SeqCst);
                if self.after_sending {
                    let _ = self.inner.send(request);
                }
                return Err(TransportError::Offline("connection dropped".to_owned()));
            }
        }
        self.inner.send(request)
    }
}

fn keyring_ops(bob: &mut Device, _: &Device) -> String {
    let stream = bob
        .store
        .enrollment()
        .expect("read")
        .expect("enrolled")
        .keyring_stream;
    format!("/v1/streams/{}/ops", StreamId::from_bytes(stream))
}

fn project_stream(bob: &mut Device, alice: &Device) -> String {
    let stream = invitation_stream(bob);
    format!("/v1/accounts/{}/streams/{stream}", alice.account())
}

/// The stream of the invitation a device has seen.
fn invitation_stream(device: &Device) -> StreamId {
    StreamId::from_bytes(
        device
            .store
            .incoming_invitations()
            .expect("invitations")
            .first()
            .expect("an invitation")
            .stream,
    )
}

#[test]
fn an_acceptance_interrupted_before_its_record_is_appended_resumes() {
    interrupted(Method::Post, keyring_ops, 0, false);
}

#[test]
fn an_acceptance_interrupted_after_its_record_is_appended_resumes() {
    interrupted(Method::Post, keyring_ops, 0, true);
}

#[test]
fn an_acceptance_interrupted_reading_the_roster_after_its_record_resumes() {
    interrupted(Method::Get, |_, _| "/roster?".to_owned(), 1, false);
}

#[test]
fn an_acceptance_interrupted_before_the_mailbox_deletion_resumes() {
    interrupted(Method::Delete, |_, _| "/v1/mailbox/".to_owned(), 0, false);
}

#[test]
fn an_acceptance_interrupted_after_the_mailbox_deletion_resumes() {
    interrupted(Method::Delete, |_, _| "/v1/mailbox/".to_owned(), 0, true);
}

#[test]
fn an_acceptance_interrupted_pulling_the_project_resumes() {
    interrupted(
        Method::Get,
        |bob, alice| format!("{}?", project_stream(bob, alice)),
        0,
        false,
    );
}

#[test]
fn an_acceptance_interrupted_before_pushing_its_name_resumes() {
    interrupted(
        Method::Post,
        |bob, alice| format!("{}/ops", project_stream(bob, alice)),
        0,
        false,
    );
}

#[test]
fn an_acceptance_interrupted_after_pushing_its_name_resumes() {
    interrupted(
        Method::Post,
        |bob, alice| format!("{}/ops", project_stream(bob, alice)),
        0,
        true,
    );
}

#[test]
fn an_acceptance_interrupted_in_its_checks_resumes() {
    interrupted(Method::Get, |_, _| "/roster?".to_owned(), 0, false);
    interrupted(Method::Get, |_, _| "/devices/".to_owned(), 0, false);
}

#[test]
fn declining_deletes_the_invitation_and_writes_nothing_else() {
    let relay = sharing_relay();
    let (_alice, mut bob) = invited(&relay);
    let id = bob.invitation(&relay);
    let ops = bob.store.all_ops().expect("ops").len();

    bob.engine(&relay).decline(&id).expect("decline");

    assert!(mailbox(&relay, &bob).is_empty());
    assert_eq!(
        state_of(&mut bob, &relay, &id),
        Some(IncomingState::Declined)
    );
    assert_eq!(shared_records(&bob), 0);
    assert_eq!(pending_proposals(&bob), 0);
    assert_eq!(bob.store.all_ops().expect("ops").len(), ops);
    assert!(matches!(
        bob.accept(&relay, &id, SenderCheck::Unverified),
        Err(AcceptError::Declined)
    ));
    bob.engine(&relay)
        .decline(&id)
        .expect("declining again is harmless");
}

/// Alice and Bob share `PROJECT`, which Bob's laptop also syncs.
fn shared(relay: &InProcess) -> (Device, Device, Device) {
    let (alice, mut bob) = invited(relay);
    let mut laptop = second_device(relay, 2);
    let id = bob.invitation(relay);
    bob.accept(relay, &id, SenderCheck::ShareCode(&alice.code()))
        .expect("accept");
    laptop.sync(relay);
    assert_eq!(laptop.titles(PROJECT), vec!["Write the script"]);
    (alice, bob, laptop)
}

fn stream_entries(relay: &InProcess, alice: &mut Device) -> usize {
    let stream = alice.stream(relay);
    relay
        .entries(*alice.account().as_bytes(), *stream.as_bytes())
        .len()
}

#[test]
fn leaving_stops_sync_of_the_project_on_every_device_of_the_person() {
    let relay = sharing_relay();
    let (mut alice, mut bob, mut laptop) = shared(&relay);

    let left = bob
        .engine(&relay)
        .leave(project(), &mut random(), now())
        .expect("leave");

    assert_eq!(left.unsent, 0);
    assert_eq!(
        bob.keyring_types()
            .iter()
            .filter(|kind| **kind == 6)
            .count(),
        1
    );
    alice.sync(&relay);
    let roster = alice
        .engine(&relay)
        .roster(project())
        .expect("roster")
        .expect("shared");
    assert!(roster.people[1].left, "the flag tells the others");
    laptop.sync(&relay);
    for device in [&bob, &laptop] {
        assert_eq!(
            device.store.shared_projects().expect("shared")[0].role,
            SharedRole::Joined { left: true }
        );
    }

    add(&mut alice, PROJECT, "Cut the trailer");
    alice.sync(&relay);
    add(&mut bob, PROJECT, "Kept here");
    let stored = stream_entries(&relay, &mut alice);
    bob.sync(&relay);
    laptop.sync(&relay);

    for device in [&bob, &laptop] {
        assert!(
            !device
                .titles(PROJECT)
                .contains(&"Cut the trailer".to_owned()),
            "no more pulls"
        );
    }
    assert_eq!(stream_entries(&relay, &mut alice), stored, "no more pushes");
    assert_eq!(bob.titles(PROJECT), vec!["Kept here", "Write the script"]);
    assert_eq!(
        bob.store.outbox().expect("outbox").len(),
        1,
        "the local change waits"
    );
    let again = bob
        .engine(&relay)
        .leave(project(), &mut random(), now())
        .expect("leaving again");
    assert_eq!(again.unsent, 1);
    assert_eq!(
        bob.keyring_types()
            .iter()
            .filter(|kind| **kind == 6)
            .count(),
        1,
        "changes nothing"
    );
}

#[test]
fn rejoining_resumes_sync_where_it_stopped_on_every_device() {
    let relay = sharing_relay();
    let (mut alice, mut bob, mut laptop) = shared(&relay);
    bob.engine(&relay)
        .leave(project(), &mut random(), now())
        .expect("leave");
    add(&mut alice, PROJECT, "Cut the trailer");
    alice.sync(&relay);
    add(&mut bob, PROJECT, "Waited");
    bob.sync(&relay);

    laptop
        .engine(&relay)
        .rejoin(project(), &mut random(), now())
        .expect("rejoin");

    assert!(
        laptop
            .titles(PROJECT)
            .contains(&"Cut the trailer".to_owned()),
        "pulled from where it stopped"
    );
    bob.sync(&relay);
    alice.sync(&relay);
    let expected = vec!["Cut the trailer", "Waited", "Write the script"];
    assert_eq!(bob.titles(PROJECT), expected);
    assert_eq!(
        alice.titles(PROJECT),
        expected,
        "the waiting change is sent"
    );
    laptop.sync(&relay);
    assert_eq!(laptop.titles(PROJECT), expected);
    let roster = alice
        .engine(&relay)
        .roster(project())
        .expect("roster")
        .expect("shared");
    assert!(!roster.people[1].left);
    assert_eq!(
        bob.store.shared_projects().expect("shared")[0].role,
        SharedRole::Joined { left: false }
    );
    assert!(matches!(
        alice.engine(&relay).leave(project(), &mut random(), now()),
        Err(tracker_sync::SharingError::OwnProject)
    ));
}

#[test]
fn an_unknown_membership_state_is_kept_skipped_and_reported() {
    let relay = sharing_relay();
    let (mut alice, mut bob, _laptop) = shared(&relay);
    append_keyring_record(&relay, &bob, &[[6].as_slice(), &PROJECT, &[9]].concat());
    add(&mut alice, PROJECT, "Cut the trailer");
    alice.sync(&relay);

    let synced = bob.sync(&relay);

    assert_eq!(
        synced.sharing.skipped_records,
        vec![SkippedRecord::UnknownMembershipState {
            project: PROJECT,
            state: 9
        }]
    );
    assert!(bob.titles(PROJECT).contains(&"Cut the trailer".to_owned()));
}

#[test]
fn a_later_content_key_is_applied_as_the_next_epoch() {
    let relay = sharing_relay();
    let (_alice, mut bob, _laptop) = shared(&relay);
    append_keyring_record(
        &relay,
        &bob,
        &[[5].as_slice(), &PROJECT, &2_u32.to_be_bytes(), &[9; 32]].concat(),
    );

    let synced = bob.sync(&relay);

    assert!(synced.sharing.skipped_records.is_empty());
    let engine = bob.engine(&relay);
    let key = engine
        .project_key(&PROJECT, KeyEpoch::new(2).expect("epoch"))
        .expect("epoch 2")
        .1;
    assert_eq!(key.expose(), &[9; 32]);
}

#[test]
fn a_garbage_mailbox_item_is_reported_and_the_others_are_seen() {
    let relay = sharing_relay();
    let mut alice = account(&relay, 1);
    let mut bob = invitee(&relay, 2);
    alice.invite(&relay, &bob.code()).expect("invite");
    let garbage = MailboxRewrite {
        inner: relay.clone(),
        rewrite: Box::new(|body| {
            let items = body["invitations"].as_array_mut().expect("items");
            items.push(serde_json::json!({"garbage": true}));
            items.push(serde_json::json!("not even an object"));
        }),
    };

    let synced = bob.sync(&garbage);

    assert_eq!(synced.sharing.malformed_invitations.len(), 2);
    assert_eq!(synced.sharing.new_invitations.len(), 1);
    assert_eq!(bob.seen_invitations(&relay).len(), 1);
}

#[test]
fn no_content_key_or_op_id_key_of_a_joined_project_is_stored_in_clear() {
    let relay = sharing_relay();
    let (mut alice, bob, _laptop) = shared(&relay);
    let stream = alice.stream(&relay);
    let content_key = *alice
        .engine(&relay)
        .project_key(&PROJECT, KeyEpoch::FIRST)
        .expect("key")
        .1
        .expose();
    let op_id_key = *secrets(alice.home.path())
        .load()
        .expect("load")
        .expect("secrets")
        .op_id_key
        .for_stream(stream.as_bytes())
        .expose();

    let path = bob.home.path().join("tracker.sqlite3");
    let mut bytes = std::fs::read(&path).expect("database");
    if let Ok(wal) = std::fs::read(path.with_extension("sqlite3-wal")) {
        bytes.extend(wal);
    }
    for (what, secret) in [("content key", content_key), ("op-ID key", op_id_key)] {
        let base64 = serde_json::to_string(&StreamId::from_bytes(secret)).expect("JSON");
        let base64 = base64.trim_matches('"').as_bytes().to_vec();
        for form in [secret.to_vec(), base64] {
            assert!(
                !bytes.windows(form.len()).any(|window| window == form),
                "the {what} is stored in clear"
            );
        }
    }
}
