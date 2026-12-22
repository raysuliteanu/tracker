//! Invitations: the sealed message in which an owner gives an invitee a
//! project's keys, and the mailbox that holds them. See "Invitation" in
//! `docs/sync-encryption.md`.

use serde::{Deserialize, Serialize};

use crate::{
    Ciphertext, DeviceId, InvitationId, InvitationSignature, KemAlg, KemCiphertext, StreamId,
    SyncAccountId, UnsupportedVersion, VERSION,
    message::{json_objects, nullable},
};

/// One sealed invitation. Get the signed fields through
/// [`Invitation::header`], which checks `v`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(remote = "Self", deny_unknown_fields)]
pub struct Invitation {
    pub v: u32,
    pub id: InvitationId,
    /// The sending account, which owns the project.
    pub from: SyncAccountId,
    /// The invited account.
    pub to: SyncAccountId,
    /// The project stream.
    pub stream: StreamId,
    pub alg: KemAlg,
    /// The sender's device that signs the invitation.
    pub device: DeviceId,
    pub kem_ct: KemCiphertext,
    pub ciphertext: Ciphertext,
    pub sig: InvitationSignature,
}

fn check_invitation(invitation: &Invitation) -> Result<(), &'static str> {
    if invitation
        .alg
        .ciphertext_length()
        .is_some_and(|length| length != invitation.kem_ct.as_bytes().len())
    {
        return Err("kem_ct has the wrong length for its alg");
    }
    Ok(())
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(remote = "Self")]
pub struct Mailbox {
    pub invitations: Vec<Invitation>,
    #[serde(deserialize_with = "nullable")]
    pub next_after: Option<InvitationId>,
}

json_objects! {
    Invitation(check_invitation),
    Mailbox,
}

/// The fields that bind an invitation to its sender, recipient and project.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct InvitationHeader {
    pub sender: SyncAccountId,
    pub recipient: SyncAccountId,
    pub stream: StreamId,
    pub id: InvitationId,
    pub alg: KemAlg,
    /// The sender's device that signs the invitation.
    pub device: DeviceId,
}

impl InvitationHeader {
    /// The HKDF-Expand info that derives the invitation key.
    pub fn key_info(&self) -> Vec<u8> {
        self.frame(b"tracker/v1/invite-aead", &[])
    }

    /// The associated data for sealing and opening the ciphertext.
    pub fn aad(&self, kem_ct: &KemCiphertext) -> Vec<u8> {
        self.frame(b"tracker/v1/invite-aad", kem_ct.as_bytes())
    }

    /// The bytes that the sender's device signs.
    pub fn signature_frame(&self, kem_ct: &KemCiphertext, ciphertext: &Ciphertext) -> Vec<u8> {
        let kem_ct = kem_ct.as_bytes();
        // A key encapsulation is at most 4096 bytes, so its length fits.
        let kem_ct_length = kem_ct.len() as u16;
        self.frame(
            b"tracker/v1/invite-sig",
            &[&kem_ct_length.to_be_bytes(), kem_ct, ciphertext.as_bytes()].concat(),
        )
    }

    fn frame(&self, label: &[u8], suffix: &[u8]) -> Vec<u8> {
        [
            label,
            self.sender.as_bytes(),
            self.recipient.as_bytes(),
            self.stream.as_bytes(),
            self.id.as_bytes(),
            &[self.alg.get()],
            self.device.as_bytes(),
            suffix,
        ]
        .concat()
    }
}

impl Invitation {
    /// Returns the header to verify and open this invitation with. This is the
    /// only way to get one from an invitation, so an unknown version cannot be
    /// used by mistake.
    pub fn header(&self) -> Result<InvitationHeader, UnsupportedVersion> {
        if self.v != VERSION {
            return Err(UnsupportedVersion(self.v));
        }
        Ok(InvitationHeader {
            sender: self.from,
            recipient: self.to,
            stream: self.stream,
            id: self.id,
            alg: self.alg,
            device: self.device,
        })
    }
}
