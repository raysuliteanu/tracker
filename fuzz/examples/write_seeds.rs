//! Writes valid inputs to `seeds/<target>/` for the targets that read ops, key
//! updates, relay messages and text, so that the fuzzer starts from the real
//! formats. Run it again after a format changes.

use std::{collections::BTreeSet, path::Path};

use jiff::civil::date;
use serde::Serialize;
use tracker_core::{
    AccountId, ActorId, AddTask, DeviceId, Hlc, LabelChange, Op, OpId, OpMeta, Priority, ProjectId,
    RankingMode, RecurrenceRule, SyncAccountId as CoreSyncAccountId, TaskId, TaskPatch, TaskStatus,
    View, add_dependency, add_project_with_key, add_task, archive_project, change_status,
    complete_task, fold, invite_member, remove_dependency, remove_member, rename_project,
    set_label, set_member_name, set_ranking_mode, set_task_fields,
};
use tracker_crypto::{EntropyError, KeyEpoch, KeyUpdateContent, ProjectKey, SecureRandom};
use tracker_fuzz::{
    KEY_UPDATE_PROJECT, id_bytes, key_update_header, key_update_seed, write_compact,
};
use tracker_proto::{
    Account, AccountKey, Action, Certificate, Challenge, ChallengeRequest, ChallengeResponse,
    Ciphertext, CreateAccount, CutManifest, CutPage, Device, DeviceCutManifest,
    DeviceId as WireDeviceId, DeviceKey, DeviceList, DeviceListEntry, DeviceListHash,
    DeviceListPull, DeviceListPush, DeviceListRecord, DeviceListSignature, DeviceManifest,
    DeviceRecord, DigestPage, Envelope, EnvelopeDigest, EnvelopeSignature, Error, ErrorCode, Info,
    Invitation, InvitationId, InvitationSignature, JoinDevice, KemAlg, KemKeyHash, KeyCheck,
    KeyUpdate, KeyUpdateId, KeyUpdateSignature, KeyUpdates, ManifestHash, PersonId, Proof, Push,
    RosterEntry, RosterHash, RosterPush, RosterRecord, RosterSignature, Sequence, Session,
    SessionRequest, SessionToken, Stream, StreamId, StreamKind, StreamList, SyncAccountId,
    WireOpId,
};

const PROJECT: ProjectId = ProjectId::from_bytes([1; 16]);
const OTHER_PROJECT: ProjectId = ProjectId::from_bytes([2; 16]);
const OWNER: AccountId = AccountId::from_bytes([1; 16]);
const MEMBER: AccountId = AccountId::from_bytes([2; 16]);
const TASK: TaskId = TaskId::from_bytes([0x11; 16]);
const BLOCKER: TaskId = TaskId::from_bytes([0x12; 16]);

fn main() {
    let seeds = Path::new(env!("CARGO_MANIFEST_DIR")).join("seeds");
    let write = |target: &str, name: &str, bytes: &[u8]| {
        let directory = seeds.join(target);
        std::fs::create_dir_all(&directory).expect("create the seed directory");
        std::fs::write(directory.join(name), bytes).expect("write a seed");
    };

    let history = history();
    let mut kinds = BTreeSet::new();
    for op in &history {
        let name = format!("{}.v{}", op.kind.as_str(), op.kind_ver);
        if kinds.insert(name.clone()) {
            write("op", &name, &op.to_cbor().expect("an op encodes"));
        }
    }
    write("fold", "history", &write_compact(&history));
    write("fold", "concurrent", &write_compact(&concurrent()));

    let content = KeyUpdateContent {
        project_id: KEY_UPDATE_PROJECT,
        epoch: KeyEpoch::new(2).expect("positive"),
        content_key: ProjectKey::from_bytes([11; 32]),
    };
    write("key_update", "plaintext", &content.encode());
    let header = key_update_header(content.epoch);
    let sealed = content
        .seal(&header, &key_update_seed().public_key(), &mut Counting(0))
        .expect("seal to the fixed seed");
    let sealed_input = [
        content.epoch.get().to_be_bytes().as_slice(),
        sealed.kem_ct(),
        sealed.ciphertext(),
    ]
    .concat();
    write("key_update", "sealed", &sealed_input);

    for (name, json) in requests() {
        write("relay_request", name, &json);
    }
    for (name, json) in responses() {
        write("relay_response", name, &json);
    }

    for (name, text) in [
        ("today", "today"),
        ("relative", "3d"),
        ("weekday", "fri"),
        ("iso", "2026-12-26"),
        ("day_month_year", "26-12-2026"),
        ("title", " Cafe\u{301} review "),
        ("label", "home"),
        ("key", "TRK"),
        ("task_name", "TRK-12.ab"),
        ("sequence", "9223372036854775807"),
        ("origin", "https://relay.example:8443"),
        ("origin_ipv6", "https://[2001:db8::1]"),
    ] {
        write("text", name, text.as_bytes());
    }
}

