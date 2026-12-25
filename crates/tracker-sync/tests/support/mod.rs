//! A relay running in process, reached through the `Transport` trait.

#![allow(clippy::expect_used, dead_code)]

use std::{
    path::Path,
    sync::atomic::{AtomicUsize, Ordering},
};

use axum::{
    Router,
    body::{Body, to_bytes},
    http::{self, header},
};
use tower::ServiceExt as _;
use tracker_crypto::RecoveryPhrase;
use tracker_proto::Origin;
use tracker_server::{Config, SqliteStorage, router};
use tracker_store::Store;
use tracker_sync::{
    FileSecretStore, Method, OsRandom, Request, Response, SecretBackend, Transport, TransportError,
};

pub mod device_list;
#[cfg(feature = "sharing")]
pub mod removal;
#[cfg(feature = "sharing")]
pub mod sharing;

pub const ORIGIN: &str = "https://relay.example";

pub fn origin() -> Origin {
    ORIGIN.parse().expect("origin")
}

/// The relay's router behind a runtime of its own, so callers stay blocking.
#[derive(Clone)]
pub struct InProcess {
    runtime: std::sync::Arc<tokio::runtime::Runtime>,
    router: Router,
    storage: SqliteStorage,
    config: Config,
}

impl InProcess {
    pub fn new() -> Self {
        Self::with_config(Config::new(origin()))
    }

    pub fn with_config(config: Config) -> Self {
        Self::open(config, Path::new(":memory:"))
    }

    /// A relay whose database is the SQLite file at `path`.
    pub fn at(path: &Path) -> Self {
        Self::open(Config::new(origin()), path)
    }

    fn open(config: Config, path: &Path) -> Self {
        let runtime = tokio::runtime::Builder::new_multi_thread()
            .worker_threads(1)
            .enable_all()
            .build()
            .expect("runtime");
        let storage = runtime.block_on(async { SqliteStorage::open(path).await.expect("storage") });
        Self {
            runtime: std::sync::Arc::new(runtime),
            router: router(storage.clone(), config.clone()),
            storage,
            config,
        }
    }

    /// The same relay with sharing turned on in its configuration, so that
    /// `Info` reports it. Call it before `rate_limited`, which it would undo.
    pub fn with_sharing(mut self) -> Self {
        self.config.sharing = true;
        self.router = router(self.storage.clone(), self.config.clone());
        self
    }

    /// The same relay with sharing and the removal of members turned on, so
    /// that `Info` reports both.
    pub fn with_removal(mut self) -> Self {
        self.config.sharing = true;
        self.config.removal = true;
        self.router = router(self.storage.clone(), self.config.clone());
        self
    }

    /// The same relay with sharing, the removal of members and device lists
    /// turned on, so that `Info` reports `device_list`.
    pub fn with_device_list(mut self) -> Self {
        self.config.sharing = true;
        self.config.removal = true;
        self.config.device_list = true;
        self.router = router(self.storage.clone(), self.config.clone());
        self
    }

    /// The account's device list as the relay verified and stores it.
    pub fn device_list(
        &self,
        account: tracker_proto::SyncAccountId,
    ) -> Option<tracker_proto::DeviceListChain> {
        use tracker_server::Storage as _;
        self.runtime
            .block_on(self.storage.device_list(&account))
            .expect("read")
    }

    /// Appends `envelopes` to a stream of `account` without any of the
    /// relay's checks, as a dishonest relay or a copy of its data would.
    pub fn inject(
        &self,
        account: [u8; 32],
        stream: [u8; 32],
        envelopes: &[tracker_proto::Envelope],
    ) {
        use tracker_server::Storage as _;
        let head = self
            .entries(account, stream)
            .last()
            .map_or(tracker_proto::Sequence::ZERO, |entry| entry.seq);
        self.runtime
            .block_on(self.storage.append(
                &tracker_proto::SyncAccountId::from_bytes(account),
                &tracker_proto::StreamId::from_bytes(stream),
                envelopes,
                Some(head),
                self.config.quota,
                1_800_000_000_000,
            ))
            .expect("append");
    }

    /// The same relay, taking at most `limit` digests in one cut manifest.
    pub fn with_max_cut_digests(mut self, limit: u64) -> Self {
        self.config.sharing_limits.max_cut_digests = limit;
        self.router = router(self.storage.clone(), self.config.clone());
        self
    }

