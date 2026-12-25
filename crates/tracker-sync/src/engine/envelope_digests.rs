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
use tracker_proto::{Entry, Envelope, EnvelopeHeader, StreamId, SyncAccountId};
use tracker_store::{
    DigestRead, EnvelopeSigner, KeyringEntry, OwnEnvelope, StreamCursor, StreamKind,
};

use super::{Route, SyncEngine, parse_envelope};
use crate::{SyncError, Transport};

/// Where the one-time read of a stream reads it.
struct ReadRoute {
    path: String,
    owner: SyncAccountId,
    /// The project and its route, or `None` for the keyring.
    project: Option<([u8; 16], Route)>,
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
    /// finished, recording signers and digests and applying nothing. Each
    /// envelope is verified as a pull verifies it before anything of its
    /// page is recorded. A stream that does not sync now, as a project
    /// left, is skipped. A stream the relay does not serve as it should, or
    /// whose signer's key cannot be found yet, is returned with its error,
    /// and its read resumes at the next call; the others go on.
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
                Err(error)
                    if error.stops_one_stream()
                        || matches!(
                            error,
                            SyncError::Rejected { .. } | SyncError::InvalidResponse(_)
                        ) =>
                {
                    faults.push((stream, error));
                }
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
                project: None,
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
                project: Some((project, route)),
            }));
        }
        Ok(None)
    }

    fn read_older_pages(
        &mut self,
        read: &DigestRead,
        route: &ReadRoute,
        pages: usize,
    ) -> Result<(), SyncError> {
        let stream = StreamId::from_bytes(read.stream);
        let keyring = route.project.is_none();
        // In an own project stream that is not shared, the ops it applied
        // are found by their wire op IDs, then confirmed by opening the
        // envelope. The store keeps no such envelopes for a shared stream.
        #[cfg(feature = "sharing")]
        let shared = route
            .project
            .as_ref()
            .is_some_and(|(project, _)| self.roster_target(project).is_some());
        #[cfg(not(feature = "sharing"))]
        let shared = false;
        let ops: HashMap<[u8; 32], OpId> = if !keyring && !shared && route.owner == self.account_id
        {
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
            kind: if keyring {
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
            let entries: Vec<Entry> = pull
                .entries
                .into_iter()
                .take_while(|entry| entry.seq.get() <= read.until)
                .collect();
            let Some(last) = entries.last() else {
                return Err(SyncError::RelayBehind);
            };
            if route.owner == self.account_id {
                self.refresh_device_list_for(entries.iter().map(|entry| entry.envelope.device))?;
            }
            // Verified as a pull verifies them, even though an earlier
            // version did: until its signature is checked, an envelope's
            // device is whatever the relay says, and a device removal
            // judges ops by it.
            let mut signers = Vec::with_capacity(entries.len());
            let mut own = Vec::new();
            for entry in &entries {
                let header = self.verify_read(route, stream, &entry.envelope)?;
                let signed = signer(&entry.envelope, route.owner)?;
                if let Some(op) = ops.get(entry.envelope.op_id.as_bytes())
                    && self.holds_op(route, &entry.envelope, &header, *op)?
                    && self.applied_from(stream, *op, signed.device)?
                {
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

    /// Checks an envelope of the one-time read with the key a pull would
    /// use: the device list's or the certified key in the account's own
    /// streams, the roster's signers in a shared one.
    fn verify_read(
        &mut self,
        route: &ReadRoute,
        stream: StreamId,
        envelope: &Envelope,
    ) -> Result<EnvelopeHeader, SyncError> {
        match &route.project {
            None => self.verify_envelope(envelope, stream, true),
            Some((project, project_route)) => {
                self.verify_project_envelope(project, project_route, envelope)
            }
        }
    }

    /// Whether an envelope that opens to `op` is the one this device applied
    /// it from: its `device` is the signer the store recorded then. Whoever
    /// holds a removed device's key could otherwise, with the relay, serve
    /// another device's op signed again with that key, which the removed
    /// device's manifest lacks, and the op would stop counting. The relay
    /// holds one envelope for each op ID, and a pull records the signer of
    /// the one it serves, so another signer up to where this device pulled
    /// means the relay changed the stream. With no recorded signer, as for
    /// an op applied before signers were recorded, nothing is recorded and
    /// the op keeps counting.
    fn applied_from(
        &self,
        stream: StreamId,
        op: OpId,
        device: tracker_core::DeviceId,
    ) -> Result<bool, SyncError> {
        match self.store.op_signer(op)? {
            None => Ok(false),
            Some(recorded) if recorded.device == device => Ok(true),
            Some(recorded) => Err(SyncError::RelayFault(format!(
                "stream {stream} holds change {op} in an envelope of device {device}, not in the envelope of device {} that this device applied it from",
                recorded.device
            ))),
        }
    }

    /// Whether a verified envelope opens to the op `op`, so that it is the
    /// envelope that op came in and not another under its wire op ID.
    fn holds_op(
        &mut self,
        route: &ReadRoute,
        envelope: &Envelope,
        header: &EnvelopeHeader,
        op: OpId,
    ) -> Result<bool, SyncError> {
        let Some((project, project_route)) = &route.project else {
            return Ok(false);
        };
        Ok(
            matches!(self.decode_verified(*project, project_route, envelope, header)?,
                Ok(decoded) if decoded.id == op),
        )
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
