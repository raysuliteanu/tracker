//! The rules a keyring must follow (docs/sync-encryption.md, "Project keys and
//! epochs" and "Account identity and Inbox"). Any break stops sync, because
//! continuing could encrypt under the wrong key.

use std::collections::BTreeMap;
#[cfg(feature = "sharing")]
use std::collections::BTreeSet;

use thiserror::Error;
use tracker_crypto::{DeviceNameRecord, KeyEpoch, KeyringRecord, ProjectKey};
#[cfg(feature = "sharing")]
use tracker_crypto::{KemAlgorithm, KemSeed, MembershipState, ProjectOpIdKey, SharingRecord};
#[cfg(feature = "sharing")]
use zeroize::Zeroizing;

/// Keyring record type `09`, a device's name.
const DEVICE_NAME: u8 = 0x09;

#[derive(Debug, Clone, PartialEq, Eq, Error)]
pub enum KeyringConflict {
    #[error("a project's key for one epoch was changed")]
    KeyChanged,
    #[error("a project moved to another stream")]
    StreamChanged,
    #[error("two projects share a stream")]
    SharedStream,
    #[error("a project uses the keyring stream")]
    KeyringStream,
    #[error("a project's key epochs are not consecutive from 1")]
    EpochGap,
    #[error("the account has two different identities")]
    IdentityChanged,
    /// A type `09` record whose body is malformed or whose name is invalid.
    #[error("a device name in the keyring is malformed")]
    DeviceName,
    /// Two type `03` records with one `alg` and different seeds.
    #[cfg(feature = "sharing")]
    #[error("the account has two different encryption keys for one algorithm")]
    EncryptionKeyChanged,
    /// A record of a sharing type whose body is malformed.
    #[cfg(feature = "sharing")]
    #[error("a sharing record in the keyring is malformed")]
    Malformed,
    /// A type `07` record for a project that no type `01` record maps.
    #[cfg(feature = "sharing")]
    #[error("a project has a roster record but no key")]
    RosterWithoutProject,
    /// A second type `04` record for a project that differs from the first,
    /// or a type `04` and a type `01` record for one project or stream.
    #[cfg(feature = "sharing")]
    #[error("a shared project's record conflicts with another record")]
    SharedProjectChanged,
    /// A type `05` or `06` record for a project that no type `04` record
    /// maps.
    #[cfg(feature = "sharing")]
    #[error("a shared project's later key or membership record has no shared project")]
    SharedRecordWithoutProject,
}

/// A confirmed keyring record that this version keeps but does not apply,
/// so that a front end can say an upgrade may be needed.
#[cfg(feature = "sharing")]
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum SkippedRecord {
    /// Type `06` with a state other than left or rejoined. The latest known
    /// state still decides.
    UnknownMembershipState { project: [u8; 16], state: u8 },
}

/// The first type `08` record for an own project and epoch: a removal the
/// owner has begun, whose epoch's content key is withheld from `account`.
#[cfg(feature = "sharing")]
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) struct BegunRemoval {
    pub account: [u8; 32],
    /// Whether the keyring held the epoch's content key before this record,
    /// so that whom the key reached is unknown and it must not be used.
    pub after_key: bool,
}

/// The mapping of a project shared with this account, from its type `04`
/// record.
#[cfg(feature = "sharing")]
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) struct JoinedProject {
    pub stream: [u8; 32],
    pub owner: [u8; 32],
    pub owner_key: [u8; 32],
}

/// A type `04` record as applied: the mapping, the record's encoding, which a
/// repeat must equal, its keys, and the latest type `06` state. The keys live
/// only here and in the encrypted keyring image, like an own project's.
#[cfg(feature = "sharing")]
struct Joined {
    project: JoinedProject,
    encoded: Zeroizing<Vec<u8>>,
    op_id_key: ProjectOpIdKey,
    /// The key for epoch `n` is at `n - 1`.
    keys: Vec<ProjectKey>,
    left: bool,
}

struct ProjectKeys {
    stream: [u8; 32],
    /// The key for epoch `n` is at `n - 1`.
    keys: Vec<ProjectKey>,
}

/// The confirmed keyring, as applied so far.
pub(crate) struct KeyringState {
    keyring_stream: [u8; 32],
    projects: BTreeMap<[u8; 16], ProjectKeys>,
    streams: BTreeMap<[u8; 32], [u8; 16]>,
    identity: Option<([u8; 16], [u8; 16])>,
    /// Type `09`: the person's name for each device, the latest in keyring
    /// order deciding.
    device_names: BTreeMap<[u8; 16], String>,
    /// Type `03`: the account's encryption key seeds, one per `alg`.
    #[cfg(feature = "sharing")]
    encryption_seeds: BTreeMap<KemAlgorithm, KemSeed>,
    /// Type `03` records of an `alg` this version does not support: kept,
    /// skipped and reported.
    #[cfg(feature = "sharing")]
    unsupported_seeds: BTreeMap<u8, Zeroizing<Vec<u8>>>,
    /// Type `07`: this account's own projects that have a roster.
    #[cfg(feature = "sharing")]
    rosters: BTreeSet<[u8; 16]>,
    /// Type `04`: projects shared with this account, with type `06` applied.
    #[cfg(feature = "sharing")]
    joined: BTreeMap<[u8; 16], Joined>,
    /// Type `08`, by project and epoch: the first record decides.
    #[cfg(feature = "sharing")]
    removals: BTreeMap<([u8; 16], u32), BegunRemoval>,
    /// Records kept and not applied, in keyring order.
    #[cfg(feature = "sharing")]
    skipped: Vec<SkippedRecord>,
}

