//! M2-G.1: three clients edit offline, are cut off, have pushes delivered
//! twice, and reconnect in different orders; every client ends with the same
//! view. Each run is seeded, so a failure names a seed that reproduces it.
//!
//! The scenario lists at the end of the encryption and wire specifications are
//! covered across this crate's and tracker-server's tests: keyring races
//! (`keyring.rs`), joining with no, empty or used Inbox (`adoption.rs`,
//! `keyring.rs`), records that cannot be applied (`rejected.rs`), lost
//! responses and retries (`enrollment.rs`, `push.rs`, `pull.rs`), quarantine
//! (`quarantine.rs`) and relay plaintext (`relay_blindness.rs`). Repair and
//! moving relays come with `tracker sync repair` (M2-F).

#![allow(clippy::expect_used)]

mod support;

use std::sync::atomic::{AtomicBool, Ordering};

use support::{BACKEND, InProcess, add_project, add_task, origin, phrase, random, secrets, store};
use tracker_core::{
    ActorId, HlcClock, LabelChange, OpId, OpMeta, Priority, TaskPatch, fold, set_label,
    set_task_fields,
};
use tracker_store::Store;
use tracker_sync::{
    Enroll, Method, Request, Response, SyncEngine, Transport, TransportError, create_account,
    join_account,
};

const BASE: u64 = 1_800_000_000_000;

/// A small deterministic generator, so each seed replays the same run.
struct Rng(u64);

impl Rng {
    fn next(&mut self) -> u64 {
        self.0 ^= self.0 << 13;
        self.0 ^= self.0 >> 7;
        self.0 ^= self.0 << 17;
        self.0
    }

    fn below(&mut self, bound: u64) -> u64 {
        self.next() % bound
    }
}

/// One client's link to the relay: it can be cut, and it can deliver each
/// stream push twice.
struct Link {
    relay: InProcess,
    offline: AtomicBool,
    duplicate: AtomicBool,
}

impl Transport for Link {
    fn send(&self, request: Request<'_>) -> Result<Response, TransportError> {
        if self.offline.load(Ordering::SeqCst) {
            return Err(TransportError::Offline("partitioned".to_owned()));
        }
        let push = request.method == Method::Post && request.path.ends_with("/ops");
        if push && self.duplicate.load(Ordering::SeqCst) {
            self.relay.send(Request {
                method: request.method,
                path: request.path.clone(),
                body: request.body.clone(),
                token: request.token,
            })?;
        }
        self.relay.send(request)
    }
}

struct Client {
    home: tempfile::TempDir,
    store: Store,
    link: Link,
}

impl Client {
    fn new(relay: &InProcess) -> Self {
        let home = tempfile::tempdir().expect("home");
        let store = store(home.path());
        let link = Link {
            relay: relay.clone(),
            offline: AtomicBool::new(false),
            duplicate: AtomicBool::new(false),
        };
        Self { home, store, link }
    }

    /// Syncs if connected. Being cut off is normal and not a failure.
    fn sync(&mut self, now: u64) {
        let mut engine = SyncEngine::open(&mut self.store, &self.link, &secrets(self.home.path()))
            .expect("engine");
        let result = engine
            .sync_keyring(&mut random())
            .and_then(|()| engine.push(&mut random()).map(|_| ()))
            .and_then(|()| {
                engine.pull(now).map(|report| {
                    assert!(
                        report.faults.is_empty() && report.rejected == 0 && report.quarantined == 0,
                        "{report:?}"
                    );
                })
            });
        match result {
            Ok(()) | Err(tracker_sync::SyncError::Offline(_)) => {}
            Err(error) => panic!("sync failed: {error}"),
        }
    }

