//! Enrolment tokens: `kgn_<secret>_<fingerprint>`, both parts in lower-case hex.

use std::fmt::Write as _;

use sha2::{Digest, Sha256};

/// A new token for a node, and the hash to store. The fingerprint is the authority's.
pub fn issue(authority: &[u8; 32]) -> Result<(String, [u8; 32]), getrandom::Error> {
    let mut secret = [0; 32];
    getrandom::fill(&mut secret)?;
    let token = format!("kgn_{}_{}", hex(&secret), hex(authority));
    Ok((token, Sha256::digest(secret).into()))
}

/// The hash of the token's secret, if it is a token of this authority.
pub fn hash_of(token: &str, authority: &[u8; 32]) -> Option<[u8; 32]> {
    let (secret, fingerprint) = token.strip_prefix("kgn_")?.split_once('_')?;
    (decode(fingerprint)? == *authority).then_some(())?;
    Some(Sha256::digest(decode(secret)?).into())
}

fn hex(bytes: &[u8]) -> String {
    bytes.iter().fold(String::new(), |mut text, byte| {
        // Writing to a String cannot fail.
        let _ = write!(text, "{byte:02x}");
        text
    })
}

fn decode(text: &str) -> Option<[u8; 32]> {
    let digit = |c: u8| match c {
        b'0'..=b'9' => Some(c - b'0'),
        b'a'..=b'f' => Some(c - b'a' + 10),
        _ => None,
    };
    let (pairs, rest) = text.as_bytes().as_chunks::<2>();
    if pairs.len() != 32 || !rest.is_empty() {
        return None;
    }
    let mut bytes = [0; 32];
    for (byte, [high, low]) in bytes.iter_mut().zip(pairs) {
        *byte = digit(*high)? << 4 | digit(*low)?;
    }
    Some(bytes)
}

#[cfg(test)]
mod tests {
    use super::{hash_of, issue};

    #[test]
    fn only_a_whole_token_of_this_authority_is_read() {
        let authority = [0xab; 32];
        let (token, hash) = issue(&authority).expect("random numbers");
        assert_eq!(token.len(), 4 + 64 + 1 + 64);
        assert!(token.ends_with(&"ab".repeat(32)));
        assert_eq!(hash_of(&token, &authority), Some(hash));
        assert_ne!(issue(&authority).expect("random numbers").1, hash);
        assert_eq!(hash_of(&token, &[0xcd; 32]), None);
        for bad in [
            "",
            "kgn_",
            &token[1..],
            &token[..token.len() - 1],
            &format!("{token}0"),
            &token.to_uppercase(),
            &token.replacen('_', "-", 2),
        ] {
            assert_eq!(hash_of(bad, &authority), None, "{bad}");
        }
    }
}
