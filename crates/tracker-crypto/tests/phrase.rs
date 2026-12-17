#![allow(clippy::expect_used)]

use proptest::prelude::*;
use tracker_crypto::{EntropyError, PhraseError, RecoveryPhrase, SecureRandom};

/// Returns the same bytes on every call.
struct Fixed([u8; 32]);

impl SecureRandom for Fixed {
    fn fill(&mut self, destination: &mut [u8]) -> Result<(), EntropyError> {
        destination.copy_from_slice(&self.0[..destination.len()]);
        Ok(())
    }
}

struct Failing;

impl SecureRandom for Failing {
    fn fill(&mut self, _: &mut [u8]) -> Result<(), EntropyError> {
        Err(EntropyError)
    }
}

fn phrase_for(entropy: [u8; 32]) -> String {
    RecoveryPhrase::generate(&mut Fixed(entropy))
        .expect("fixed source should not fail")
        .reveal()
        .to_string()
}

fn words(phrase: &str) -> Vec<&str> {
    phrase.split(' ').collect()
}

fn parse_error(text: &str) -> PhraseError {
    RecoveryPhrase::parse(text).expect_err("phrase should be rejected")
}

fn zeros() -> String {
    format!("tracker-v1 {}art", "abandon ".repeat(23))
}

#[test]
fn phrases_match_the_bip39_vectors() {
    // The specification's vector, then 256-bit vectors from the Trezor BIP-39 set.
    assert_eq!(phrase_for([0; 32]), zeros());
    assert_eq!(
        phrase_for([0x7f; 32]),
        format!(
            "tracker-v1 {}legal winner thank year wave sausage worth title",
            "legal winner thank year wave sausage worth useful ".repeat(2)
        )
    );
    assert_eq!(
        phrase_for([0x80; 32]),
        format!(
            "tracker-v1 {}letter advice cage absurd amount doctor acoustic bless",
            "letter advice cage absurd amount doctor acoustic avoid ".repeat(2)
        )
    );
    assert_eq!(
        phrase_for([0xff; 32]),
        format!("tracker-v1 {}vote", "zoo ".repeat(23))
    );
}

#[test]
fn generation_fails_when_the_random_source_fails() {
    assert!(matches!(
        RecoveryPhrase::generate(&mut Failing),
        Err(EntropyError)
    ));
}

proptest! {
    #[test]
    fn a_phrase_parses_back_to_the_same_entropy(entropy in any::<[u8; 32]>()) {
        let text = phrase_for(entropy);
        let parsed = RecoveryPhrase::parse(&text).expect("generated phrase should parse");
        prop_assert_eq!(parsed.reveal().as_str().to_owned(), text);
    }
}

#[test]
fn extra_ascii_whitespace_is_accepted() {
    let spaced = format!("\n\t {}  \r\n", zeros().replace(' ', " \t "));

    let parsed = RecoveryPhrase::parse(&spaced).expect("spacing should not matter");

    assert_eq!(parsed.reveal().as_str(), zeros());
}

#[test]
fn the_prefix_must_be_exact() {
    let rest = zeros().replacen("tracker-v1 ", "", 1);
    for prefix in [
        "",
        "Tracker-v1 ",
        "TRACKER-V1 ",
        "tracker-v2 ",
        "tracker ",
        "tracker-v1-",
    ] {
        assert_eq!(
            parse_error(&format!("{prefix}{rest}")),
            PhraseError::UnsupportedPrefix,
            "{prefix:?}"
        );
    }
    assert_eq!(parse_error("   "), PhraseError::UnsupportedPrefix);
}

#[test]
fn a_phrase_needs_24_words() {
    let phrase = zeros();
    let all = words(&phrase);
    let short = all[..24].join(" ");
    let long = format!("{phrase} art");
    let bip39_twelve = format!("tracker-v1 {}about", "abandon ".repeat(11));

    assert_eq!(parse_error(&short), PhraseError::WordCount(23));
    assert_eq!(parse_error(&long), PhraseError::WordCount(25));
    assert_eq!(parse_error(&bip39_twelve), PhraseError::WordCount(12));
    assert_eq!(parse_error("tracker-v1"), PhraseError::WordCount(0));
}

#[test]
fn an_unknown_word_is_named_by_position_only() {
    let phrase = zeros();
    for (position, word) in [
        (1, "abandonn"),
        (5, "Abandon"),
        (24, "ART"),
        (10, "abandon\u{a0}"),
    ] {
        let mut changed = words(&phrase);
        changed[position] = word;

        let error = parse_error(&changed.join(" "));

        assert_eq!(error, PhraseError::UnknownWord(position));
        assert!(!error.to_string().contains(word.trim()), "{error}");
        assert!(error.to_string().contains(&position.to_string()), "{error}");
    }
}

#[test]
fn a_wrong_checksum_is_rejected() {
    let wrong_last_word = format!("tracker-v1 {}", "abandon ".repeat(24));

    assert_eq!(
        parse_error(wrong_last_word.trim_end()),
        PhraseError::Checksum
    );
}

#[test]
fn a_phrase_is_not_printed() {
    let phrase = RecoveryPhrase::parse(&zeros()).expect("phrase");

    assert_eq!(format!("{phrase:?}"), "RecoveryPhrase(redacted)");
}