impl KeyringState {
    pub fn new(keyring_stream: [u8; 32]) -> Self {
        Self {
            keyring_stream,
            projects: BTreeMap::new(),
            streams: BTreeMap::new(),
            identity: None,
            device_names: BTreeMap::new(),
            #[cfg(feature = "sharing")]
            encryption_seeds: BTreeMap::new(),
            #[cfg(feature = "sharing")]
            unsupported_seeds: BTreeMap::new(),
            #[cfg(feature = "sharing")]
            rosters: BTreeSet::new(),
            #[cfg(feature = "sharing")]
            joined: BTreeMap::new(),
            #[cfg(feature = "sharing")]
            removals: BTreeMap::new(),
            #[cfg(feature = "sharing")]
            skipped: Vec::new(),
        }
    }

    /// Checks a record against the confirmed ones, and adds it if it is new.
    /// A record equal to a confirmed one changes nothing.
    pub fn apply(&mut self, record: KeyringRecord) -> Result<(), KeyringConflict> {
        match record {
            KeyringRecord::ProjectKey {
                project_id,
                stream,
                epoch,
                key,
            } => self.apply_project_key(project_id, stream, epoch, key),
            KeyringRecord::AccountIdentity {
                person_id,
                inbox_project_id,
            } => match self.identity {
                Some(identity) if identity != (person_id, inbox_project_id) => {
                    Err(KeyringConflict::IdentityChanged)
                }
                _ => {
                    self.identity = Some((person_id, inbox_project_id));
                    Ok(())
                }
            },
            KeyringRecord::Unknown { record_type, body } if record_type == DEVICE_NAME => {
                let name = DeviceNameRecord::decode(record_type, &body)
                    .ok()
                    .flatten()
                    .ok_or(KeyringConflict::DeviceName)?;
                self.device_names
                    .insert(name.device_id(), name.name().to_owned());
                Ok(())
            }
            #[cfg(feature = "sharing")]
            KeyringRecord::Unknown { record_type, body } => {
                self.apply_sharing_record(record_type, &body)
            }
            // Kept by the store, and skipped here until a version understands it.
            #[cfg(not(feature = "sharing"))]
            KeyringRecord::Unknown { .. } => Ok(()),
        }
    }

    /// Applies the sharing types that this version reads. A second `03` with
    /// the same bytes is harmless; one with the same `alg` that differs is a
    /// conflict. A `07` needs its project's `01`, and repeats are harmless.
    /// A `04` is recorded with its keys, and must not differ from an earlier
    /// `04` or share a project or stream with a `01`. A `05` or `06` needs its
    /// `04`. A `05` adds the key of the next epoch after those the project
    /// holds; a repeat with the same key is harmless, and another key or a
    /// gap is a conflict. A `06` sets the project's state, the latest
    /// deciding; one of an unknown state is kept, skipped and reported. The
    /// first `08` for a project and epoch decides; later ones are ignored.
    #[cfg(feature = "sharing")]
    fn apply_sharing_record(
        &mut self,
        record_type: u8,
        body: &[u8],
    ) -> Result<(), KeyringConflict> {
        match SharingRecord::decode(record_type, body) {
            Ok(Some(SharingRecord::EncryptionSeed(seed))) => {
                match self.encryption_seeds.get(&seed.alg()) {
                    Some(known) if known.expose() == seed.expose() => Ok(()),
                    Some(_) => Err(KeyringConflict::EncryptionKeyChanged),
                    None => {
                        self.encryption_seeds.insert(seed.alg(), seed);
                        Ok(())
                    }
                }
            }
            Ok(Some(SharingRecord::UnsupportedEncryptionSeed { alg, seed })) => {
                match self.unsupported_seeds.get(&alg) {
                    Some(known) if **known == *seed => Ok(()),
                    Some(_) => Err(KeyringConflict::EncryptionKeyChanged),
                    None => {
                        self.unsupported_seeds.insert(alg, seed);
                        Ok(())
                    }
                }
            }
            Ok(Some(SharingRecord::Roster { project_id })) => {
                if !self.projects.contains_key(&project_id) {
                    return Err(KeyringConflict::RosterWithoutProject);
                }
                self.rosters.insert(project_id);
                Ok(())
            }
            Ok(Some(record @ SharingRecord::SharedProject { .. })) => {
                self.apply_shared_project(record)
            }
            Ok(Some(SharingRecord::RemovalBegun {
                project_id,
                new_epoch,
                account_id,
            })) => {
                let after_key = self.key(&project_id, new_epoch).is_some();
                self.removals
                    .entry((project_id, new_epoch.get()))
                    .or_insert(BegunRemoval {
                        account: account_id,
                        after_key,
                    });
                Ok(())
            }
            Ok(Some(SharingRecord::SharedProjectKey {
                project_id,
                epoch,
                key,
            })) => {
                let joined = self
                    .joined
                    .get_mut(&project_id)
                    .ok_or(KeyringConflict::SharedRecordWithoutProject)?;
                let index = (epoch.get() - 1) as usize;
                match joined.keys.get(index) {
                    Some(held) if held.expose() == key.expose() => Ok(()),
                    Some(_) => Err(KeyringConflict::KeyChanged),
                    None if index == joined.keys.len() => {
                        joined.keys.push(key);
                        Ok(())
                    }
                    None => Err(KeyringConflict::EpochGap),
                }
            }
            Ok(Some(SharingRecord::Membership { project_id, state })) => {
                let joined = self
                    .joined
                    .get_mut(&project_id)
                    .ok_or(KeyringConflict::SharedRecordWithoutProject)?;
                match state {
                    MembershipState::Left => joined.left = true,
                    MembershipState::Rejoined => joined.left = false,
                    MembershipState::Unknown(state) => {
                        self.skipped.push(SkippedRecord::UnknownMembershipState {
                            project: project_id,
                            state,
                        });
                    }
                }
                Ok(())
            }
            Ok(None) => Ok(()),
            Err(_) => Err(KeyringConflict::Malformed),
        }
    }

