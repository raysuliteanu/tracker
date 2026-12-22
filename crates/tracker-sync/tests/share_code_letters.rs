#![allow(clippy::expect_used)]

//! Core matches people by a prefix of their share code without depending on
//! `tracker-proto`, so it writes the code's letters itself; they must be the
//! ones the share code starts with.

use tracker_proto::ShareCode;

#[test]
fn core_letters_start_every_share_code() {
    for seed in [0u8, 1, 7, 128, 255] {
        let bytes: [u8; 32] = std::array::from_fn(|index| {
            seed.wrapping_mul(31)
                .wrapping_add((index as u8).wrapping_mul(17))
        });
        let core = tracker_core::SyncAccountId::from_bytes(bytes);
        let code = ShareCode::from(tracker_proto::SyncAccountId::from_bytes(bytes)).to_string();
        let letters: String = code
            .strip_prefix("tracker-share-1-")
            .expect("share code prefix")
            .chars()
            .filter(|character| *character != '-')
            .collect();
        assert_eq!(core.share_code_letters().len(), 51);
        assert!(
            letters.starts_with(&core.share_code_letters()),
            "{code} does not start with {}",
            core.share_code_letters()
        );
    }
}
