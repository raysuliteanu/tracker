//! Whatever a command accepts must be small enough to sync (TRK-123). An op
//! larger than the relay's limit is never pushed (TRK-121), so the field
//! limits in tracker-core are chosen to keep every accepted op, sealed, within
//! the relay's default `max_ciphertext_bytes`.

#![allow(clippy::expect_used)]

use std::collections::BTreeSet;

use proptest::prelude::*;
use tracker_core::{
    AccountId, ActorId, AddTask, DeviceId, Hlc, LABELS_MAX_PER_TASK, Op, OpId, OpMeta, Priority,
    ProjectId, RecurrenceRule, TaskId, TaskPatch, View, Weekday, add_project_with_key, add_task,
    fold, parse_due_date, set_task_fields,
};
use tracker_crypto::ProjectKey;
use tracker_proto::Origin;
use tracker_server::Config;
use tracker_sync::OsRandom;

const PROJECT: ProjectId = ProjectId::from_bytes([1; 16]);
const TASK: TaskId = TaskId::from_bytes([2; 16]);
const TITLE_MAX_CHARS: usize = 200;
const NOTES_MAX_BYTES: usize = 32 * 1024;
const LABEL_MAX_CHARS: usize = 50;
const PROJECT_NAME_MAX_CHARS: usize = 100;

fn relay_limit() -> usize {
    let origin: Origin = "https://relay.test".parse().expect("origin");
    usize::try_from(Config::new(origin).max_ciphertext_bytes).expect("limit fits in usize")
}

/// The size of the op once sealed, as push measures it.
fn sealed_len(op: &Op) -> usize {
    let key = ProjectKey::generate(&mut OsRandom).expect("key");
    let plaintext = op.to_cbor().expect("encode");
    // The additional data is authenticated, not stored, so it adds nothing.
    key.seal(b"header", &plaintext, &mut OsRandom)
        .expect("seal")
        .len()
}

fn meta(id: u8) -> OpMeta {
    let device = DeviceId::from_bytes([3; 16]);
    OpMeta {
        id: OpId::from_bytes([id; 16]),
        device,
        actor: ActorId::from_bytes([4; 16]),
        hlc: Hlc::new(u64::from(id), 0, device),
    }
}

/// A string of up to `max` characters, often exactly `max`, that never
/// contains `excluded` characters. Characters span all of Unicode, so many
/// take four bytes.
fn text(max: usize, excluded: fn(char) -> bool) -> impl Strategy<Value = String> {
    let length = prop_oneof![Just(max), 1..=max];
    let character = any::<char>().prop_filter("excluded character", move |c| !excluded(*c));
    length.prop_flat_map(move |length| {
        prop::collection::vec(character.clone(), length)
            .prop_map(|characters| characters.into_iter().collect())
    })
}

fn line_break(c: char) -> bool {
    matches!(c, '\n' | '\r')
}

fn label_break(c: char) -> bool {
    line_break(c) || c == ',' || c.is_whitespace()
}

/// Truncates to at most `max` bytes, on a character boundary.
fn truncate_bytes(mut text: String, max: usize) -> String {
    while text.len() > max {
        text.pop();
    }
    text
}

fn notes() -> impl Strategy<Value = Option<String>> {
    // 4 bytes is the most a character takes, so this many characters can
    // reach the byte limit.
    prop::option::of(
        text(NOTES_MAX_BYTES, |_| false).prop_map(|notes| truncate_bytes(notes, NOTES_MAX_BYTES)),
    )
}

fn labels() -> impl Strategy<Value = BTreeSet<String>> {
    prop::collection::btree_set(text(LABEL_MAX_CHARS, label_break), 0..=LABELS_MAX_PER_TASK)
}

fn view_with_project(name: String) -> (View, Op) {
    let op = add_project_with_key(
        &View::default(),
        PROJECT,
        name,
        Some("ABCDEFGHIJ"),
        AccountId::from_bytes([4; 16]),
        meta(1),
    )
    .expect("a valid project is accepted");
    (fold(std::slice::from_ref(&op)).expect("fold"), op)
}

fn full_task(title: String, notes: Option<String>, labels: BTreeSet<String>) -> AddTask {
    AddTask {
        project: PROJECT,
        task: TASK,
        title,
        notes,
        due: Some(parse_due_date("2026-12-31").expect("date")),
        priority: Some(Priority::High),
        labels,
        assignee: Some(AccountId::from_bytes([5; 16])),
        created: u64::MAX,
        recurrence: Some(RecurrenceRule::Weekly {
            weekdays: [
                Weekday::Monday,
                Weekday::Tuesday,
                Weekday::Wednesday,
                Weekday::Thursday,
                Weekday::Friday,
                Weekday::Saturday,
                Weekday::Sunday,
            ]
            .into(),
        }),
    }
}

proptest! {
    #![proptest_config(ProptestConfig::with_cases(64))]

    #[test]
    fn every_accepted_task_and_project_fits_within_the_relay_limit(
        project_name in text(PROJECT_NAME_MAX_CHARS, line_break),
        title in text(TITLE_MAX_CHARS, line_break),
        notes in notes(),
        labels in labels(),
        new_title in text(TITLE_MAX_CHARS, line_break),
        new_notes in notes(),
    ) {
        let limit = relay_limit();
        let (view, project) = view_with_project(project_name);
        prop_assert!(sealed_len(&project) <= limit);

        let create = add_task(&view, full_task(title, notes, labels), meta(2))
            .expect("valid input is accepted");
        prop_assert!(sealed_len(&create) <= limit, "task.create: {} > {limit}", sealed_len(&create));

        let view = fold(&[project, create]).expect("fold");
        let edit = set_task_fields(
            &view,
            TASK,
            TaskPatch {
                title: Some(new_title),
                notes: Some(new_notes),
                ..TaskPatch::default()
            },
            meta(3),
        )
        .expect("valid input is accepted");
        prop_assert!(sealed_len(&edit) <= limit, "task.set: {} > {limit}", sealed_len(&edit));
    }
}

/// The largest task the limits allow: every field full of 4-byte characters.
#[test]
fn the_largest_accepted_task_fits_within_the_relay_limit() {
    let (view, _) = view_with_project("😀".repeat(PROJECT_NAME_MAX_CHARS));
    let labels = (0..LABELS_MAX_PER_TASK)
        .map(|n| format!("{n:02}{}", "😀".repeat(LABEL_MAX_CHARS - 2)))
        .collect();
    let task = full_task(
        "😀".repeat(TITLE_MAX_CHARS),
        Some("😀".repeat(NOTES_MAX_BYTES / 4)),
        labels,
    );
    let op = add_task(&view, task, meta(2)).expect("the largest valid task is accepted");
    let size = sealed_len(&op);
    assert!(size <= relay_limit(), "{size} > {}", relay_limit());
    // Room to spare, so small format changes do not break sync.
    assert!(
        size < relay_limit() * 3 / 4,
        "only {} bytes to spare",
        relay_limit() - size
    );
}