    #[cfg(feature = "sharing")]
    fn apply_shared_project(&mut self, record: SharingRecord) -> Result<(), KeyringConflict> {
        let encoded = record.encode();
        let SharingRecord::SharedProject {
            project_id,
            project_stream,
            owner_account,
            owner_account_key,
            op_id_key,
            keys,
        } = record
        else {
            return Err(KeyringConflict::Malformed);
        };
        if project_stream == self.keyring_stream {
            return Err(KeyringConflict::KeyringStream);
        }
        if let Some(known) = self.joined.get(&project_id) {
            return if *known.encoded == *encoded {
                Ok(())
            } else {
                Err(KeyringConflict::SharedProjectChanged)
            };
        }
        if self.projects.contains_key(&project_id) || self.stream_taken(&project_stream) {
            return Err(KeyringConflict::SharedProjectChanged);
        }
        self.joined.insert(
            project_id,
            Joined {
                project: JoinedProject {
                    stream: project_stream,
                    owner: owner_account,
                    owner_key: owner_account_key,
                },
                encoded,
                op_id_key,
                keys: keys
                    .iter()
                    .map(|(_, key)| ProjectKey::from_bytes(*key.expose()))
                    .collect(),
                left: false,
            },
        );
        Ok(())
    }

    /// Whether a type `01` or `04` record maps the stream.
    #[cfg(feature = "sharing")]
    fn stream_taken(&self, stream: &[u8; 32]) -> bool {
        self.streams.contains_key(stream)
            || self
                .joined
                .values()
                .any(|joined| joined.project.stream == *stream)
    }

    /// Whether the confirmed keyring makes a waiting proposal of a type that
    /// `KeyringRecord` does not know unnecessary. A type `03` proposal is
    /// settled once a seed for its `alg` is confirmed, as after another device
    /// won the race, a type `07` once its project has one, a type `04` once
    /// any record maps its project or stream, a type `05` once the project
    /// holds a key for its epoch (or has no `04`), and a type `06` once the
    /// project is in its state (or has no `04`), and a type `08` once any
    /// `08` for its project and epoch is confirmed, whichever account it
    /// names; any other is dropped, as before.
    pub fn settles_unknown(&self, record_type: u8, body: &[u8]) -> bool {
        // This version proposes a device's name only while the keyring names
        // it not at all, so any name settles it.
        if let Ok(Some(name)) = DeviceNameRecord::decode(record_type, body) {
            return self.device_names.contains_key(&name.device_id());
        }
        #[cfg(feature = "sharing")]
        match SharingRecord::decode(record_type, body) {
            Ok(Some(SharingRecord::EncryptionSeed(seed))) => {
                return self.encryption_seeds.contains_key(&seed.alg());
            }
            Ok(Some(SharingRecord::Roster { project_id })) => {
                return self.rosters.contains(&project_id);
            }
            // Settled by the same record, and dropped if any other record
            // maps its project or stream: appending it then would break the
            // keyring (step 6 of accepting an invitation, evaluated again).
            Ok(Some(SharingRecord::SharedProject {
                project_id,
                project_stream,
                ..
            })) => {
                return project_stream == self.keyring_stream
                    || self.joined.contains_key(&project_id)
                    || self.projects.contains_key(&project_id)
                    || self.stream_taken(&project_stream);
            }
            Ok(Some(SharingRecord::SharedProjectKey {
                project_id, epoch, ..
            })) => {
                return self
                    .joined
                    .get(&project_id)
                    .is_none_or(|joined| joined.keys.len() >= epoch.get() as usize);
            }
            Ok(Some(SharingRecord::Membership { project_id, state })) => {
                return self
                    .joined
                    .get(&project_id)
                    .is_none_or(|joined| joined.left == (state == MembershipState::Left));
            }
            Ok(Some(SharingRecord::RemovalBegun {
                project_id,
                new_epoch,
                ..
            })) => {
                return self.removals.contains_key(&(project_id, new_epoch.get()));
            }
            _ => {}
        }
        let _ = (record_type, body);
        true
    }

