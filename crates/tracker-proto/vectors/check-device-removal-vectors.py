#!/usr/bin/env python3
# Checks the device removal vectors in frames.json (device list records 01 to 04
# and their entries, the device manifest, the device cut manifest, and roster
# record 05 with its entry). Written from docs/sync-encryption.md ("Removing a
# device") independently of the Rust encoders. Standard library only. Run from
# the repository root:
#   python3 -I crates/tracker-proto/vectors/check-device-removal-vectors.py \
#     crates/tracker-proto/vectors/frames.json
import json, sys, hashlib

doc = json.load(open(sys.argv[1]))
inp, frames = doc["inputs"], doc["frames"]
b = lambda k: bytes.fromhex(inp[k])
u32 = lambda n: n.to_bytes(4, "big")
u64 = lambda n: n.to_bytes(8, "big")
sha = lambda x: hashlib.sha256(x).digest()

account = b("sync_account_id")
assert sha(b("account_key")) == account, "the account key names the account"
stream = b("stream")
# The account's first device, which created the list, and the device that is
# retired and then removed: the device of the vector envelope.
first_device, first_key = b("other_device_id"), b("other_device_key")
device, device_key = b("device_id"), b("device_key")
time = inp["device_list_time"]


def entry(index, prev, record):
    assert len(record) <= 256
    return (b"tracker/v1/device-list-entry" + account + u64(index) + prev
            + len(record).to_bytes(2, "big") + record)


def manifest(digests):
    digests = sorted(digests)
    assert len(set(digests)) == len(digests), "manifest has a repeat"
    return len(digests), b"".join(digests)


def device_manifest_hash(digests):
    count, body = manifest(digests)
    return sha(b"tracker/v1/device-manifest" + account + device + u64(count) + body)


def device_cut_manifest_hash(digests):
    count, body = manifest(digests)
    return sha(b"tracker/v1/device-cut-manifest" + account + stream + account
               + device + u64(count) + body)


# The envelope digest is checked by check-removal-vectors.py.
digests = [bytes.fromhex(frames["envelope_digest"]), b("other_envelope_digest")]
count, device_manifest = manifest(digests)
assert count == inp["device_manifest_count"]

add_first = b"\x01" + first_device + first_key + u64(time)
add_device = b"\x01" + device + device_key + u64(time + 1)
retire = b"\x03" + device + u64(time + 2)
remove = b"\x02" + device + u64(time + 3) + u64(count) + device_manifest_hash(digests)
generation = b"\x04" + u32(inp["generation"]) + b("key_check") + u64(time + 4)

computed = {
    "device_list_add_first_record": add_first,
    "device_list_add_record": add_device,
    "device_list_retire_record": retire,
    "device_list_remove_record": remove,
    "device_list_generation_record": generation,
    "device_manifest": device_manifest,
    "device_manifest_hash": device_manifest_hash(digests),
    "empty_device_manifest_hash": device_manifest_hash([]),
    "device_cut_manifest_hash": device_cut_manifest_hash(digests),
    "empty_device_cut_manifest_hash": device_cut_manifest_hash([]),
}

prev = bytes(32)
for index, (name, record, sig) in enumerate([
    ("add_first", add_first, "device_list_add_first_sig"),
    ("add", add_device, "device_list_add_sig"),
    ("retire", retire, "device_list_retire_sig"),
    ("remove", remove, "device_list_remove_sig"),
    ("generation", generation, "device_list_generation_sig"),
], start=1):
    frame = entry(index, prev, record)
    prev = sha(frame + b(sig))
    computed[f"device_list_entry_{name}"] = frame
    computed[f"device_list_entry_{name}_hash"] = prev

# Roster record 05 follows the vector roster's cut (entry 4), signed by the
# owner's device as roster entries are.
device_cut = b"\x05" + account + device + u64(count) + device_cut_manifest_hash(digests)
prev5 = sha(bytes.fromhex(frames["roster_entry_cut"]) + b("cut_entry_sig"))
roster_entry_device_cut = (b"tracker/v1/roster-entry" + account + stream + u64(5) + prev5
                           + device + len(device_cut).to_bytes(2, "big") + device_cut)
computed["roster_device_cut_record"] = device_cut
computed["roster_entry_device_cut"] = roster_entry_device_cut
computed["roster_entry_device_cut_hash"] = sha(roster_entry_device_cut + b("device_cut_entry_sig"))

bad = 0
for name, value in computed.items():
    want = frames.get(name)
    if value.hex() == want:
        print(f"ok {name}")
    else:
        bad += 1
        print(f"MISMATCH {name}: spec={value.hex()} json={want}")
sys.exit(1 if bad else 0)
