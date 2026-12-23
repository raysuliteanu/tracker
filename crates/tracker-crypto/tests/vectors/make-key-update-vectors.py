#!/usr/bin/env python3
# Writes key-update.json, independently of tracker-crypto. Run from the repository root:
#   uv run --no-project --with pynacl --with cryptography python -I \
#     crates/tracker-crypto/tests/vectors/make-key-update-vectors.py \
#     crates/tracker-crypto/tests/vectors/xwing-draft-06.json \
#     crates/tracker-proto/vectors/frames.json \
#     > crates/tracker-crypto/tests/vectors/key-update.json
import json, sys, hashlib
from cryptography.hazmat.primitives.kdf.hkdf import HKDFExpand
from cryptography.hazmat.primitives import hashes, hmac
from nacl.bindings import crypto_aead_xchacha20poly1305_ietf_encrypt as xenc
from nacl.signing import SigningKey

xw = json.load(open(sys.argv[1]))["vectors"]
frames = json.load(open(sys.argv[2]))

def extract(salt, ikm):
    h = hmac.HMAC(salt, hashes.SHA256()); h.update(ikm); return h.finalize()

def build(xv, sender, recipient, stream, update_id, device, device_seed, project_id, epoch, content_key, nonce):
    alg = 1
    kem_key = hashlib.sha256(bytes.fromhex(xv["pk"])).digest()
    header = (sender + recipient + stream + update_id + bytes([alg]) + kem_key + device
              + epoch.to_bytes(4, "big"))
    pt = b"\x01" + project_id + epoch.to_bytes(4, "big") + content_key
    kem_ct = bytes.fromhex(xv["ct"]); ss = bytes.fromhex(xv["ss"])
    prk = extract(b"tracker/v1/key-update", ss)
    key = HKDFExpand(hashes.SHA256(), 32, b"tracker/v1/key-update-aead" + header).derive(prk)
    aad = b"tracker/v1/key-update-aad" + header + kem_ct
    ct = nonce + xenc(pt, aad, nonce, key)
    frame = b"tracker/v1/key-update-sig" + header + len(kem_ct).to_bytes(2, "big") + kem_ct + ct
    sig = SigningKey(device_seed).sign(frame).signature
    h = lambda b: b.hex()
    return {
        "kem_seed": xv["seed"], "kem_public": xv["pk"], "eseed": xv["eseed"],
        "sender_account": h(sender), "recipient_account": h(recipient),
        "project_stream": h(stream), "update_id": h(update_id), "alg": alg,
        "kem_key": h(kem_key), "device": h(device), "epoch": epoch,
        "header": h(header), "project_id": h(project_id), "content_key": h(content_key),
        "plaintext": h(pt), "nonce": h(nonce), "kem_ct": h(kem_ct),
        "update_key": h(key), "ciphertext": h(ct), "device_seed": h(device_seed),
        "signature_frame": h(frame), "sig": h(sig),
    }

b = lambda n, v: bytes([v]) * n
vectors = [
    build(xw[0], b(32,0xa1), b(32,0xa2), b(32,0xa3), b(32,0xa4), b(16,0xa5), b(32,0xa6),
          b(16,0xa7), 2, b(32,0xb2), bytes(range(0x30, 0x48))),
    build(xw[1], bytes(range(32)), bytes(range(32,64)), bytes(range(64,96)), bytes(range(96,128)),
          bytes(range(128,144)), bytes(range(144,176)), bytes(range(176,192)), 0x01020305,
          bytes(range(192,224)), bytes(range(0xe0, 0xf8))),
]
i, f = frames["inputs"], frames["frames"]
proto = {
    "source": "crates/tracker-proto/vectors/frames.json: the inputs and the key update frames, copied so that this crate need not depend on tracker-proto",
    "sender_account": i["sync_account_id"], "recipient_account": i["member_account"],
    "project_stream": i["stream"], "update_id": i["update_id"], "alg": 1,
    "kem_public": i["kem_public"], "device": i["device_id"], "epoch": i["new_epoch"],
    "kem_ct": i["kem_ct"], "ciphertext": i["ciphertext"], "kem_key": f["kem_key"],
    "key_update_key_info": f["key_update_key_info"], "key_update_aad": f["key_update_aad"],
    "key_update_signature": f["key_update_signature"],
}
print(json.dumps({
    "source": "Computed independently of this crate in Python, with HKDF from pyca/cryptography and XChaCha20-Poly1305 and Ed25519 from PyNaCl (libsodium), following docs/sync-encryption.md, \"Key updates\". kem_seed, kem_public, eseed, kem_ct and the shared secret are vectors 1 and 2 of xwing-draft-06.json. kem_key is SHA256(kem_public). A sealer draws eseed (64 bytes) and then the nonce (24 bytes) from its random source. update_key is the derived AEAD key, given for debugging.",
    "vectors": vectors,
    "tracker_proto_frames": proto,
}, indent=2, ensure_ascii=False))