    /// The account's confirmed encryption key seed for `alg`.
    #[cfg(feature = "sharing")]
    pub fn encryption_seed(&self, alg: KemAlgorithm) -> Option<&KemSeed> {
        self.encryption_seeds.get(&alg)
    }

    /// Every confirmed seed of a supported `alg`, in ascending order of `alg`.
    #[cfg(feature = "sharing")]
    pub fn encryption_seeds(&self) -> impl Iterator<Item = &KemSeed> {
        self.encryption_seeds.values()
    }

    /// The `alg` of each confirmed type `03` record that this version does
    /// not support.
    #[cfg(feature = "sharing")]
    pub fn unsupported_seed_algs(&self) -> Vec<u8> {
        self.unsupported_seeds.keys().copied().collect()
    }

    /// Whether a type `07` record says that this own project has a roster.
    #[cfg(feature = "sharing")]
    pub fn has_roster(&self, project: &[u8; 16]) -> bool {
        self.rosters.contains(project)
    }

    /// This account's own projects that have a roster, from type `07`.
    #[cfg(feature = "sharing")]
    pub fn rosters(&self) -> impl Iterator<Item = &[u8; 16]> {
        self.rosters.iter()
    }

    /// The removal begun at `epoch` of an own project, from the first type
    /// `08` record for it.
    #[cfg(feature = "sharing")]
    pub fn begun_removal(&self, project: &[u8; 16], epoch: u32) -> Option<BegunRemoval> {
        self.removals.get(&(*project, epoch)).copied()
    }

    /// The projects shared with this account, from type `04`.
    #[cfg(feature = "sharing")]
    pub fn joined(&self) -> impl Iterator<Item = (&[u8; 16], &JoinedProject)> {
        self.joined
            .iter()
            .map(|(project, joined)| (project, &joined.project))
    }

    /// The type `04` record of a shared project, as encoded, to compare with
    /// the one an invitation yields.
    #[cfg(feature = "sharing")]
    pub fn joined_record(&self, project: &[u8; 16]) -> Option<&[u8]> {
        self.joined
            .get(project)
            .map(|joined| joined.encoded.as_slice())
    }

    /// Whether the latest type `06` record says this account left the
    /// project. A project with none is joined.
    #[cfg(feature = "sharing")]
    pub fn has_left(&self, project: &[u8; 16]) -> bool {
        self.joined.get(project).is_some_and(|joined| joined.left)
    }

    /// A shared project's stream, latest epoch and its key, for new uploads.
    #[cfg(feature = "sharing")]
    pub fn joined_latest(&self, project: &[u8; 16]) -> Option<([u8; 32], KeyEpoch, &ProjectKey)> {
        let joined = self.joined.get(project)?;
        let key = joined.keys.last()?;
        let epoch = KeyEpoch::new(u32::try_from(joined.keys.len()).ok()?)?;
        Some((joined.project.stream, epoch, key))
    }

    /// A shared project's op-ID key, from its type `04` record.
    #[cfg(feature = "sharing")]
    pub fn joined_op_id_key(&self, project: &[u8; 16]) -> Option<&ProjectOpIdKey> {
        self.joined.get(project).map(|joined| &joined.op_id_key)
    }

    /// Confirmed records kept and not applied, in keyring order.
    #[cfg(feature = "sharing")]
    pub fn skipped(&self) -> &[SkippedRecord] {
        &self.skipped
    }