struct Counting(u8);

impl SecureRandom for Counting {
    fn fill(&mut self, destination: &mut [u8]) -> Result<(), EntropyError> {
        for byte in destination {
            *byte = self.0;
            self.0 = self.0.wrapping_add(1);
        }
        Ok(())
    }
}

/// Op metadata in the compact form's sets: `device` and `actor` from 0 to 3.
fn meta(id: u8, device: u8, actor: u8, wall_ms: u64) -> OpMeta {
    let device = DeviceId::from_bytes([device + 1; 16]);
    OpMeta {
        id: OpId::from_bytes(id_bytes(id)),
        device,
        actor: ActorId::from_bytes([actor + 1; 16]),
        hlc: Hlc::new(wall_ms, 0, device),
    }
}

fn new_task(task: TaskId, title: &str, recurrence: Option<RecurrenceRule>) -> AddTask {
    AddTask {
        project: PROJECT,
        task,
        title: title.to_owned(),
        notes: Some("Notes".to_owned()),
        due: Some(date(2026, 12, 28)),
        priority: Some(Priority::High),
        labels: BTreeSet::from(["home".to_owned()]),
        assignee: Some(OWNER),
        created: 1,
        recurrence,
    }
}

/// A log with every kind and version that commands write.
fn history() -> Vec<Op> {
    let mut ops: Vec<Op> = Vec::new();
    let mut next = 0;
    let mut step = |ops: &mut Vec<Op>, make: &dyn Fn(&View, u8, u64) -> Vec<Op>| {
        next += 1;
        let view = fold(ops).expect("a valid log folds");
        let made = make(&view, next, u64::from(next) * 10);
        next += u8::try_from(made.len()).expect("few ops") - 1;
        ops.extend(made);
    };
    step(&mut ops, &|view, id, at| {
        vec![
            add_project_with_key(
                view,
                PROJECT,
                "Work".into(),
                Some("WK"),
                OWNER,
                meta(id, 0, 0, at),
            )
            .expect("project"),
        ]
    });
    step(&mut ops, &|view, id, at| {
        vec![
            add_task(
                view,
                new_task(TASK, "Review", Some(RecurrenceRule::Daily)),
                meta(id, 0, 0, at),
            )
            .expect("task"),
        ]
    });
    step(&mut ops, &|view, id, at| {
        vec![add_task(view, new_task(BLOCKER, "Prepare", None), meta(id, 1, 0, at)).expect("task")]
    });
    step(&mut ops, &|view, id, at| {
        let patch = TaskPatch {
            title: Some("Weekly review".to_owned()),
            notes: Some(None),
            explicit_position: Some(Some("a0".to_owned())),
            ..TaskPatch::default()
        };
        vec![set_task_fields(view, TASK, patch, meta(id, 0, 0, at)).expect("edit")]
    });
    step(&mut ops, &|view, id, at| {
        vec![
            set_label(
                view,
                TASK,
                "urgent".into(),
                LabelChange::Add,
                meta(id, 1, 0, at),
            )
            .expect("label"),
        ]
    });
    step(&mut ops, &|view, id, at| {
        vec![
            set_label(
                view,
                TASK,
                "urgent".into(),
                LabelChange::Remove,
                meta(id, 0, 0, at),
            )
            .expect("label"),
        ]
    });
    step(&mut ops, &|view, id, at| {
        vec![add_dependency(view, TASK, BLOCKER, meta(id, 0, 0, at)).expect("dependency")]
    });
    step(&mut ops, &|view, id, at| {
        change_status(view, BLOCKER, TaskStatus::Active, at, meta(id, 1, 0, at)).expect("start")
    });
    step(&mut ops, &|view, id, at| {
        vec![remove_dependency(view, TASK, BLOCKER, meta(id, 0, 0, at)).expect("dependency")]
    });
    step(&mut ops, &|view, id, at| {
        complete_task(
            view,
            TASK,
            at,
            date(2026, 12, 28),
            meta(id, 0, 0, at),
            meta(id + 1, 0, 0, at + 1),
        )
        .expect("complete")
    });
    step(&mut ops, &|view, id, at| {
        let account = CoreSyncAccountId::from_bytes([3; 32]);
        vec![invite_member(view, PROJECT, MEMBER, account, meta(id, 0, 0, at)).expect("invite")]
    });
    step(&mut ops, &|view, id, at| {
        vec![set_member_name(view, PROJECT, "Dana".into(), meta(id, 2, 1, at)).expect("name")]
    });
    step(&mut ops, &|view, id, at| {
        let account = CoreSyncAccountId::from_bytes([3; 32]);
        vec![remove_member(view, PROJECT, MEMBER, account, meta(id, 0, 0, at)).expect("remove")]
    });
    step(&mut ops, &|view, id, at| {
        vec![
            rename_project(view, PROJECT, "Work things".into(), meta(id, 0, 0, at))
                .expect("rename"),
        ]
    });
    step(&mut ops, &|view, id, at| {
        vec![
            set_ranking_mode(view, PROJECT, RankingMode::Explicit, meta(id, 1, 0, at))
                .expect("ranking"),
        ]
    });
    step(&mut ops, &|view, id, at| {
        vec![archive_project(view, PROJECT, meta(id, 0, 0, at)).expect("archive")]
    });
    step(&mut ops, &|view, id, at| {
        vec![
            add_project_with_key(
                view,
                OTHER_PROJECT,
                "Home".into(),
                Some("HM"),
                OWNER,
                meta(id, 3, 0, at),
            )
            .expect("project"),
        ]
    });
    ops
}