    /// The same relay, holding at most `limit` key updates of each sender.
    pub fn with_max_key_updates(mut self, limit: u32) -> Self {
        self.config.sharing_limits.max_key_updates = limit;
        self.router = router(self.storage.clone(), self.config.clone());
        self
    }

    /// The same relay, seeing every request come from one address, so its
    /// rate limits apply.
    pub fn rate_limited(mut self) -> Self {
        let address = std::net::SocketAddr::from(([192, 0, 2, 1], 40_000));
        self.router = self
            .router
            .layer(axum::extract::connect_info::MockConnectInfo(address));
        self
    }

    /// What the relay stores for a stream, read directly.
    pub fn entries(&self, account: [u8; 32], stream: [u8; 32]) -> Vec<tracker_proto::Entry> {
        use tracker_server::Storage as _;
        self.runtime
            .block_on(self.storage.read(
                &tracker_proto::SyncAccountId::from_bytes(account),
                &tracker_proto::StreamId::from_bytes(stream),
                tracker_proto::Sequence::ZERO,
                10_000,
            ))
            .expect("read")
            .map(|page| page.entries)
            .unwrap_or_default()
    }
}

impl Transport for InProcess {
    fn send(&self, request: Request<'_>) -> Result<Response, TransportError> {
        let mut builder = http::Request::builder()
            .method(match request.method {
                Method::Get => "GET",
                Method::Post => "POST",
                Method::Put => "PUT",
                Method::Delete => "DELETE",
            })
            .uri(&request.path);
        if let Some(token) = request.token {
            builder = builder.header(
                header::AUTHORIZATION,
                format!("Bearer {}", token.to_base64url()),
            );
        }
        let body = match request.body {
            Some(body) => {
                builder = builder.header(header::CONTENT_TYPE, "application/json");
                Body::from(body)
            }
            None => Body::empty(),
        };
        let http_request = builder.body(body).expect("request");
        let router = self.router.clone();
        self.runtime.block_on(async move {
            let response = router.oneshot(http_request).await.expect("router");
            let status = response.status().as_u16();
            let retry_after = response
                .headers()
                .get(header::RETRY_AFTER)
                .and_then(|value| value.to_str().ok()?.parse().ok());
            let request_id = response
                .headers()
                .get("x-request-id")
                .and_then(|value| value.to_str().ok())
                .map(str::to_owned);
            let body = to_bytes(response.into_body(), usize::MAX)
                .await
                .expect("body")
                .to_vec();
            Ok(Response {
                status,
                body,
                retry_after,
                request_id,
            })
        })
    }
}

/// Fails the first `failures` requests whose path starts with `path`, as if the
/// connection dropped after the relay committed them, or before.
pub struct Failing<T> {
    pub inner: T,
    pub path: &'static str,
    pub after_sending: bool,
    pub failures: AtomicUsize,
}

impl<T: Transport> Transport for Failing<T> {
    fn send(&self, request: Request<'_>) -> Result<Response, TransportError> {
        let matches = request.path.starts_with(self.path);
        if matches && self.failures.load(Ordering::SeqCst) > 0 {
            self.failures.fetch_sub(1, Ordering::SeqCst);
            if self.after_sending {
                let _ = self.inner.send(request);
            }
            return Err(TransportError::Offline("connection dropped".to_owned()));
        }
        self.inner.send(request)
    }
}

/// Counts the requests whose path starts with `path`.
pub struct Counting<T> {
    pub inner: T,
    pub path: &'static str,
    pub count: AtomicUsize,
}

impl<T: Transport> Transport for Counting<T> {
    fn send(&self, request: Request<'_>) -> Result<Response, TransportError> {
        if request.path.starts_with(self.path) {
            self.count.fetch_add(1, Ordering::SeqCst);
        }
        self.inner.send(request)
    }
}

/// Answers `limited` requests with 429 and `Retry-After: retry_after`.
pub struct RateLimited<T> {
    pub inner: T,
    pub limited: AtomicUsize,
    pub retry_after: Option<u64>,
}

impl<T: Transport> Transport for RateLimited<T> {
    fn send(&self, request: Request<'_>) -> Result<Response, TransportError> {
        if self.limited.load(Ordering::SeqCst) > 0 {
            self.limited.fetch_sub(1, Ordering::SeqCst);
            return Ok(Response {
                status: 429,
                body: br#"{"code":"rate_limited"}"#.to_vec(),
                retry_after: self.retry_after,
                request_id: None,
            });
        }
        self.inner.send(request)
    }
}