    fn apply_project_key(
        &mut self,
        project: [u8; 16],
        stream: [u8; 32],
        epoch: KeyEpoch,
        key: ProjectKey,
    ) -> Result<(), KeyringConflict> {
        if stream == self.keyring_stream {
            return Err(KeyringConflict::KeyringStream);
        }
        #[cfg(feature = "sharing")]
        if self.joined.contains_key(&project)
            || self
                .joined
                .values()
                .any(|joined| joined.project.stream == stream)
        {
            return Err(KeyringConflict::SharedProjectChanged);
        }
        if self
            .streams
            .get(&stream)
            .is_some_and(|owner| *owner != project)
        {
            return Err(KeyringConflict::SharedStream);
        }
        let index = (epoch.get() - 1) as usize;
        match self.projects.get_mut(&project) {
            None if epoch != KeyEpoch::FIRST => Err(KeyringConflict::EpochGap),
            None => {
                self.streams.insert(stream, project);
                self.projects.insert(
                    project,
                    ProjectKeys {
                        stream,
                        keys: vec![key],
                    },
                );
                Ok(())
            }
            Some(known) if known.stream != stream => Err(KeyringConflict::StreamChanged),
            Some(known) => match known.keys.get(index) {
                Some(existing) if existing.expose() == key.expose() => Ok(()),
                Some(_) => Err(KeyringConflict::KeyChanged),
                None if index == known.keys.len() => {
                    known.keys.push(key);
                    Ok(())
                }
                None => Err(KeyringConflict::EpochGap),
            },
        }
    }

    /// The name of each device that the keyring names.
    pub fn device_names(&self) -> &BTreeMap<[u8; 16], String> {
        &self.device_names
    }

    pub fn identity(&self) -> Option<([u8; 16], [u8; 16])> {
        self.identity
    }

    /// The project's stream, latest epoch and its key, for new uploads.
    pub fn latest(&self, project: &[u8; 16]) -> Option<([u8; 32], KeyEpoch, &ProjectKey)> {
        let known = self.projects.get(project)?;
        let key = known.keys.last()?;
        let epoch = KeyEpoch::new(u32::try_from(known.keys.len()).ok()?)?;
        Some((known.stream, epoch, key))
    }

    /// Every project the keyring maps.
    pub fn projects(&self) -> impl Iterator<Item = &[u8; 16]> {
        self.projects.keys()
    }

    /// The key for one epoch, of an own or a shared project, to open
    /// historical records.
    pub fn key(&self, project: &[u8; 16], epoch: KeyEpoch) -> Option<&ProjectKey> {
        let index = (epoch.get() - 1) as usize;
        #[cfg(feature = "sharing")]
        if let Some(joined) = self.joined.get(project) {
            return joined.keys.get(index);
        }
        self.projects.get(project)?.keys.get(index)
    }
}

#[cfg(test)]
mod tests {
    use tracker_crypto::{KeyEpoch, KeyringRecord, ProjectKey};

    use super::{KeyringConflict, KeyringState};

    const KEYRING: [u8; 32] = [99; 32];

    fn project_key(project: u8, stream: u8, epoch: u32, key: u8) -> KeyringRecord {
        KeyringRecord::ProjectKey {
            project_id: [project; 16],
            stream: [stream; 32],
            epoch: KeyEpoch::new(epoch).expect("epoch"),
            key: ProjectKey::from_bytes([key; 32]),
        }
    }

    fn identity(person: u8, inbox: u8) -> KeyringRecord {
        KeyringRecord::AccountIdentity {
            person_id: [person; 16],
            inbox_project_id: [inbox; 16],
        }
    }

    fn state(records: Vec<KeyringRecord>) -> KeyringState {
        let mut state = KeyringState::new(KEYRING);
        for record in records {
            state.apply(record).expect("valid record");
        }
        state
    }

    #[test]
    fn epochs_add_keys_on_one_stream() {
        let state = state(vec![project_key(1, 10, 1, 7), project_key(1, 10, 2, 8)]);

        let (stream, epoch, key) = state.latest(&[1; 16]).expect("mapped");
        assert_eq!((stream, epoch.get(), key.expose()), ([10; 32], 2, &[8; 32]));
        let first = state.key(&[1; 16], KeyEpoch::FIRST).expect("epoch 1");
        assert_eq!(first.expose(), &[7; 32]);
    }

    #[test]
    fn an_identical_record_changes_nothing() {
        let mut state = state(vec![project_key(1, 10, 1, 7), identity(2, 3)]);

        assert_eq!(state.apply(project_key(1, 10, 1, 7)), Ok(()));
        assert_eq!(state.apply(identity(2, 3)), Ok(()));
        assert_eq!(
            state.latest(&[1; 16]).map(|(_, epoch, _)| epoch.get()),
            Some(1)
        );
    }