/// Two devices that edit one task and link two tasks both ways at once.
fn concurrent() -> Vec<Op> {
    let mut ops = history()[..3].to_vec();
    let view = fold(&ops).expect("a valid log folds");
    let title = |name: &str, id, device| {
        let patch = TaskPatch {
            title: Some(name.to_owned()),
            ..TaskPatch::default()
        };
        set_task_fields(&view, TASK, patch, meta(id, device, 0, 500)).expect("edit")
    };
    ops.extend([
        title("Device A", 40, 0),
        title("Device B", 41, 1),
        add_dependency(&view, TASK, BLOCKER, meta(42, 0, 0, 600)).expect("dependency"),
        add_dependency(&view, BLOCKER, TASK, meta(43, 1, 0, 600)).expect("dependency"),
    ]);
    ops
}

fn json<T: Serialize>(value: &T) -> Vec<u8> {
    serde_json::to_vec(value).expect("a message encodes")
}

fn envelope() -> Envelope {
    Envelope {
        v: 1,
        stream: StreamId::from_bytes([1; 32]),
        op_id: WireOpId::from_bytes([2; 32]),
        key_epoch: 1,
        device: WireDeviceId::from_bytes([3; 16]),
        ciphertext: Ciphertext::try_from(vec![4; 64]).expect("a ciphertext's length"),
        sig: EnvelopeSignature::from_bytes([5; 64]),
    }
}

fn device() -> Device {
    Device {
        device_id: WireDeviceId::from_bytes([3; 16]),
        device_key: DeviceKey::from_bytes([6; 32]),
        certificate: Certificate::from_bytes([7; 64]),
    }
}

fn sequence(value: u64) -> Sequence {
    Sequence::new(value).expect("a small sequence")
}

