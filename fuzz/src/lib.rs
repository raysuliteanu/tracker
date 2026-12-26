//! Helpers shared by the fuzz targets and the seed writer.

use std::{fmt::Debug, sync::OnceLock};

use serde::{Serialize, de::DeserializeOwned};
use tracker_core::{ActorId, DeviceId, Hlc, Op, OpId, OpKind, ProjectId};
use tracker_crypto::{KemAlgorithm, KemSeed, KeyEpoch, KeyUpdateHeader};
use tracker_proto::from_json;

/// Decodes a wire message strictly. What decodes must encode to JSON that
/// decodes to the same value, or the two sides could disagree on a message.
pub fn decode_round_trip<T>(data: &[u8]) -> Option<T>
where
    T: DeserializeOwned + Serialize + PartialEq + Debug,
{
    let value: T = from_json(data).ok()?;
    let encoded = serde_json::to_vec(&value).expect("a decoded message encodes");
    let again: T = from_json(&encoded).expect("an encoded message decodes");
    assert_eq!(again, value);
    Some(value)
}

/// The kinds a compact op can name, by index; the last is unknown.
const KINDS: [&str; 11] = [
    "project.create",
    "project.set",
    "task.create",
    "task.set",
    "task.label",
    "dep.add",
    "dep.remove",
    "member.set",
    "member.invite",
    "member.remove",
    "future.kind",
];

const HEADER: usize = 11;

/// Reads a sequence of ops in a compact form, so that the fuzzer explores how
/// ops combine rather than how their CBOR header is spelled (the `op` target
/// covers that). Each op is
/// `id[1] device[1] actor[1] wall_ms[2 LE] counter[1] project[1] kind[1]
/// kind_ver[1] body_len[2 LE] body`. IDs, devices, actors and projects come
/// from small sets, so that ops collide as they do in a real log. The device
/// is also the clock's, as for every received op.
pub fn compact_ops(mut data: &[u8]) -> Vec<Op> {
    let mut ops = Vec::new();
    while let Some((header, rest)) = data.split_first_chunk::<HEADER>() {
        let length = usize::from(u16::from_le_bytes([header[9], header[10]])).min(rest.len());
        let (body, rest) = rest.split_at(length);
        data = rest;
        let device = DeviceId::from_bytes([1 + (header[1] & 3); 16]);
        ops.push(Op {
            id: OpId::from_bytes(id_bytes(header[0])),
            device,
            actor: ActorId::from_bytes([1 + (header[2] & 3); 16]),
            hlc: Hlc::new(
                u64::from(u16::from_le_bytes([header[3], header[4]])),
                u32::from(header[5]),
                device,
            ),
            project: ProjectId::from_bytes([1 + (header[6] & 1); 16]),
            kind: OpKind::from(KINDS[usize::from(header[7]) % KINDS.len()].to_owned()),
            kind_ver: u16::from(header[8] % 4),
            body: body.to_vec(),
        });
    }
    ops
}

/// Writes ops in the form [`compact_ops`] reads. Each op must use the IDs that
/// the helpers here make, a wall clock below 65536 ms and a counter below 256.
pub fn write_compact(ops: &[Op]) -> Vec<u8> {
    let mut out = Vec::new();
    for op in ops {
        let small = |bytes: &[u8; 16]| bytes[15];
        let kind = KINDS
            .iter()
            .position(|kind| *kind == op.kind.as_str())
            .expect("a kind the compact form names");
        let wall = u16::try_from(op.hlc.wall_ms()).expect("a wall clock below 65536 ms");
        let counter = u8::try_from(op.hlc.counter()).expect("a counter below 256");
        let length = u16::try_from(op.body.len()).expect("a body below 64 KiB");
        out.push(small(op.id.as_bytes()));
        out.push(small(op.device.as_bytes()) - 1);
        out.push(small(op.actor.as_bytes()) - 1);
        out.extend_from_slice(&wall.to_le_bytes());
        out.push(counter);
        out.push(small(op.project.as_bytes()) - 1);
        out.push(u8::try_from(kind).expect("few kinds"));
        out.push(u8::try_from(op.kind_ver).expect("a small version"));
        out.extend_from_slice(&length.to_le_bytes());
        out.extend_from_slice(&op.body);
    }
    out
}

/// The project that the `key_update` target opens updates for.
pub const KEY_UPDATE_PROJECT: [u8; 16] = [10; 16];

/// The fixed account seed that the `key_update` target opens updates with.
pub fn key_update_seed() -> &'static KemSeed {
    static SEED: OnceLock<KemSeed> = OnceLock::new();
    SEED.get_or_init(|| {
        let alg = KemAlgorithm::from_tag(1).expect("X-Wing is algorithm 01");
        KemSeed::from_bytes(alg, &vec![4; alg.seed_len()]).expect("a seed's length")
    })
}

/// The header of a key update of `epoch` to [`key_update_seed`].
pub fn key_update_header(epoch: KeyEpoch) -> KeyUpdateHeader {
    static KEM_KEY: OnceLock<[u8; 32]> = OnceLock::new();
    let seed = key_update_seed();
    KeyUpdateHeader {
        sender_account: [5; 32],
        recipient_account: [6; 32],
        project_stream: [7; 32],
        update_id: [8; 32],
        alg: seed.alg().tag(),
        kem_key: *KEM_KEY.get_or_init(|| seed.public_key().hash()),
        device: [9; 16],
        epoch,
    }
}

/// The op ID that compact byte `id` names.
pub fn id_bytes(id: u8) -> [u8; 16] {
    let mut bytes = [0; 16];
    bytes[15] = id;
    bytes
}
