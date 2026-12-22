#!/usr/bin/env python3
# Writes invitation.json, independently of tracker-crypto. Run from the repository root:
#   uv run --no-project --with pynacl --with cryptography python -I \
#     crates/tracker-crypto/tests/vectors/make-invitation-vectors.py \
#     crates/tracker-crypto/tests/vectors/xwing-draft-06.json \
#     crates/tracker-proto/vectors/frames.json \
#     > crates/tracker-crypto/tests/vectors/invitation.json
import json, sys, hashlib
from cryptography.hazmat.primitives.kdf.hkdf import HKDFExpand
from cryptography.hazmat.primitives import hashes, hmac
from nacl.bindings import crypto_aead_xchacha20poly1305_ietf_encrypt as xenc
from nacl.signing import SigningKey

xw = json.load(open(sys.argv[1]))["vectors"]
frames = json.load(open(sys.argv[2]))

def extract(salt, ikm):
    h = hmac.HMAC(salt, hashes.SHA256()); h.update(ikm); return h.finalize()

def build(xv, sender, recipient, stream, invite_id, device, device_seed, project_id, op_id_key, keys, pname, oname, nonce):
    alg = 1
    header = sender + recipient + stream + invite_id + bytes([alg]) + device
    pt = b"\x01" + project_id + op_id_key + len(keys).to_bytes(2, "big")
    for i, k in enumerate(keys, 1):
        pt += i.to_bytes(4, "big") + k
    for n in (pname, oname):
        b = n.encode(); pt += len(b).to_bytes(2, "big") + b
    kem_ct = bytes.fromhex(xv["ct"]); ss = bytes.fromhex(xv["ss"])
    prk = extract(b"tracker/v1/invite", ss)
    key = HKDFExpand(hashes.SHA256(), 32, b"tracker/v1/invite-aead" + header).derive(prk)
    aad = b"tracker/v1/invite-aad" + header + kem_ct
    ct = nonce + xenc(pt, aad, nonce, key)
    frame = b"tracker/v1/invite-sig" + header + len(kem_ct).to_bytes(2, "big") + kem_ct + ct
    sig = SigningKey(device_seed).sign(frame).signature
    h = lambda b: b.hex()
    return {
        "kem_seed": xv["seed"], "kem_public": xv["pk"], "eseed": xv["eseed"],
        "sender_account": h(sender), "recipient_account": h(recipient),
        "project_stream": h(stream), "invite_id": h(invite_id), "alg": alg, "device": h(device),
        "header": h(header), "project_id": h(project_id), "project_op_id_key": h(op_id_key),
        "content_keys": [h(k) for k in keys], "project_name": pname, "owner_name": oname,
        "plaintext": h(pt), "nonce": h(nonce), "kem_ct": h(kem_ct),
        "invite_key": h(key), "ciphertext": h(ct), "device_seed": h(device_seed),
        "signature_frame": h(frame), "sig": h(sig),
    }

b = lambda n, v: bytes([v]) * n
vectors = [
    build(xw[0], b(32,0xa1), b(32,0xa2), b(32,0xa3), b(32,0xa4), b(16,0xa5), b(32,0xa6),
          b(16,0xa7), b(32,0xa8), [b(32,0xb1)], "Garden", "Ray", bytes(range(0x30, 0x48))),
    build(xw[1], bytes(range(32)), bytes(range(32,64)), bytes(range(64,96)), bytes(range(96,128)),
          bytes(range(128,144)), bytes(range(144,176)), bytes(range(176,192)), bytes(range(192,224)),
          [b(32,0xc1), b(32,0xc2), b(32,0xc3)], "Jardín 🌱 – 花园", "Zoë", bytes(range(0xe0, 0xf8))),
]
i, f = frames["inputs"], frames["frames"]
proto = {
    "source": "crates/tracker-proto/vectors/frames.json of TRK-206: the inputs and the invitation frames, copied so that this crate need not depend on tracker-proto",
    "sender_account": i["sync_account_id"], "recipient_account": i["member_account"],
    "project_stream": i["stream"], "invite_id": i["invite_id"], "alg": 1, "device": i["device_id"],
    "kem_ct": i["kem_ct"], "ciphertext": i["ciphertext"],
    "invitation_key_info": f["invitation_key_info"], "invitation_aad": f["invitation_aad"],
    "invitation_signature": f["invitation_signature"],
}
print(json.dumps({
    "source": "Computed independently of this crate in Python, with HKDF from pyca/cryptography and XChaCha20-Poly1305 and Ed25519 from PyNaCl (libsodium), following docs/sync-encryption.md, \"Invitation\". kem_seed, kem_public, eseed, kem_ct and the shared secret are vectors 1 and 2 of xwing-draft-06.json. A sealer draws eseed (64 bytes) and then the nonce (24 bytes) from its random source. invite_key is the derived AEAD key, given for debugging.",
    "vectors": vectors,
    "tracker_proto_frames": proto,
}, indent=2, ensure_ascii=False))
