//! The rules a keyring must follow (docs/sync-encryption.md, "Project keys and
//! epochs" and "Account identity and Inbox"). Any break stops sync, because
//! continuing could encrypt under the wrong key.

use std::collections::BTreeMap;

use thiserror::Error;
use tracker_crypto::{KeyEpoch, KeyringRecord, ProjectKey};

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
}

impl KeyringState {
    pub fn new(keyring_stream: [u8; 32]) -> Self {
        Self {
            keyring_stream,
            projects: BTreeMap::new(),
            streams: BTreeMap::new(),
            identity: None,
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
            // Kept by the store, and skipped here until a version understands it.
            KeyringRecord::Unknown { .. } => Ok(()),
        }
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
}
