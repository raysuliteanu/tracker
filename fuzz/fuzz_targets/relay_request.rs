//! Request bodies the relay reads from any client: strict JSON decoding, whose
//! result must encode to JSON that decodes to the same value, then the
//! records, frames and hashes the relay computes on them.

#![no_main]

use libfuzzer_sys::fuzz_target;
use tracker_fuzz::decode_round_trip;
use tracker_proto::{
    ChallengeRequest, CreateAccount, CutManifest, DeviceCutManifest, DeviceListPush,
    DeviceManifest, DeviceRecord, Invitation, JoinDevice, KeyBundle, KeyUpdate, Push, RosterPush,
    SessionRequest, SyncAccountId, device_certificate_frame,
};

fuzz_target!(|data: &[u8]| {
    let account = SyncAccountId::from_bytes([1; 32]);
    if let Some(request) = decode_round_trip::<ChallengeRequest>(data) {
        let _ = device_certificate_frame(request.account_id, request.device_id, request.device_key);
    }
    let _ = decode_round_trip::<CreateAccount>(data);
    let _ = decode_round_trip::<JoinDevice>(data);
    let _ = decode_round_trip::<SessionRequest>(data);
    if let Some(push) = decode_round_trip::<Push>(data) {
        for envelope in push.envelopes {
            if let Ok(header) = envelope.header(account) {
                let _ = header.aad();
                let _ = header.signature_frame(&envelope.ciphertext);
                let _ = header.digest(&envelope.ciphertext, &envelope.sig);
            }
        }
    }
    if let Some(bundle) = decode_round_trip::<KeyBundle>(data) {
        let _ = bundle.signature_frame();
        assert!(bundle.extends(&bundle), "a bundle extends itself");
    }
    if let Some(record) = decode_round_trip::<DeviceRecord>(data) {
        let device = record.device;
        let _ = device_certificate_frame(account, device.device_id, device.device_key);
    }
    if let Some(push) = decode_round_trip::<RosterPush>(data) {
        let _ = push.entry.signature_frame();
        let _ = push.entry.chain_hash();
        if let Ok(record) = push.entry.record() {
            assert_eq!(record.encode(), push.entry.record);
        }
    }
    if let Some(invitation) = decode_round_trip::<Invitation>(data)
        && let Ok(header) = invitation.header()
    {
        let _ = header.aad(&invitation.kem_ct);
        let _ = header.signature_frame(&invitation.kem_ct, &invitation.ciphertext);
    }
    if let Some(manifest) = decode_round_trip::<CutManifest>(data) {
        let _ = manifest.hash();
    }
    if let Some(manifest) = decode_round_trip::<DeviceManifest>(data) {
        let _ = manifest.hash();
    }
    if let Some(manifest) = decode_round_trip::<DeviceCutManifest>(data) {
        let _ = manifest.hash();
    }
    if let Some(update) = decode_round_trip::<KeyUpdate>(data)
        && let Ok(header) = update.header()
    {
        let _ = header.aad(&update.kem_ct);
        let _ = header.signature_frame(&update.kem_ct, &update.ciphertext);
    }
    if let Some(push) = decode_round_trip::<DeviceListPush>(data) {
        let _ = push.entry.signature_frame();
        let _ = push.entry.chain_hash();
        if let Ok(record) = push.entry.record() {
            let _ = record.signer();
            assert_eq!(record.encode(), push.entry.record);
        }
    }
});
