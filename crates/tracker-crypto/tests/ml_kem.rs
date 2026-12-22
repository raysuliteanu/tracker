//! NIST's ML-KEM-768 known-answer vectors, run against the `ml-kem` crate that
//! X-Wing uses (docs/sync-encryption.md, "Key encapsulation"). The vectors are
//! a subset of NIST's ACVP files; `tests/vectors/ml-kem-768-nist-acvp.json`
//! names its source.

#![allow(clippy::expect_used)]

use ml_kem::{
    Decapsulate, KeyExport, MlKem768, Seed,
    ml_kem_768::{DecapsulationKey, EncapsulationKey},
};
use serde_json::Value;

fn vectors() -> Value {
    serde_json::from_str(include_str!("vectors/ml-kem-768-nist-acvp.json"))
        .expect("the vectors should be JSON")
}

fn unhex(value: &Value) -> Vec<u8> {
    let text = value.as_str().expect("a hex field");
    (0..text.len())
        .step_by(2)
        .map(|at| u8::from_str_radix(&text[at..at + 2], 16).expect("hex"))
        .collect()
}

fn tests<'a>(vectors: &'a Value, name: &str) -> &'a Vec<Value> {
    vectors[name].as_array().expect("a list of tests")
}

#[test]
fn key_generation_matches_the_nist_vectors() {
    let vectors = vectors();
    let tests = tests(&vectors, "keyGen");
    assert_eq!(tests.len(), 5);
    for test in tests {
        let seed: Seed = [unhex(&test["d"]), unhex(&test["z"])]
            .concat()
            .as_slice()
            .try_into()
            .expect("d || z is a 64-byte seed");
        let key = DecapsulationKey::from_seed(seed);

        assert_eq!(
            key.encapsulation_key().to_bytes().as_slice(),
            unhex(&test["ek"]),
            "ek of test {}",
            test["tcId"]
        );
        #[allow(deprecated)]
        let expanded = ml_kem::ExpandedKeyEncoding::to_expanded_bytes(&key);
        assert_eq!(
            expanded.as_slice(),
            unhex(&test["dk"]),
            "dk of test {}",
            test["tcId"]
        );
    }
}

#[test]
fn encapsulation_matches_the_nist_vectors() {
    let vectors = vectors();
    let tests = tests(&vectors, "encapsulation");
    assert_eq!(tests.len(), 5);
    for test in tests {
        let key = EncapsulationKey::new(
            unhex(&test["ek"])
                .as_slice()
                .try_into()
                .expect("a 1184-byte key"),
        )
        .expect("the vector key passes the key checks");
        let m = unhex(&test["m"]).as_slice().try_into().expect("32 bytes");

        let (ciphertext, shared) = key.encapsulate_deterministic(&m);

        assert_eq!(
            ciphertext.as_slice(),
            unhex(&test["c"]),
            "c of test {}",
            test["tcId"]
        );
        assert_eq!(
            shared.as_slice(),
            unhex(&test["k"]),
            "k of test {}",
            test["tcId"]
        );
    }
}

#[test]
fn decapsulation_matches_the_nist_vectors_including_modified_ciphertexts() {
    let vectors = vectors();
    let group = &vectors["decapsulation"];
    #[allow(deprecated)]
    let key = <DecapsulationKey as ml_kem::ExpandedKeyEncoding>::from_expanded_bytes(
        unhex(&group["dk"])
            .as_slice()
            .try_into()
            .expect("a 2400-byte expanded key"),
    )
    .expect("the vector key passes the key checks");
    let tests = tests(group, "tests");
    assert_eq!(tests.len(), 10);
    assert!(
        tests
            .iter()
            .any(|test| test["reason"] == "modify ciphertext"),
        "the subset should include implicit rejection"
    );
    for test in tests {
        let ciphertext: ml_kem::Ciphertext<MlKem768> = unhex(&test["c"])
            .as_slice()
            .try_into()
            .expect("a 1088-byte ciphertext");

        assert_eq!(
            key.decapsulate(&ciphertext).as_slice(),
            unhex(&test["k"]),
            "k of test {} ({})",
            test["tcId"],
            test["reason"]
        );
    }
}
