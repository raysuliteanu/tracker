//! Relay responses a client reads: strict JSON decoding, whose result must
//! encode to JSON that decodes to the same value, then the records and
//! hashes the client computes on them. The `envelope` and `sharing` targets
//! check the frames of pulls, rosters and mailboxes.

#![no_main]

use libfuzzer_sys::fuzz_target;
use tracker_fuzz::decode_round_trip;
use tracker_proto::{
    Account, ChallengeResponse, CutPage, Device, DeviceList, DeviceListEntry, DeviceListPull,
    DigestPage, Error, Info, KeyBundle, KeyUpdates, Mailbox, Pull, PushResult, RosterEntry,
    RosterPull, Session, StreamList, SyncAccountId, device_certificate_frame,
};

fuzz_target!(|data: &[u8]| {
    let _ = decode_round_trip::<ChallengeResponse>(data);
    let _ = decode_round_trip::<Account>(data);
    let _ = decode_round_trip::<Session>(data);
    let _ = decode_round_trip::<Info>(data);
    let _ = decode_round_trip::<Error>(data);
    let _ = decode_round_trip::<StreamList>(data);
    let _ = decode_round_trip::<CutPage>(data);
    let _ = decode_round_trip::<DigestPage>(data);
    let _ = decode_round_trip::<Pull>(data);
    let _ = decode_round_trip::<PushResult>(data);
    let _ = decode_round_trip::<KeyBundle>(data);
    let _ = decode_round_trip::<RosterPull>(data);
    let _ = decode_round_trip::<Mailbox>(data);
    let devices = decode_round_trip::<Device>(data).into_iter().chain(
        decode_round_trip::<DeviceList>(data)
            .into_iter()
            .flat_map(|list| list.devices),
    );
    for device in devices {
        let account = SyncAccountId::from_bytes([1; 32]);
        let _ = device_certificate_frame(account, device.device_id, device.device_key);
    }
    if let Some(entry) = decode_round_trip::<RosterEntry>(data) {
        let _ = entry.signature_frame();
        let _ = entry.chain_hash();
        if let Ok(record) = entry.record() {
            assert_eq!(record.encode(), entry.record);
        }
    }
    let entries = decode_round_trip::<DeviceListEntry>(data)
        .into_iter()
        .chain(
            decode_round_trip::<DeviceListPull>(data)
                .into_iter()
                .flat_map(|pull| pull.entries),
        );
    for entry in entries {
        let _ = entry.signature_frame();
        let _ = entry.chain_hash();
        if let Ok(record) = entry.record() {
            let _ = record.signer();
            assert_eq!(record.encode(), entry.record);
        }
    }
    if let Some(updates) = decode_round_trip::<KeyUpdates>(data) {
        for update in updates.updates {
            if let Ok(header) = update.header() {
                let _ = header.aad(&update.kem_ct);
                let _ = header.signature_frame(&update.kem_ct, &update.ciphertext);
            }
        }
    }
});