/// Answers the first authorized request with `invalid_token`, as the relay does
/// once a session expires.
pub struct ExpiresOnce<T> {
    pub inner: T,
    pub expired: std::sync::atomic::AtomicBool,
}

impl<T: Transport> Transport for ExpiresOnce<T> {
    fn send(&self, request: Request<'_>) -> Result<Response, TransportError> {
        if request.token.is_some() && !self.expired.swap(true, Ordering::SeqCst) {
            return Ok(Response {
                status: 401,
                body: br#"{"code":"invalid_token"}"#.to_vec(),
                retry_after: None,
                request_id: None,
            });
        }
        self.inner.send(request)
    }
}

pub fn phrase(seed: u8) -> RecoveryPhrase {
    struct Fixed(u8);
    impl tracker_crypto::SecureRandom for Fixed {
        fn fill(&mut self, destination: &mut [u8]) -> Result<(), tracker_crypto::EntropyError> {
            destination.fill(self.0);
            Ok(())
        }
    }
    RecoveryPhrase::generate(&mut Fixed(seed)).expect("phrase")
}

pub fn store(home: &Path) -> Store {
    Store::open(home.join("tracker.sqlite3")).expect("store")
}

pub fn secrets(home: &Path) -> FileSecretStore {
    FileSecretStore::new(home.join("secrets"), "device")
}

pub fn random() -> OsRandom {
    OsRandom
}

pub const BACKEND: SecretBackend = SecretBackend::File;

/// Adds a project with a fixed ID, as the CLI would, creating the store's
/// identity if needed.
pub fn add_project(store: &mut Store, project: [u8; 16], name: &str) {
    use tracker_core::{
        AccountId, ActorId, DeviceId, HlcClock, OpId, OpMeta, ProjectId, add_project,
    };
    fn random_id() -> [u8; 16] {
        let mut bytes = [0; 16];
        getrandom::fill(&mut bytes).expect("random");
        bytes
    }
    let now = 1_700_000_000_000;
    let mut write = store.begin_write().expect("write");
    let (account, device) = write
        .ensure_identity(
            AccountId::from_bytes(random_id()),
            DeviceId::from_bytes(random_id()),
        )
        .expect("identity");
    let mut clock = match write.last_hlc().expect("clock") {
        Some(last) => HlcClock::resume(device, last),
        None => HlcClock::new(device),
    };
    let meta = OpMeta {
        id: OpId::from_bytes(random_id()),
        device,
        actor: ActorId::from_bytes(*account.as_bytes()),
        hlc: clock.tick(now).expect("tick"),
    };
    let op = add_project(
        write.view(),
        ProjectId::from_bytes(project),
        name.to_owned(),
        account,
        meta,
    )
    .expect("project");
    write.append(&op, now).expect("append");
    write.commit().expect("commit");
}

/// Runs `hook` once, just before the first keyring push is sent.
pub struct BeforeFirstPush<T> {
    pub inner: T,
    pub hook: std::sync::Mutex<Option<Box<dyn FnOnce() + Send>>>,
}

impl<T: Transport> Transport for BeforeFirstPush<std::sync::Arc<T>> {
    fn send(&self, request: Request<'_>) -> Result<Response, TransportError> {
        if request.method == Method::Post && request.path.ends_with("/ops") {
            let hook = self.hook.lock().expect("hook").take();
            if let Some(hook) = hook {
                hook();
            }
        }
        self.inner.as_ref().send(request)
    }
}

/// Changes one character of each pulled envelope's ciphertext.
pub struct Tampering<T> {
    pub inner: T,
}

impl<T: Transport> Transport for Tampering<T> {
    fn send(&self, request: Request<'_>) -> Result<Response, TransportError> {
        let pull = request.method == Method::Get && request.path.contains("?after=");
        let mut response = self.inner.send(request)?;
        if pull && response.status == 200 {
            let mut body: serde_json::Value = serde_json::from_slice(&response.body).expect("JSON");
            for entry in body["entries"].as_array_mut().expect("entries") {
                let ciphertext = entry["envelope"]["ciphertext"]
                    .as_str()
                    .expect("ciphertext");
                let first = if ciphertext.starts_with('A') {
                    'B'
                } else {
                    'A'
                };
                let changed = format!("{first}{}", &ciphertext[1..]);
                entry["envelope"]["ciphertext"] = serde_json::Value::String(changed);
            }
            response.body = serde_json::to_vec(&body).expect("JSON");
        }
        Ok(response)
    }
}

