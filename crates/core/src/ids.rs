//! Resource IDs, following AEP-122: lowercase letters, digits and hyphens,
//! starting with a letter and ending with a letter or digit, at most 63
//! characters. Generated IDs are a two-letter collection prefix plus eight
//! random characters, such as `rc8f3k2m9q`.

use rand::Rng;

use crate::{Error, Result};

const ALPHABET: &[u8] = b"abcdefghijkmnpqrstuvwxyz23456789";
const RANDOM_LEN: usize = 8;

pub fn generate(prefix: &str) -> String {
    format!("{prefix}{}", random(RANDOM_LEN))
}

/// `len` random characters from an unambiguous lowercase alphabet.
pub fn random(len: usize) -> String {
    let mut rng = rand::thread_rng();
    (0..len)
        .map(|_| ALPHABET[rng.gen_range(0..ALPHABET.len())] as char)
        .collect()
}

/// Default `ext.<namespace>` derived from an AEP-122 hyphenated ID.
pub fn default_namespace(id: &str) -> String {
    id.replace('-', "_")
}

/// Checks a caller-chosen ID against the AEP-122 rules.
pub fn validate(id: &str) -> Result<()> {
    let bytes = id.as_bytes();
    let ok = !bytes.is_empty()
        && bytes.len() <= 63
        && bytes[0].is_ascii_lowercase()
        && bytes
            .iter()
            .all(|b| b.is_ascii_lowercase() || b.is_ascii_digit() || *b == b'-')
        && !id.ends_with('-');
    if ok {
        Ok(())
    } else {
        Err(Error::invalid(format!(
            "id \"{id}\" must be 1-63 lowercase letters, digits or hyphens, start with a letter and not end with a hyphen"
        )))
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn generated_ids_are_valid() {
        for _ in 0..100 {
            let id = generate("rc");
            assert_eq!(id.len(), 10);
            validate(&id).unwrap();
        }
    }

    #[test]
    fn rejects_bad_ids() {
        for bad in ["", "1abc", "Abc", "abc-", "a_b", "a/b", &"a".repeat(64)] {
            assert!(validate(bad).is_err(), "{bad} should be rejected");
        }
        validate("grandma-june").unwrap();
    }
}