fn roster_entry() -> RosterEntry {
    RosterEntry {
        v: 1,
        owner: SyncAccountId::from_bytes([1; 32]),
        stream: StreamId::from_bytes([2; 32]),
        index: sequence(2),
        prev: RosterHash::from_bytes([8; 32]),
        device: WireDeviceId::from_bytes([3; 16]),
        record: RosterRecord::Member {
            account_id: SyncAccountId::from_bytes([9; 32]),
            account_key: AccountKey::from_bytes([10; 32]),
            person_id: PersonId::from_bytes([11; 16]),
            epoch: 1,
        }
        .encode(),
        sig: RosterSignature::from_bytes([12; 64]),
    }
}

fn device_list_entry(record: DeviceListRecord) -> DeviceListEntry {
    DeviceListEntry {
        v: 1,
        account: SyncAccountId::from_bytes([1; 32]),
        index: sequence(1),
        prev: DeviceListHash::from_bytes([0; 32]),
        record: record.encode(),
        sig: DeviceListSignature::from_bytes([13; 64]),
    }
}

fn key_update() -> KeyUpdate {
    KeyUpdate {
        v: 1,
        id: KeyUpdateId::from_bytes([14; 32]),
        from: SyncAccountId::from_bytes([1; 32]),
        to: SyncAccountId::from_bytes([9; 32]),
        stream: StreamId::from_bytes([2; 32]),
        epoch: 2,
        alg: KemAlg::X_WING,
        kem_key: KemKeyHash::from_bytes([15; 32]),
        device: WireDeviceId::from_bytes([3; 16]),
        kem_ct: vec![16; 1120]
            .try_into()
            .expect("an X-Wing ciphertext's length"),
        ciphertext: Ciphertext::try_from(vec![17; 93]).expect("a ciphertext's length"),
        sig: KeyUpdateSignature::from_bytes([18; 64]),
    }
}

fn digests() -> Vec<EnvelopeDigest> {
    vec![
        EnvelopeDigest::from_bytes([19; 32]),
        EnvelopeDigest::from_bytes([20; 32]),
    ]
}

fn requests() -> Vec<(&'static str, Vec<u8>)> {
    let challenge = Challenge::from_bytes([21; 32]);
    let add = DeviceListRecord::Add {
        device_id: WireDeviceId::from_bytes([3; 16]),
        device_key: DeviceKey::from_bytes([6; 32]),
        time: 1_800_000_000,
    };
    vec![
        (
            "challenge",
            json(&ChallengeRequest {
                action: Action::Create,
                account_id: SyncAccountId::from_bytes([1; 32]),
                device_id: WireDeviceId::from_bytes([3; 16]),
                device_key: DeviceKey::from_bytes([6; 32]),
            }),
        ),
        (
            "create_account",
            json(&CreateAccount {
                challenge,
                proof: Proof::from_bytes([22; 64]),
                account_key: AccountKey::from_bytes([10; 32]),
                certificate: Certificate::from_bytes([7; 64]),
                invite_code: None,
            }),
        ),
        (
            "join_device",
            json(&JoinDevice {
                challenge,
                proof: Proof::from_bytes([22; 64]),
                certificate: Certificate::from_bytes([7; 64]),
            }),
        ),
        (
            "session",
            json(&SessionRequest {
                challenge,
                proof: Proof::from_bytes([22; 64]),
            }),
        ),
        (
            "push",
            json(&Push {
                envelopes: vec![envelope()],
                if_head: Some(sequence(0)),
            }),
        ),
        ("device_record", json(&DeviceRecord { device: device() })),
        (
            "roster_push",
            json(&RosterPush {
                entry: roster_entry(),
                if_head: sequence(1),
                returned: false,
            }),
        ),
        (
            "cut_manifest",
            json(&CutManifest {
                v: 1,
                owner: SyncAccountId::from_bytes([1; 32]),
                stream: StreamId::from_bytes([2; 32]),
                epoch: 1,
                digests: digests(),
            }),
        ),
        (
            "device_manifest",
            json(&DeviceManifest {
                v: 1,
                account: SyncAccountId::from_bytes([1; 32]),
                device: WireDeviceId::from_bytes([3; 16]),
                digests: digests(),
            }),
        ),
        (
            "device_cut_manifest",
            json(&DeviceCutManifest {
                v: 1,
                owner: SyncAccountId::from_bytes([1; 32]),
                stream: StreamId::from_bytes([2; 32]),
                account: SyncAccountId::from_bytes([9; 32]),
                device: WireDeviceId::from_bytes([3; 16]),
                digests: digests(),
            }),
        ),
        ("key_update", json(&key_update())),
        (
            "invitation",
            json(&Invitation {
                v: 1,
                id: InvitationId::from_bytes([26; 32]),
                from: SyncAccountId::from_bytes([1; 32]),
                to: SyncAccountId::from_bytes([9; 32]),
                stream: StreamId::from_bytes([2; 32]),
                alg: KemAlg::X_WING,
                device: WireDeviceId::from_bytes([3; 16]),
                kem_ct: vec![16; 1120]
                    .try_into()
                    .expect("an X-Wing ciphertext's length"),
                ciphertext: Ciphertext::try_from(vec![17; 120]).expect("a ciphertext's length"),
                sig: InvitationSignature::from_bytes([27; 64]),
            }),
        ),
        (
            "device_list_push",
            json(&DeviceListPush {
                entry: device_list_entry(add),
                if_head: sequence(0),
                returned: false,
            }),
        ),
    ]
}

