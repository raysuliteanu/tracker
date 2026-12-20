//! Randomness supplied by the caller, so this crate does no I/O and builds for
//! WebAssembly.

use thiserror::Error;

/// The random source failed, so no key, nonce or identifier can be made.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Error)]
#[error("the secure random source failed")]
pub struct EntropyError;

/// A cryptographically secure random source, supplied by the caller.
///
/// Production code must use the operating system's source. Deterministic
/// sources are for tests only.
pub trait SecureRandom {
    /// Fills all of `destination`, or returns an error.
    fn fill(&mut self, destination: &mut [u8]) -> Result<(), EntropyError>;
}

/// Returns `N` random bytes, or nothing if the source fails part way.
pub fn random_bytes<const N: usize>(
    random: &mut impl SecureRandom,
) -> Result<[u8; N], EntropyError> {
    let mut bytes = [0; N];
    random.fill(&mut bytes)?;
    Ok(bytes)
}

#[cfg(test)]
mod tests {
    use super::{EntropyError, SecureRandom, random_bytes};

    struct Counting(u8);

    impl SecureRandom for Counting {
        fn fill(&mut self, destination: &mut [u8]) -> Result<(), EntropyError> {
            for byte in destination {
                *byte = self.0;
                self.0 += 1;
            }
            Ok(())
        }
    }

    /// Writes some bytes before it fails, as a real source can.
    struct Failing;

    impl SecureRandom for Failing {
        fn fill(&mut self, destination: &mut [u8]) -> Result<(), EntropyError> {
            destination[0] = 1;
            Err(EntropyError)
        }
    }

    #[test]
    fn random_bytes_come_from_the_supplied_source() {
        let mut source = Counting(0);

        assert_eq!(random_bytes(&mut source), Ok([0, 1, 2, 3]));
        assert_eq!(random_bytes(&mut source), Ok([4, 5]));
    }

    #[test]
    fn a_failing_source_yields_no_bytes() {
        assert_eq!(random_bytes::<4>(&mut Failing), Err(EntropyError));
    }
}
