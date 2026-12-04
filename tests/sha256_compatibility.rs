//! Regression vectors for the SHA-256 formatting contract across sha2 versions.

use base16ct::HexDisplay;
use sha2::{Digest, Sha256};

#[test]
fn sha256_lowercase_hex_matches_known_vectors() {
    assert_eq!(
        format!("{:x}", HexDisplay(&Sha256::digest(b""))),
        "e3b0c44298fc1c149afbf4c8996fb92427ae41e4649b934ca495991b7852b855"
    );
    assert_eq!(
        format!("sha256:{:x}", HexDisplay(&Sha256::digest(b"abc"))),
        "sha256:ba7816bf8f01cfea414140de5dae2223b00361a396177a9cb410ff61f20015ad"
    );
}

#[test]
fn streaming_sha256_and_leading_zero_bytes_preserve_format() {
    let mut hasher = Sha256::new();
    hasher.update(b"a");
    hasher.update(b"bc");
    assert_eq!(
        format!("{:x}", HexDisplay(&hasher.finalize())),
        "ba7816bf8f01cfea414140de5dae2223b00361a396177a9cb410ff61f20015ad"
    );
    assert_eq!(
        format!("{:x}", HexDisplay(&[0x00, 0x01, 0x0a, 0xff])),
        "00010aff"
    );
}
