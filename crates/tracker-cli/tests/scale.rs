#![allow(clippy::expect_used)]

use std::{
    collections::BTreeSet,
    path::Path,
    process::Command,
    time::{Duration, Instant},
};

use tracker_core::{
    AccountId, ActorId, DeviceId, Hlc, Op, OpId, OpKind, Priority, ProjectCreate, ProjectId,
    TaskCreate, TaskId, TaskStatus, encode_body,
};
use tracker_store::{Origin, Store, StoredOp};

const LIMIT: Duration = Duration::from_millis(100);
const SAMPLES: usize = 5;

#[test]
#[ignore = "release-only CLI latency check; run with just docker-test or just test-scale"]
fn m0_cli_latency() {
    let count: u32 = std::env::var("TRACKER_SCALE_TASKS")
        .unwrap_or_else(|_| "2000".to_owned())
        .parse()
        .expect("TRACKER_SCALE_TASKS must be a positive integer");
    assert!(count > 0, "TRACKER_SCALE_TASKS must be positive");
    let home = tempfile::tempdir().expect("isolated benchmark home");
    let database = home.path().join("tracker.sqlite3");
    seed(&database, count);

    // Warm up the binary and verify we are timing a full result, not an empty store.
    let (_, next) = timed(home.path(), &["next"]);
    assert_eq!(
        String::from_utf8(next)
            .expect("next is UTF-8")
            .lines()
            .count(),
        count as usize
    );
    timed(home.path(), &["add", "Warm-up capture"]);

    println!("Tracker release CLI on {count} synthetic tasks ({SAMPLES} samples each)");
    let mut medians = Vec::new();
    for args in [&["next"][..], &["add", "Timed capture"][..]] {
        let mut samples: Vec<_> = (0..SAMPLES).map(|_| timed(home.path(), args).0).collect();
        samples.sort_unstable();
        let median = samples[SAMPLES / 2];
        println!(
            "{}: median {:.1} ms, max {:.1} ms (target: median < {} ms)",
            args[0],
            median.as_secs_f64() * 1_000.0,
            samples[SAMPLES - 1].as_secs_f64() * 1_000.0,
            LIMIT.as_millis(),
        );
        medians.push(median);
    }
    let actual = Store::open(database)
        .expect("benchmark store should open")
        .load_summary()
        .expect("benchmark store should load");
    assert_eq!(actual.tasks.len(), count as usize + SAMPLES + 1);
    assert!(medians.iter().all(|&median| median < LIMIT));
}

fn timed(home: &Path, args: &[&str]) -> (Duration, Vec<u8>) {
    let start = Instant::now();
    let output = Command::new(env!("CARGO_BIN_EXE_tracker"))
        .env("TRACKER_HOME", home)
        .args(args)
        .output()
        .expect("tracker should run");
    let elapsed = start.elapsed();
    assert!(
        output.status.success(),
        "{} failed: {}",
        args.join(" "),
        String::from_utf8_lossy(&output.stderr)
    );
    (elapsed, output.stdout)
}

fn seed(path: &Path, count: u32) {
    let project = ProjectId::from_bytes([1; 16]);
    let device = DeviceId::from_bytes([2; 16]);
    let make_op = |number: u32, kind, body| {
        let time = u64::from(number) + 1;
        StoredOp {
            op: Op {
                id: OpId::from_bytes(u128::from(number).to_be_bytes()),
                device,
                actor: ActorId::from_bytes([3; 16]),
                hlc: Hlc::new(time, 0, device),
                project,
                kind,
                kind_ver: 1,
                body,
            },
            received_at: time,
            origin: Origin::Local,
        }
    };
    let mut ops = vec![make_op(
        0,
        OpKind::ProjectCreate,
        encode_body(&ProjectCreate {
            key: None,
            name: "Inbox".to_owned(),
            owner: AccountId::from_bytes([3; 16]),
        })
        .expect("synthetic project should encode"),
    )];
    for number in 1..=count {
        ops.push(make_op(
            number,
            OpKind::TaskCreate,
            encode_body(&TaskCreate {
                number: None,
                task: TaskId::from_bytes(
                    (u128::from(number.wrapping_mul(0x9e37_79b1)) << 96).to_be_bytes(),
                ),
                title: format!("Synthetic task {number}"),
                notes: Some("Synthetic benchmark notes".to_owned()),
                status: TaskStatus::Pending,
                due: None,
                priority: (number % 4 == 0).then_some(Priority::High),
                labels: BTreeSet::from(["benchmark".to_owned()]),
                assignee: None,
                created: u64::from(number) + 1,
                started: None,
                completed: None,
                explicit_position: None,
                recurrence: None,
            })
            .expect("synthetic task should encode"),
        ));
    }
    Store::open(path)
        .expect("benchmark store should open")
        .import_log(&ops)
        .expect("seed should import in one transaction");
}