    #[test]
    fn conflicting_records_are_refused() {
        for (records, conflict, expected) in [
            (
                vec![project_key(1, 10, 1, 7)],
                project_key(1, 10, 1, 8),
                KeyringConflict::KeyChanged,
            ),
            (
                vec![project_key(1, 10, 1, 7)],
                project_key(1, 11, 2, 8),
                KeyringConflict::StreamChanged,
            ),
            (
                vec![project_key(1, 10, 1, 7)],
                project_key(2, 10, 1, 8),
                KeyringConflict::SharedStream,
            ),
            (
                vec![],
                project_key(1, 99, 1, 7),
                KeyringConflict::KeyringStream,
            ),
            (vec![], project_key(1, 10, 2, 7), KeyringConflict::EpochGap),
            (
                vec![project_key(1, 10, 1, 7)],
                project_key(1, 10, 3, 8),
                KeyringConflict::EpochGap,
            ),
            (
                vec![identity(2, 3)],
                identity(2, 4),
                KeyringConflict::IdentityChanged,
            ),
        ] {
            let mut state = state(records);
            assert_eq!(state.apply(conflict), Err(expected.clone()), "{expected}");
        }
    }

    #[test]
    fn unknown_records_are_skipped() {
        let mut state = state(vec![]);

        // Type 09 is a device name since device removal; 0A is Stage 2's.
        assert_eq!(
            state.apply(KeyringRecord::Unknown {
                record_type: 0x0A,
                body: vec![1].into()
            }),
            Ok(())
        );
        assert!(state.latest(&[1; 16]).is_none());
        assert_eq!(state.identity(), None);
    }

    fn name(device: u8, name: &str) -> KeyringRecord {
        let body = [&[device; 16][..], &[name.len() as u8], name.as_bytes()].concat();
        KeyringRecord::Unknown {
            record_type: 9,
            body: body.into(),
        }
    }

    #[test]
    fn the_latest_device_name_decides_and_a_malformed_one_is_refused() {
        let mut state = state(vec![name(1, "laptop"), name(2, "phone"), name(1, "work")]);

        assert_eq!(
            state.device_names().get(&[1; 16]).map(String::as_str),
            Some("work")
        );
        assert_eq!(
            state.device_names().get(&[2; 16]).map(String::as_str),
            Some("phone")
        );
        assert!(state.settles_unknown(9, &[&[2; 16][..], &[1], b"x"].concat()));
        assert!(!state.settles_unknown(9, &[&[3; 16][..], &[1], b"x"].concat()));
        assert_eq!(
            state.apply(KeyringRecord::Unknown {
                record_type: 9,
                body: vec![1].into()
            }),
            Err(KeyringConflict::DeviceName)
        );
    }

    #[cfg(feature = "sharing")]
    fn seed(alg: u8, byte: u8, length: usize) -> KeyringRecord {
        KeyringRecord::Unknown {
            record_type: 3,
            body: [vec![alg], vec![byte; length]].concat().into(),
        }
    }

    #[cfg(feature = "sharing")]
    #[test]
    fn encryption_seeds_follow_the_type_03_rules() {
        use tracker_crypto::KemAlgorithm;

        let mut state = state(vec![seed(1, 7, 32), seed(9, 5, 40)]);
        assert_eq!(state.apply(seed(1, 7, 32)), Ok(()), "a repeat is harmless");
        assert_eq!(state.apply(seed(9, 5, 40)), Ok(()));
        assert_eq!(
            state
                .encryption_seed(KemAlgorithm::XWing)
                .map(|seed| seed.expose().to_vec()),
            Some(vec![7; 32])
        );
        assert_eq!(state.unsupported_seed_algs(), vec![9], "kept and reported");
        assert_eq!(
            state.apply(seed(1, 8, 32)),
            Err(KeyringConflict::EncryptionKeyChanged)
        );
        assert_eq!(state.apply(seed(1, 7, 31)), Err(KeyringConflict::Malformed));
    }

    #[cfg(feature = "sharing")]
    #[test]
    fn a_seed_proposal_is_settled_once_a_seed_for_its_alg_is_confirmed() {
        let mut state = state(vec![]);
        let body = [vec![1], vec![7; 32]].concat();
        assert!(!state.settles_unknown(3, &body));
        state.apply(seed(1, 8, 32)).expect("seed");
        assert!(state.settles_unknown(3, &body), "another device won");
        assert!(state.settles_unknown(9, &[1]), "other types are dropped");
    }
    #[cfg(feature = "sharing")]
    fn roster(project: u8) -> KeyringRecord {
        KeyringRecord::Unknown {
            record_type: 7,
            body: vec![project; 16].into(),
        }
    }

    #[cfg(feature = "sharing")]
    fn shared(project: u8, stream: u8, owner_key: u8) -> KeyringRecord {
        let body = [
            vec![project; 16],
            vec![stream; 32],
            vec![5; 32],
            vec![owner_key; 32],
            vec![6; 32],
            vec![0, 1, 0, 0, 0, 1],
            vec![7; 32],
        ]
        .concat();
        KeyringRecord::Unknown {
            record_type: 4,
            body: body.into(),
        }
    }