fn responses() -> Vec<(&'static str, Vec<u8>)> {
    let removal = DeviceListRecord::Remove {
        device_id: WireDeviceId::from_bytes([3; 16]),
        time: 1_800_000_000,
        count: 2,
        manifest_hash: ManifestHash::from_bytes([23; 32]),
    };
    let generation = DeviceListRecord::Generation {
        generation: 2,
        key_check: KeyCheck::from_bytes([24; 32]),
        time: 1_800_000_000,
    };
    vec![
        (
            "challenge",
            json(&ChallengeResponse {
                challenge: Challenge::from_bytes([21; 32]),
                expires_in: 60,
            }),
        ),
        (
            "account",
            json(&Account {
                account_id: SyncAccountId::from_bytes([1; 32]),
                keyring_stream: StreamId::from_bytes([2; 32]),
            }),
        ),
        (
            "session",
            json(&Session {
                token: SessionToken::from_bytes([25; 32]),
                expires_in: 900,
            }),
        ),
        (
            "info",
            json(&Info {
                versions: vec![1],
                invite_required: false,
                max_ciphertext_bytes: 65_536,
                max_batch_envelopes: 100,
                max_batch_bytes: 1_048_576,
                sharing: true,
                removal: true,
                max_cut_digests: Some(10_000),
                device_list: true,
            }),
        ),
        (
            "error",
            json(&Error {
                code: ErrorCode::HeadChanged,
                index: Some(3),
            }),
        ),
        (
            "streams",
            json(&StreamList {
                streams: vec![Stream {
                    id: StreamId::from_bytes([2; 32]),
                    head: sequence(7),
                    head_op: Some(WireOpId::from_bytes([2; 32])),
                    kind: StreamKind::Project,
                }],
                next_after: None,
            }),
        ),
        (
            "cut_page",
            json(&CutPage {
                epoch: 1,
                count: 2,
                digests: digests(),
                next_after: None,
            }),
        ),
        (
            "digest_page",
            json(&DigestPage {
                count: 4,
                digests: digests(),
                next_after: Some(2),
            }),
        ),
        ("device", json(&device())),
        (
            "devices",
            json(&DeviceList {
                devices: vec![device()],
                next_after: None,
            }),
        ),
        ("roster_entry", json(&roster_entry())),
        ("device_list_entry", json(&device_list_entry(removal))),
        (
            "device_list_pull",
            json(&DeviceListPull {
                head: sequence(2),
                entries: vec![device_list_entry(generation), device_list_entry(removal)],
            }),
        ),
        (
            "key_updates",
            json(&KeyUpdates {
                updates: vec![key_update()],
                next_after: None,
            }),
        ),
    ]
}
