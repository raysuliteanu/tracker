#!/usr/bin/env python3
# Checks the removal vectors in frames.json (envelope digest, cut manifest, roster
# records 03 and 04 and their entries). Written from docs/sync-encryption.md
# ("Envelope and record types", "Roster", "Removing a member") independently of
# the Rust encoders. Standard library only. Run from the repository root:
#   python3 -I crates/tracker-proto/vectors/check-removal-vectors.py \
#     crates/tracker-proto/vectors/frames.json
import json, sys, hashlib

doc = json.load(open(sys.argv[1]))
inp, frames = doc["inputs"], doc["frames"]
b = lambda k: bytes.fromhex(inp[k])
u32 = lambda n: n.to_bytes(4, "big")
u64 = lambda n: n.to_bytes(8, "big")
sha = lambda x: hashlib.sha256(x).digest()

owner = b("sync_account_id")
stream = b("stream")
device = b("device_id")
epoch = inp["roster_epoch"]
new_epoch = inp["new_epoch"]

# Envelope: header = sync_account_id || stream || op_id || key_epoch_be[4] || device.
header = owner + stream + b("op_id") + u32(inp["key_epoch"]) + device
ct = b("ciphertext")
env_digest = sha(b"tracker/v1/envelope-digest" + header + u32(len(ct)) + ct + b("envelope_sig"))

def manifest_hash(digests):
    digests = sorted(digests)
    assert len(set(digests)) == len(digests), "manifest has a repeat"
    manifest = b"".join(digests)
    return sha(b"tracker/v1/cut-manifest" + owner + stream + u32(epoch)
               + u64(len(digests)) + manifest), manifest

digests = [b("other_envelope_digest"), env_digest]
assert len(digests) == inp["cut_count"]
cut_hash, manifest = manifest_hash(digests)
empty_hash, _ = manifest_hash([])

remove_record = b"\x03" + b("member_account") + u32(new_epoch)
# A 04 names the roster epoch - 1; after the 03 the roster epoch is new_epoch.
cut_record = b"\x04" + u32(new_epoch - 1) + u64(len(digests)) + cut_hash

def entry(index, prev, record):
    assert len(record) <= 256
    return (b"tracker/v1/roster-entry" + owner + stream + u64(index) + prev + device
            + len(record).to_bytes(2, "big") + record)

# Entries 1 and 2 (owner, member) precede the removal; chain from entry 2's frame.
prev3 = sha(bytes.fromhex(frames["roster_entry_member"]) + b("member_entry_sig"))
entry_remove = entry(3, prev3, remove_record)
entry_remove_hash = sha(entry_remove + b("remove_entry_sig"))
entry_cut = entry(4, entry_remove_hash, cut_record)
entry_cut_hash = sha(entry_cut + b("cut_entry_sig"))

computed = {
    "envelope_digest": env_digest,
    "cut_manifest": manifest,
    "cut_manifest_hash": cut_hash,
    "empty_cut_manifest_hash": empty_hash,
    "roster_remove_record": remove_record,
    "roster_cut_record": cut_record,
    "roster_entry_remove": entry_remove,
    "roster_entry_remove_hash": entry_remove_hash,
    "roster_entry_cut": entry_cut,
    "roster_entry_cut_hash": entry_cut_hash,
}

bad = 0
for name, value in computed.items():
    want = frames[name]
    if value.hex() == want:
        print(f"ok {name}")
    else:
        bad += 1
        print(f"MISMATCH {name}: spec={value.hex()} json={want}")
sys.exit(1 if bad else 0)