    #[cfg(feature = "sharing")]
    #[test]
    fn a_roster_record_needs_its_project_and_repeats_are_harmless() {
        let mut state = state(vec![]);
        assert_eq!(
            state.apply(roster(1)),
            Err(KeyringConflict::RosterWithoutProject)
        );
        state.apply(project_key(1, 10, 1, 7)).expect("project");
        assert!(!state.settles_unknown(7, &[1; 16]));
        assert_eq!(state.apply(roster(1)), Ok(()));
        assert_eq!(state.apply(roster(1)), Ok(()), "a repeat is harmless");
        assert!(state.has_roster(&[1; 16]));
        assert!(state.settles_unknown(7, &[1; 16]));
        assert_eq!(state.rosters().count(), 1);
    }

    #[cfg(feature = "sharing")]
    #[test]
    fn a_shared_project_record_follows_the_type_04_rules() {
        let mut state = state(vec![project_key(1, 10, 1, 7)]);
        state.apply(shared(2, 20, 8)).expect("shared");
        assert_eq!(state.apply(shared(2, 20, 8)), Ok(()), "the same record");
        let joined: Vec<_> = state
            .joined()
            .map(|(project, joined)| (*project, *joined))
            .collect();
        assert_eq!(joined.len(), 1);
        assert_eq!(joined[0].1.stream, [20; 32]);
        assert_eq!(joined[0].1.owner_key, [8; 32]);
        for (record, why) in [
            (shared(2, 20, 9), "a second record that differs"),
            (shared(1, 21, 8), "the project of a type 01 record"),
            (shared(3, 10, 8), "the stream of a type 01 record"),
            (shared(3, 20, 8), "the stream of another shared project"),
            (
                project_key(2, 22, 1, 7),
                "a type 01 record for a shared project",
            ),
            (
                project_key(3, 20, 1, 7),
                "a type 01 record on a shared stream",
            ),
        ] {
            assert_eq!(
                state.apply(record),
                Err(KeyringConflict::SharedProjectChanged),
                "{why}"
            );
        }
        assert_eq!(
            state.apply(shared(4, 99, 8)),
            Err(KeyringConflict::KeyringStream)
        );
    }

    #[cfg(feature = "sharing")]
    fn membership(project: u8, state: u8) -> KeyringRecord {
        KeyringRecord::Unknown {
            record_type: 6,
            body: [vec![project; 16], vec![state]].concat().into(),
        }
    }

    #[cfg(feature = "sharing")]
    fn later_key(project: u8, epoch: u32) -> KeyringRecord {
        KeyringRecord::Unknown {
            record_type: 5,
            body: [vec![project; 16], epoch.to_be_bytes().to_vec(), vec![9; 32]]
                .concat()
                .into(),
        }
    }

    #[cfg(feature = "sharing")]
    #[test]
    fn a_shared_project_keeps_its_keys_and_op_id_key() {
        let state = state(vec![shared(2, 20, 8)]);

        let (stream, epoch, key) = state.joined_latest(&[2; 16]).expect("joined");
        assert_eq!((stream, epoch.get(), key.expose()), ([20; 32], 1, &[7; 32]));
        let first = state.key(&[2; 16], KeyEpoch::FIRST).expect("epoch 1");
        assert_eq!(first.expose(), &[7; 32]);
        assert!(state.key(&[2; 16], KeyEpoch::new(2).expect("2")).is_none());
        assert_eq!(
            state.joined_op_id_key(&[2; 16]).map(|key| *key.expose()),
            Some([6; 32])
        );
        assert!(state.latest(&[2; 16]).is_none(), "not an own project");
        assert!(!state.has_left(&[2; 16]));
    }

    #[cfg(feature = "sharing")]
    #[test]
    fn the_latest_membership_record_decides() {
        let mut state = state(vec![shared(2, 20, 8)]);

        state.apply(membership(2, 1)).expect("left");
        assert!(state.has_left(&[2; 16]));
        assert!(state.settles_unknown(6, &[vec![2; 16], vec![1]].concat()));
        assert!(!state.settles_unknown(6, &[vec![2; 16], vec![2]].concat()));
        state.apply(membership(2, 2)).expect("rejoined");
        assert!(!state.has_left(&[2; 16]));
        state.apply(membership(2, 1)).expect("left again");
        assert!(state.has_left(&[2; 16]));
        assert!(state.skipped().is_empty());
    }

    #[cfg(feature = "sharing")]
    #[test]
    fn an_unknown_membership_state_is_kept_skipped_and_reported() {
        let mut state = state(vec![shared(2, 20, 8), membership(2, 1)]);

        assert_eq!(state.apply(membership(2, 9)), Ok(()));

        assert!(state.has_left(&[2; 16]), "skipped: the left record decides");
        assert_eq!(
            state.skipped(),
            &[super::SkippedRecord::UnknownMembershipState {
                project: [2; 16],
                state: 9
            }]
        );
    }

