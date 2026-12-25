//! The signing device and digest of each envelope this device commits from a
//! pull or pushes, in every stream it reads (encryption specification, "The
//! device manifest"), and the one-time read, from sequence 0, of each stream
//! that an earlier version pulled.
//!
//! An envelope is recorded before the page that holds it is committed, so a
//! committed envelope is always recorded; one recorded and then not committed
//! is still in the stream. Rejected records count, since the stream holds
//! them, as the cut manifest of a member removal counts them.

use std::collections::HashMap;

use tracker_core::OpId;
use tracker_proto::{Entry, Envelope, StreamId, SyncAccountId};
use tracker_store::{
    DigestRead, EnvelopeSigner, KeyringEntry, OwnEnvelope, StreamCursor, StreamKind,
};

use super::{SyncEngine, parse_envelope, place};
use crate::{SyncError, Transport};

/// Where the one-time read of a stream reads it.
struct ReadRoute {
    path: String,
    owner: SyncAccountId,
    keyring: bool,
}

impl<T: Transport + ?Sized> SyncEngine<'_, T> {
    /// Records envelopes of `stream`, which `owner`'s account owns.
    pub(super) fn record_signers<'e>(
        &self,
        owner: SyncAccountId,
        stream: StreamId,
        envelopes: impl IntoIterator<Item = &'e Envelope>,
    ) -> Result<(), SyncError> {
        let signers = envelopes
            .into_iter()
            .map(|envelope| signer(envelope, owner))
            .collect::<Result<Vec<_>, _>>()?;
        self.store
            .record_envelope_signers(stream.as_bytes(), &signers)?;
        Ok(())
    }

    /// Records the envelopes of a push that the relay holds as they were
    /// sent. One it holds another envelope for is recorded when pulled.
    pub(super) fn record_pushed<'e>(
        &self,
        owner: SyncAccountId,
        stream: StreamId,
        sent: impl IntoIterator<Item = &'e Envelope>,
        held: &[Entry],
    ) -> Result<(), SyncError> {
        self.record_signers(
            owner,
            stream,
            sent.into_iter()
                .zip(held)
                .filter(|(sent, held)| held.envelope == **sent)
                .map(|(sent, _)| sent),
        )
    }

    /// Records the keyring entries of a whole keyring read again, as by a
    /// repair.
    pub(super) fn record_keyring_entries(&self, entries: &[KeyringEntry]) -> Result<(), SyncError> {
        let envelopes = entries
            .iter()
            .map(|entry| parse_envelope(&entry.envelope))
            .collect::<Result<Vec<_>, _>>()?;
        self.record_signers(self.account_id, self.keyring_stream, &envelopes)
    }

    /// Reads up to `pages` pages of each stream whose one-time read is not
    /// finished, recording signers and digests and applying nothing. A
    /// stream that does not sync now, as a project left, is skipped. A
    /// stream the relay does not serve as it should is returned with its
    /// error, and its read resumes at the next call; the others go on.
    pub fn read_older_envelopes(
        &mut self,
        pages: usize,
    ) -> Result<Vec<(StreamId, SyncError)>, SyncError> {
        let mut faults = Vec::new();
        for read in self.store.digest_reads()? {
            let stream = StreamId::from_bytes(read.stream);
            let Some(route) = self.read_route(stream)? else {
                continue;
            };
            match self.read_older_pages(&read, &route, pages) {
                Ok(()) => {}
                Err(
                    error @ (SyncError::RelayFault(_)
                    | SyncError::RelayBehind
                    | SyncError::Rejected { .. }
                    | SyncError::InvalidResponse(_)),
                ) => faults.push((stream, error)),
                Err(error) => return Err(error),
            }
        }
        Ok(faults)
    }

    /// Whether every envelope that this device committed or pushed in
    /// `streams` is recorded, with no one-time read of them left. The record
    /// covers each stream as far as this device pulled it, so a caller that
    /// needs a whole stream pulls it first.
    pub fn envelope_signers_complete(&self, streams: &[StreamId]) -> Result<bool, SyncError> {
        let streams: Vec<[u8; 32]> = streams.iter().map(|stream| *stream.as_bytes()).collect();
        Ok(self.store.envelope_signers_complete(&streams)?)
    }

    fn read_route(&self, stream: StreamId) -> Result<Option<ReadRoute>, SyncError> {
        if stream == self.keyring_stream {
            return Ok(Some(ReadRoute {
                path: format!("/v1/streams/{stream}"),
                owner: self.account_id,
                keyring: true,
            }));
        }
        for project in self.synced_projects() {
            let Some(route) = self.route(&project) else {
                continue;
            };
            if route.stream != stream {
                continue;
            }
            // The relay serves a removed member nothing of the project.
            #[cfg(feature = "sharing")]
            if self.is_removed(&project)? {
                return Ok(None);
            }
            return Ok(Some(ReadRoute {
                path: self.stream_path(&route),
                owner: route.owner,
                keyring: false,
            }));
        }
        Ok(None)
    }

    fn read_older_pages(
        &self,
        read: &DigestRead,
        route: &ReadRoute,
        pages: usize,
    ) -> Result<(), SyncError> {
        let stream = StreamId::from_bytes(read.stream);
        // In an own project stream, the ops it applied are found by their
        // wire op IDs, which need no key from the keyring. The store keeps
        // their envelopes only if the stream is not shared.
        let ops: HashMap<[u8; 32], OpId> = if !route.keyring && route.owner == self.account_id {
            let key = self.secrets.op_id_key.for_stream(stream.as_bytes());
            self.store
                .op_ids()?
                .into_iter()
                .map(|op| (key.wire_op_id(op.as_bytes()), op))
                .collect()
        } else {
            HashMap::new()
        };
        let mut cursor = StreamCursor {
            stream: read.stream,
            kind: if route.keyring {
                StreamKind::Keyring
            } else {
                StreamKind::Project
            },
            seq: read.seq,
            op: read.op,
        };
        for _ in 0..pages {
            // This device pulled the stream up to `until`, so the relay
            // holds at least that much.
            let pull = self
                .fetch_path_page(&route.path, &cursor)?
                .ok_or(SyncError::RelayBehind)?;
            let entries: Vec<&Entry> = pull
                .entries
                .iter()
                .take_while(|entry| entry.seq.get() <= read.until)
                .collect();
            let Some(last) = entries.last() else {
                return Err(SyncError::RelayBehind);
            };
            // These were verified when an earlier version committed them;
            // only their place is checked, as their digest depends on it.
            let mut signers = Vec::with_capacity(entries.len());
            let mut own = Vec::new();
            for entry in &entries {
                place(&entry.envelope, route.owner, stream, route.keyring)?;
                let signed = signer(&entry.envelope, route.owner)?;
                if let Some(op) = ops.get(entry.envelope.op_id.as_bytes()) {
                    own.push(OwnEnvelope {
                        op: *op,
                        device: signed.device,
                        digest: signed.digest,
                        envelope: serde_json::to_string(&entry.envelope)
                            .map_err(|error| SyncError::InvalidResponse(error.to_string()))?,
                    });
                }
                signers.push(signed);
            }
            self.store.record_digest_read_page(
                &read.stream,
                &signers,
                &own,
                last.seq.get(),
                last.envelope.op_id.as_bytes(),
            )?;
            if last.seq.get() >= read.until {
                return Ok(());
            }
            cursor.seq = last.seq.get();
            cursor.op = Some(*last.envelope.op_id.as_bytes());
        }
        Ok(())
    }
}

/// The signing device and `envelope_digest` of an envelope in a stream that
/// `owner`'s account owns, as the relay computes it.
fn signer(envelope: &Envelope, owner: SyncAccountId) -> Result<EnvelopeSigner, SyncError> {
    let digest = envelope
        .digest(owner)
        .map_err(|error| SyncError::RelayFault(error.to_string()))?;
    Ok(EnvelopeSigner {
        device: tracker_core::DeviceId::from_bytes(*envelope.device.as_bytes()),
        digest: *digest.as_bytes(),
    })
}