/// Adds a task to a project, as the CLI would.
pub fn add_task(store: &mut Store, project: [u8; 16], title: &str) {
    use tracker_core::{ActorId, AddTask, HlcClock, OpId, OpMeta, ProjectId, TaskId, add_task};
    fn random_id() -> [u8; 16] {
        let mut bytes = [0; 16];
        getrandom::fill(&mut bytes).expect("random");
        bytes
    }
    let now = 1_700_000_000_000;
    let mut write = store.begin_write().expect("write");
    let (account, device) = store_identity(&write);
    let mut clock = match write.last_hlc().expect("clock") {
        Some(last) => HlcClock::resume(device, last),
        None => HlcClock::new(device),
    };
    let meta = OpMeta {
        id: OpId::from_bytes(random_id()),
        device,
        actor: ActorId::from_bytes(*account.as_bytes()),
        hlc: clock.tick(now).expect("tick"),
    };
    let op = add_task(
        write.view(),
        AddTask {
            project: ProjectId::from_bytes(project),
            task: TaskId::from_bytes(random_id()),
            title: title.to_owned(),
            notes: None,
            due: None,
            priority: None,
            labels: Default::default(),
            assignee: None,
            created: now,
            recurrence: None,
        },
        meta,
    )
    .expect("task");
    write.append(&op, now).expect("append");
    write.commit().expect("commit");
}

pub fn store_identity(
    write: &tracker_store::WriteTransaction<'_>,
) -> (tracker_core::AccountId, tracker_core::DeviceId) {
    write
        .ensure_identity(
            tracker_core::AccountId::from_bytes([0; 16]),
            tracker_core::DeviceId::from_bytes([0; 16]),
        )
        .expect("the store has an identity")
}

/// Sets notes and adds a label on the store's only task.
pub fn edit_task(store: &mut Store, notes: &str, label: &str) {
    use tracker_core::{
        ActorId, HlcClock, LabelChange, OpId, OpMeta, TaskPatch, set_label, set_task_fields,
    };
    let now = 1_700_000_000_000;
    let mut write = store.begin_write().expect("write");
    let (account, device) = store_identity(&write);
    let task = *write.view().tasks.keys().next().expect("a task");
    let mut clock = HlcClock::resume(device, write.last_hlc().expect("clock").expect("ops"));
    let mut meta = || OpMeta {
        id: OpId::from_bytes(*uuid_bytes()),
        device,
        actor: ActorId::from_bytes(*account.as_bytes()),
        hlc: clock.tick(now).expect("tick"),
    };
    let patch = TaskPatch {
        notes: Some(Some(notes.to_owned())),
        ..TaskPatch::default()
    };
    let op = set_task_fields(write.view(), task, patch, meta()).expect("notes");
    write.append(&op, now).expect("append");
    let op = set_label(
        write.view(),
        task,
        label.to_owned(),
        LabelChange::Add,
        meta(),
    )
    .expect("label");
    write.append(&op, now).expect("append");
    write.commit().expect("commit");
}

fn uuid_bytes() -> Box<[u8; 16]> {
    let mut bytes = [0; 16];
    getrandom::fill(&mut bytes).expect("random");
    Box::new(bytes)
}

/// Applies `patch` to the store's only task, with the clock at `now` ms.
pub fn patch_task(store: &mut Store, now: u64, patch: tracker_core::TaskPatch) {
    use tracker_core::{ActorId, HlcClock, OpId, OpMeta, set_task_fields};
    let mut write = store.begin_write().expect("write");
    let (account, device) = store_identity(&write);
    let task = *write.view().tasks.keys().next().expect("a task");
    let mut clock = HlcClock::resume(device, write.last_hlc().expect("clock").expect("ops"));
    let meta = OpMeta {
        id: OpId::from_bytes(*uuid_bytes()),
        device,
        actor: ActorId::from_bytes(*account.as_bytes()),
        hlc: clock.tick(now).expect("tick"),
    };
    let op = set_task_fields(write.view(), task, patch, meta).expect("patch");
    write.append(&op, now).expect("append");
    write.commit().expect("commit");
}

/// A relay that answers every request with 503 unavailable.
pub struct Rejecting<T> {
    pub inner: T,
}

impl<T: Transport> Transport for Rejecting<T> {
    fn send(&self, _request: Request<'_>) -> Result<Response, TransportError> {
        Ok(Response {
            status: 503,
            body: br#"{"code":"unavailable"}"#.to_vec(),
            retry_after: None,
            request_id: None,
        })
    }
}