    #[cfg(feature = "sharing")]
    #[test]
    fn a_later_content_key_adds_the_next_epoch() {
        let mut state = state(vec![shared(2, 20, 8)]);
        let body = |record: KeyringRecord| match record {
            KeyringRecord::Unknown { body, .. } => body.to_vec(),
            _ => unreachable!("a sharing record"),
        };
        assert!(!state.settles_unknown(5, &body(later_key(2, 2))));

        assert_eq!(state.apply(later_key(2, 2)), Ok(()));
        assert_eq!(state.apply(later_key(2, 2)), Ok(()), "a repeat is harmless");

        let (_, epoch, key) = state.joined_latest(&[2; 16]).expect("joined");
        assert_eq!((epoch.get(), key.expose()), (2, &[9; 32]));
        assert!(state.skipped().is_empty());
        assert!(state.settles_unknown(5, &body(later_key(2, 2))));
        assert!(!state.settles_unknown(5, &body(later_key(2, 3))));
        let other_key = KeyringRecord::Unknown {
            record_type: 5,
            body: [vec![2; 16], 2u32.to_be_bytes().to_vec(), vec![8; 32]]
                .concat()
                .into(),
        };
        assert_eq!(state.apply(other_key), Err(KeyringConflict::KeyChanged));
        assert_eq!(state.apply(later_key(2, 4)), Err(KeyringConflict::EpochGap));
    }

    #[cfg(feature = "sharing")]
    #[test]
    fn a_membership_or_later_key_without_its_shared_project_is_an_error() {
        let mut state = state(vec![project_key(1, 10, 1, 7)]);
        assert_eq!(
            state.apply(membership(1, 1)),
            Err(KeyringConflict::SharedRecordWithoutProject)
        );
        assert_eq!(
            state.apply(later_key(3, 2)),
            Err(KeyringConflict::SharedRecordWithoutProject)
        );
    }

    #[cfg(feature = "sharing")]
    fn begun(project: u8, epoch: u32, account: u8) -> KeyringRecord {
        KeyringRecord::Unknown {
            record_type: 8,
            body: [
                vec![project; 16],
                epoch.to_be_bytes().to_vec(),
                vec![account; 32],
            ]
            .concat()
            .into(),
        }
    }

    #[cfg(feature = "sharing")]
    #[test]
    fn the_first_removal_begun_for_an_epoch_decides() {
        let mut state = state(vec![project_key(1, 10, 1, 7)]);
        let body = |record: KeyringRecord| match record {
            KeyringRecord::Unknown { body, .. } => body.to_vec(),
            _ => unreachable!("a sharing record"),
        };
        assert_eq!(state.begun_removal(&[1; 16], 2), None);
        assert!(!state.settles_unknown(8, &body(begun(1, 2, 5))));

        state.apply(begun(1, 2, 5)).expect("begun");
        state.apply(begun(1, 2, 6)).expect("a later one is ignored");
        state.apply(begun(1, 2, 5)).expect("a repeat is harmless");

        let first = state.begun_removal(&[1; 16], 2).expect("begun");
        assert_eq!(first.account, [5; 32]);
        assert!(!first.after_key);
        assert!(state.settles_unknown(8, &body(begun(1, 2, 5))));
        assert!(
            state.settles_unknown(8, &body(begun(1, 2, 6))),
            "lost to the first"
        );
        assert!(!state.settles_unknown(8, &body(begun(1, 3, 5))));
        assert_eq!(state.begun_removal(&[1; 16], 3), None);
        assert!(state.skipped().is_empty());

        // A key that is in the keyring before the first `08` for its epoch.
        state.apply(project_key(1, 10, 2, 8)).expect("epoch 2");
        state.apply(project_key(1, 10, 3, 9)).expect("epoch 3");
        state.apply(begun(1, 3, 5)).expect("begun after the key");
        assert!(state.begun_removal(&[1; 16], 3).expect("begun").after_key);
        assert_eq!(
            state.apply(KeyringRecord::Unknown {
                record_type: 8,
                body: vec![1; 51].into(),
            }),
            Err(KeyringConflict::Malformed)
        );
    }

    #[cfg(feature = "sharing")]
    #[test]
    fn a_shared_project_proposal_is_settled_by_any_record_for_its_project_or_stream() {
        let state = state(vec![project_key(1, 10, 1, 7), shared(2, 20, 8)]);
        let body = |record: KeyringRecord| match record {
            KeyringRecord::Unknown { body, .. } => body.to_vec(),
            _ => unreachable!("a sharing record"),
        };

        assert!(!state.settles_unknown(4, &body(shared(3, 30, 8))));
        assert!(
            state.settles_unknown(4, &body(shared(2, 20, 8))),
            "the same"
        );
        assert!(state.settles_unknown(4, &body(shared(2, 21, 8))), "differs");
        assert!(state.settles_unknown(4, &body(shared(1, 31, 8))), "own");
        assert!(state.settles_unknown(4, &body(shared(3, 10, 8))), "stream");
        assert!(
            state.settles_unknown(6, &[vec![3; 16], vec![1]].concat()),
            "a membership record without its project is never appended"
        );
    }
}