    /// Makes one random local change at `now`.
    fn edit(&mut self, rng: &mut Rng, now: u64) {
        let view = self.store.load_summary().expect("view");
        let projects: Vec<_> = view
            .projects
            .values()
            .filter(|project| !project.archived)
            .map(|project| project.id)
            .collect();
        let tasks: Vec<_> = view.tasks.keys().copied().collect();
        if tasks.is_empty() || rng.below(4) == 0 {
            let project = projects[rng.below(projects.len() as u64) as usize];
            add_task(
                &mut self.store,
                *project.as_bytes(),
                &format!("task {}", rng.next() % 1000),
            );
            return;
        }
        let task = tasks[rng.below(tasks.len() as u64) as usize];
        let mut write = self.store.begin_write().expect("write");
        let (account, device) = write.local_identity().expect("read").expect("identity");
        let mut clock = HlcClock::resume(device, write.last_hlc().expect("clock").expect("ops"));
        let meta = OpMeta {
            id: OpId::from_bytes(
                rng.next()
                    .to_le_bytes()
                    .repeat(2)
                    .try_into()
                    .expect("16 bytes"),
            ),
            device,
            actor: ActorId::from_bytes(*account.as_bytes()),
            hlc: clock.tick(now).expect("tick"),
        };
        let op = match rng.below(4) {
            0 => set_task_fields(
                write.view(),
                task,
                TaskPatch {
                    title: Some(format!("title {}", rng.below(100))),
                    ..TaskPatch::default()
                },
                meta,
            ),
            1 => set_task_fields(
                write.view(),
                task,
                TaskPatch {
                    notes: Some(Some(format!("notes {}", rng.below(100)))),
                    ..TaskPatch::default()
                },
                meta,
            ),
            2 => set_task_fields(
                write.view(),
                task,
                TaskPatch {
                    priority: Some(Some(
                        [Priority::Low, Priority::Medium, Priority::High][rng.below(3) as usize],
                    )),
                    ..TaskPatch::default()
                },
                meta,
            ),
            _ => {
                let change = if rng.below(2) == 0 {
                    LabelChange::Add
                } else {
                    LabelChange::Remove
                };
                set_label(
                    write.view(),
                    task,
                    format!("l{}", rng.below(3)),
                    change,
                    meta,
                )
            }
        }
        .expect("op");
        write.append(&op, now).expect("append");
        write.commit().expect("commit");
    }
}

fn run(seed: u64) {
    let relay = InProcess::new();
    let phrase = phrase(1);
    let mut rng = Rng(seed);
    let mut clients: Vec<Client> = (0..3).map(|_| Client::new(&relay)).collect();
    // Every client has data before it enrolls: the second a used Inbox, the
    // third an empty one.
    add_project(&mut clients[0].store, [1; 16], "Inbox");
    add_task(&mut clients[0].store, [1; 16], "first");
    add_project(&mut clients[1].store, [2; 16], "Inbox");
    add_task(&mut clients[1].store, [2; 16], "second");
    add_project(&mut clients[2].store, [3; 16], "Inbox");
    for (index, client) in clients.iter_mut().enumerate() {
        let file = secrets(client.home.path());
        let enroll = Enroll {
            relay: origin(),
            phrase: &phrase,
            invite_code: None,
            secrets: &file,
            backend: BACKEND,
        };
        if index == 0 {
            create_account(&mut client.store, &client.link, &mut random(), enroll).expect("create");
        } else {
            join_account(&mut client.store, &client.link, &mut random(), enroll).expect("join");
        }
        client.sync(BASE);
    }

    for round in 0..30 {
        let now = BASE + round * 60_000;
        for client in &clients {
            client
                .link
                .offline
                .store(rng.below(3) == 0, Ordering::SeqCst);
            client
                .link
                .duplicate
                .store(rng.below(4) == 0, Ordering::SeqCst);
        }
        for _ in 0..rng.below(4) {
            let index = rng.below(3) as usize;
            // Clocks differ by up to a minute, well inside the skew limit.
            let skew = rng.below(60_000);
            clients[index].edit(&mut rng, now + skew);
        }
        let mut order = [0, 1, 2];
        order.rotate_left(rng.below(3) as usize);
        if rng.below(2) == 0 {
            order.swap(0, 1);
        }
        for index in order {
            clients[index].sync(now + 60_000);
        }
    }

    // Everyone reconnects, in a seeded order, twice so that the last pusher's
    // ops reach the first puller.
    let end = BASE + 31 * 60_000 + 120_000;
    for client in &clients {
        client.link.offline.store(false, Ordering::SeqCst);
    }
    for _ in 0..2 {
        for index in [rng.below(3) as usize, 0, 1, 2] {
            clients[index].sync(end);
        }
    }

    let views: Vec<_> = clients
        .iter()
        .map(|client| client.store.load_view().expect("view"))
        .collect();
    for client in &clients {
        assert!(
            client.store.outbox().expect("outbox").is_empty(),
            "seed {seed}: everything pushed"
        );
        assert_eq!(
            client.store.load_view().expect("view"),
            fold(&client.store.all_ops().expect("ops")).expect("fold"),
            "seed {seed}: view equals a rebuild"
        );
    }
    assert_eq!(views[0], views[1], "seed {seed}");
    assert_eq!(views[1], views[2], "seed {seed}");
    let inboxes = views[0]
        .projects
        .values()
        .filter(|project| !project.archived && project.name == "Inbox")
        .count();
    assert_eq!(inboxes, 1, "seed {seed}: one Inbox");
}

#[test]
fn three_clients_converge_through_partitions_duplicates_and_reordering() {
    for seed in 1..=6_u64 {
        run(seed.wrapping_mul(0x9e37_79b9_7f4a_7c15));
    }
}
