//! The rules a keyring must follow (docs/sync-encryption.md, "Project keys and
//! epochs" and "Account identity and Inbox"). Any break stops sync, because
//! continuing could encrypt under the wrong key.

use std::collections::BTreeMap;
#[cfg(feature = "sharing")]
use std::collections::BTreeSet;

use thiserror::Error;
#[cfg(feature = "sharing")]
use tracker_crypto::{KemAlgorithm, KemSeed, SharingRecord};
use tracker_crypto::{KeyEpoch, KeyringRecord, ProjectKey};
#[cfg(feature = "sharing")]
use zeroize::Zeroizing;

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
}

/// The mapping of a project shared with this account, from its type `04`
/// record. Its keys are read by the code that accepts invitations.
#[cfg(feature = "sharing")]
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) struct JoinedProject {
    pub stream: [u8; 32],
    pub owner: [u8; 32],
    pub owner_key: [u8; 32],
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
    /// Type `04`: projects shared with this account, with the record's
    /// encoding, which a repeat must equal.
    #[cfg(feature = "sharing")]
    joined: BTreeMap<[u8; 16], (JoinedProject, Zeroizing<Vec<u8>>)>,
}

impl KeyringState {
    pub fn new(keyring_stream: [u8; 32]) -> Self {
        Self {
            keyring_stream,
            projects: BTreeMap::new(),
            streams: BTreeMap::new(),
            identity: None,
            #[cfg(feature = "sharing")]
            encryption_seeds: BTreeMap::new(),
            #[cfg(feature = "sharing")]
            unsupported_seeds: BTreeMap::new(),
            #[cfg(feature = "sharing")]
            rosters: BTreeSet::new(),
            #[cfg(feature = "sharing")]
            joined: BTreeMap::new(),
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
    /// A `04` is recorded as a mapping, which must not differ from an
    /// earlier `04` or share a project or stream with a `01`. `05` and `06`
    /// stay skipped until the code that reads them.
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
            Ok(Some(
                record @ SharingRecord::SharedProject {
                    project_id,
                    project_stream,
                    owner_account,
                    owner_account_key,
                    ..
                },
            )) => {
                if project_stream == self.keyring_stream {
                    return Err(KeyringConflict::KeyringStream);
                }
                let encoded = record.encode();
                if let Some((_, known)) = self.joined.get(&project_id) {
                    return if **known == *encoded {
                        Ok(())
                    } else {
                        Err(KeyringConflict::SharedProjectChanged)
                    };
                }
                let stream_taken = self.streams.contains_key(&project_stream)
                    || self
                        .joined
                        .values()
                        .any(|(joined, _)| joined.stream == project_stream);
                if self.projects.contains_key(&project_id) || stream_taken {
                    return Err(KeyringConflict::SharedProjectChanged);
                }
                self.joined.insert(
                    project_id,
                    (
                        JoinedProject {
                            stream: project_stream,
                            owner: owner_account,
                            owner_key: owner_account_key,
                        },
                        encoded,
                    ),
                );
                Ok(())
            }
            // Types `05` and `06` are read by later versions of this client.
            Ok(Some(_) | None) => Ok(()),
            Err(_) => Err(KeyringConflict::Malformed),
        }
    }

    /// Whether the confirmed keyring makes a waiting proposal of a type that
    /// `KeyringRecord` does not know unnecessary. A type `03` proposal is
    /// settled once a seed for its `alg` is confirmed, as after another device
    /// won the race, and a type `07` once its project has one; any other is
    /// dropped, as before.
    pub fn settles_unknown(&self, record_type: u8, body: &[u8]) -> bool {
        #[cfg(feature = "sharing")]
        match SharingRecord::decode(record_type, body) {
            Ok(Some(SharingRecord::EncryptionSeed(seed))) => {
                return self.encryption_seeds.contains_key(&seed.alg());
            }
            Ok(Some(SharingRecord::Roster { project_id })) => {
                return self.rosters.contains(&project_id);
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

    /// The projects shared with this account, from type `04`.
    #[cfg(feature = "sharing")]
    pub fn joined(&self) -> impl Iterator<Item = (&[u8; 16], &JoinedProject)> {
        self.joined
            .iter()
            .map(|(project, (joined, _))| (project, joined))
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
                .any(|(joined, _)| joined.stream == stream)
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

    /// The key for one epoch, to open historical records.
    pub fn key(&self, project: &[u8; 16], epoch: KeyEpoch) -> Option<&ProjectKey> {
        self.projects
            .get(project)?
            .keys
            .get((epoch.get() - 1) as usize)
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

        assert_eq!(
            state.apply(KeyringRecord::Unknown {
                record_type: 9,
                body: vec![1].into()
            }),
            Ok(())
        );
        assert!(state.latest(&[1; 16]).is_none());
        assert_eq!(state.identity(), None);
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
}
