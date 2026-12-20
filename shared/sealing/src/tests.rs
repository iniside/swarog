use super::*;

const ENV: &str = "TEST_SECRETS_KEK";

fn kek_of(byte: u8) -> Kek {
    Kek::parse(ENV, &STANDARD.encode([byte; 32])).unwrap()
}

#[test]
fn a_sealed_value_opens_only_with_its_kek_aad_nonce_and_ciphertext() {
    let kek = kek_of(1);
    let (nonce, sealed) = seal(&kek, b"row-a", b"secret").unwrap();
    assert_eq!(open(&kek, b"row-a", &nonce, &sealed).as_deref(), Some(&b"secret"[..]));
    assert!(open(&kek, b"row-b", &nonce, &sealed).is_none(), "another AAD opened it");
    assert!(
        open(&kek_of(9), b"row-a", &nonce, &sealed).is_none(),
        "another KEK opened it"
    );
    let mut moved_nonce = nonce.clone();
    moved_nonce[0] ^= 1;
    assert!(
        open(&kek, b"row-a", &moved_nonce, &sealed).is_none(),
        "another nonce opened it"
    );
    assert!(
        open(&kek, b"row-a", &nonce[..11], &sealed).is_none(),
        "a short nonce opened it"
    );
    for at in [0, sealed.len() - 1] {
        let mut flipped = sealed.clone();
        flipped[at] ^= 1;
        assert!(
            open(&kek, b"row-a", &nonce, &flipped).is_none(),
            "byte {at} flipped and opened"
        );
    }
    let (again, _) = seal(&kek, b"row-a", b"secret").unwrap();
    assert_ne!(nonce, again, "every seal draws a fresh nonce");
}

#[test]
fn a_missing_blank_or_malformed_kek_is_refused_without_echoing_it() {
    assert_eq!(Kek::from_env_value(ENV, None), Ok(None));
    assert_eq!(Kek::required(ENV, None), Err(KekError::Missing { env: ENV.into() }));
    let mut trailing_bits = STANDARD.encode([0u8; 32]).into_bytes();
    trailing_bits[42] = b'B';
    let trailing_bits = String::from_utf8(trailing_bits).unwrap();
    for bad in [
        String::new(),
        "   ".into(),
        "hunter2".into(),
        STANDARD.encode([7u8; 16]),
        STANDARD.encode([7u8; 33]),
        format!(" {}", STANDARD.encode([7u8; 32])),
        trailing_bits,
    ] {
        let err = Kek::required(ENV, Some(bad.clone().into())).unwrap_err().to_string();
        assert!(err.contains(&format!("invalid {ENV}")), "{bad:?}: {err}");
        if !bad.trim().is_empty() {
            assert!(!err.contains(bad.trim()), "the error echoes the KEK: {err}");
        }
    }
    assert_eq!(format!("{:?}", kek_of(1)), "Kek(..)");
}

#[test]
fn keks_compare_by_their_bytes() {
    assert_eq!(kek_of(1), kek_of(1));
    assert_ne!(kek_of(1), kek_of(2));
}
