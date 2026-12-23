//! Turning a password into the key that decrypts an installer.

#[cfg(feature = "decrypt")]
pub use with_decrypt::DecryptionKey;
#[cfg(not(feature = "decrypt"))]
pub use without_decrypt::DecryptionKey;

#[cfg(feature = "decrypt")]
mod with_decrypt {
    use std::io::{self, Read};

    use chacha20::{
        XChaCha20,
        cipher::{KeyIvInit, StreamCipher},
    };
    use encoding_rs::{Encoding, UTF_16LE};
    use md5::{Digest, Md5};
    use sha1::Sha1;
    use sha2::Sha256;
    use zeroize::Zeroizing;

    use crate::{
        InnoInner, MAX_KDF_ITERATIONS,
        encryption::{Arc4, Cipher, EncryptionHeader, EncryptionNonce, EncryptionUse},
        entry::Checksum,
        error::{HeaderStream, InnoError, InnoResult},
        header::HeaderFlags,
        read::chunk::{Chunk, Encryption},
    };

    /// What Inno Setup prepends to the salt and password before hashing them to
    /// check the password, from 4.2.2 to 6.3.
    const PASSWORD_CHECK_HASH: &[u8] = b"PasswordCheckHash";

    /// How many bytes of the ARC4 keystream Inno Setup throws away before
    /// encrypting a chunk.
    const ARC4_DISCARD: usize = 1000;

    /// A password, prepared for decrypting one installer.
    pub enum DecryptionKey {
        /// Before 6.4, the password itself, encoded as the installer encodes
        /// text. Each chunk is keyed with a hash of its own salt and this.
        Arc4(Zeroizing<Vec<u8>>),
        /// From 6.4, a key derived from the password with PBKDF2, and the nonce
        /// from which each stream's nonce is made.
        XChaCha20 {
            key: Zeroizing<[u8; 32]>,
            base_nonce: EncryptionNonce,
        },
    }

    /// A stream that has no chunk of its own, and so is told apart by a slice
    /// number no real chunk can have.
    ///
    /// <https://github.com/jrsoftware/issrc/blob/is-7_1_1/Projects/Src/Shared.EncryptionFunc.pas#L17>
    #[derive(Clone, Copy)]
    #[repr(u32)]
    enum SpecialContext {
        PasswordTest = 0,
        PrimaryHeader = 1,
        SecondaryHeader = 2,
    }

    impl SpecialContext {
        /// Returns the slice number this context uses in place of a chunk's,
        /// `-1 - ordinal` as Inno Setup computes it.
        const fn first_slice(self) -> u32 {
            !(self as u32)
        }
    }

    impl DecryptionKey {
        /// Derives the key for an installer whose setup data is encrypted
        /// along with its files, which Inno Setup 6.5 introduced. The password
        /// is always checked, because nothing past the encryption header can
        /// be read without the right one.
        ///
        /// # Errors
        ///
        /// Returns [`InnoError::IncorrectPassword`] if the password is wrong.
        pub fn for_full_encryption(
            password: &str,
            encryption_header: &EncryptionHeader,
        ) -> InnoResult<Self> {
            let key = Self::derive_xchacha20(password, encryption_header)?;
            if !key.passes_test(encryption_header) {
                return Err(InnoError::IncorrectPassword);
            }
            Ok(key)
        }

        /// Derives the key for a parsed installer, checking the password
        /// against the installer's own check if it has one.
        ///
        /// Returns `None` if the installer encrypts nothing, in which case
        /// there is nothing to decrypt even with the right password.
        ///
        /// # Errors
        ///
        /// Returns [`InnoError::IncorrectPassword`] if the installer can check
        /// the password and it is wrong.
        pub fn derive(password: &str, inno: &InnoInner) -> InnoResult<Option<Self>> {
            let version = inno.version();
            let header = inno.header();
            let password_protected = header.flags.contains(HeaderFlags::PASSWORD);

            if version >= (6, 4) {
                let Some(encryption_header) = inno.encryption_header() else {
                    return Ok(None);
                };
                let full = encryption_header.encryption_use() == EncryptionUse::Full;
                let encrypted = if version >= (6, 5) {
                    encryption_header.encryption_use() != EncryptionUse::None
                } else {
                    header.flags.contains(HeaderFlags::ENCRYPTION_USED)
                };

                if !password_protected && !encrypted {
                    return Ok(None);
                }

                let key = Self::derive_xchacha20(password, encryption_header)?;

                // Setup checks the password only when the script set one, or
                // when it could not have read this far without it.
                if (password_protected || full) && !key.passes_test(encryption_header) {
                    return Err(InnoError::IncorrectPassword);
                }

                Ok(encrypted.then_some(key))
            } else {
                let password = encode_password(password, inno.codepage);

                if password_protected
                    && !legacy_password_matches(
                        &password,
                        header.password_hash(),
                        header.password_salt(),
                    )
                {
                    return Err(InnoError::IncorrectPassword);
                }

                Ok(header
                    .flags
                    .contains(HeaderFlags::ENCRYPTION_USED)
                    .then(|| Self::Arc4(password)))
            }
        }

        /// Derives the key with PBKDF2-HMAC-SHA256 over the password's UTF-16
        /// code units, as Inno Setup 6.4 and later do.
        ///
        /// <https://github.com/jrsoftware/issrc/blob/is-7_1_1/Projects/Src/Shared.EncryptionFunc.pas#L37>
        fn derive_xchacha20(
            password: &str,
            encryption_header: &EncryptionHeader,
        ) -> InnoResult<Self> {
            // The compiler accepts 1 to 2,147,483,647.
            let iterations = encryption_header.kdf_iterations();
            if iterations == 0 {
                return Err(io::Error::new(
                    io::ErrorKind::InvalidData,
                    "an installer cannot ask for zero key derivation iterations",
                )
                .into());
            }
            if iterations > MAX_KDF_ITERATIONS {
                return Err(InnoError::TooManyKdfIterations(iterations));
            }

            let password = encode_password(password, UTF_16LE);
            let mut key = Zeroizing::new([0; 32]);
            pbkdf2::pbkdf2_hmac::<Sha256>(
                &password,
                encryption_header.kdf_salt().inner(),
                iterations,
                key.as_mut_slice(),
            );

            Ok(Self::XChaCha20 {
                key,
                base_nonce: encryption_header.base_nonce(),
            })
        }

        /// Returns whether this key encrypts zero to the installer's password
        /// test value, as the key the compiler derived from the password does.
        ///
        /// <https://github.com/jrsoftware/issrc/blob/is-7_1_1/Projects/Src/Shared.EncryptionFunc.pas#L77>
        fn passes_test(&self, encryption_header: &EncryptionHeader) -> bool {
            let Some(mut cipher) = self.special(SpecialContext::PasswordTest) else {
                return false;
            };
            let mut test = [0; 4];
            cipher.apply_keystream(&mut test);
            u32::from_le_bytes(test) == encryption_header.password_test()
        }

        /// Returns the XChaCha20 cipher for a stream with no chunk of its own,
        /// or `None` for an ARC4 key.
        fn special(&self, context: SpecialContext) -> Option<XChaCha20> {
            match self {
                Self::XChaCha20 { key, base_nonce } => {
                    Some(xchacha20(key, base_nonce, 0, context.first_slice()))
                }
                Self::Arc4(_) => None,
            }
        }

        /// Returns the cipher for a header stream of an installer whose setup
        /// data is encrypted.
        pub fn header_cipher(&self, stream: HeaderStream) -> Option<Cipher> {
            let context = match stream {
                HeaderStream::Primary => SpecialContext::PrimaryHeader,
                HeaderStream::Secondary => SpecialContext::SecondaryHeader,
            };
            self.special(context)
                .map(|xchacha20| Cipher::XChaCha20(Box::new(xchacha20)))
        }

        /// Returns the cipher for `chunk`, whose magic `reader` has just read.
        ///
        /// An ARC4 chunk begins with an 8-byte salt that is not counted in its
        /// size, so this reads that from `reader` too.
        ///
        /// # Errors
        ///
        /// Returns an error if the salt cannot be read, or if this key is not
        /// for the kind of encryption the chunk uses.
        pub fn chunk_cipher<R: Read>(&self, chunk: &Chunk, mut reader: R) -> InnoResult<Cipher> {
            match (self, chunk.encryption()) {
                (Self::Arc4(password), Encryption::Arc4Md5 | Encryption::Arc4Sha1) => {
                    let mut salt = [0; 8];
                    reader.read_exact(&mut salt)?;

                    let key = Zeroizing::new(if chunk.encryption() == Encryption::Arc4Sha1 {
                        Sha1::new()
                            .chain_update(salt)
                            .chain_update(password.as_slice())
                            .finalize()
                            .to_vec()
                    } else {
                        Md5::new()
                            .chain_update(salt)
                            .chain_update(password.as_slice())
                            .finalize()
                            .to_vec()
                    });

                    let mut arc4 = Arc4::new(&key);
                    arc4.discard(ARC4_DISCARD);
                    Ok(Cipher::Arc4(Box::new(arc4)))
                }
                (Self::XChaCha20 { key, base_nonce }, Encryption::XChaCha20) => {
                    Ok(Cipher::XChaCha20(Box::new(xchacha20(
                        key,
                        base_nonce,
                        chunk.start_offset(),
                        chunk.first_slice(),
                    ))))
                }
                (_, encryption) => Err(io::Error::new(
                    io::ErrorKind::InvalidData,
                    format!(
                        "the password's key does not fit a chunk encrypted with {encryption:?}"
                    ),
                )
                .into()),
            }
        }
    }

    /// Returns the XChaCha20 cipher for the stream that starts `start_offset`
    /// bytes into `first_slice`.
    ///
    /// Each stream's nonce is the base nonce with its first 64 bits XORed with
    /// the offset and the next 32 bits with the slice.
    ///
    /// <https://github.com/jrsoftware/issrc/blob/is-7_1_1/Projects/Src/Shared.EncryptionFunc.pas#L55>
    fn xchacha20(
        key: &[u8; 32],
        base_nonce: &EncryptionNonce,
        start_offset: u64,
        first_slice: u32,
    ) -> XChaCha20 {
        let mut nonce = [0; 24];
        nonce[..8]
            .copy_from_slice(&(base_nonce.random_xor_start_offset() ^ start_offset).to_le_bytes());
        nonce[8..12]
            .copy_from_slice(&(base_nonce.random_xor_first_slice() ^ first_slice).to_le_bytes());
        for (bytes, random) in nonce[12..]
            .as_chunks_mut::<4>()
            .0
            .iter_mut()
            .zip(base_nonce.remaining_random())
        {
            bytes.copy_from_slice(&random.to_le_bytes());
        }

        XChaCha20::new(key.into(), (&nonce).into())
    }

    /// Encodes the password as the installer encodes text: UTF-16LE for a
    /// Unicode installer, its codepage otherwise.
    fn encode_password(password: &str, codepage: &'static Encoding) -> Zeroizing<Vec<u8>> {
        Zeroizing::new(if codepage == UTF_16LE {
            password.encode_utf16().flat_map(u16::to_le_bytes).collect()
        } else {
            codepage.encode(password).0.into_owned()
        })
    }

    /// Checks the password against the hash that installers before 6.4 store.
    ///
    /// From 4.2.2 the hash covers `PasswordCheckHash`, an 8-byte salt and the
    /// password; 4.2.0 and 4.2.1 hash the password alone with MD5, and earlier
    /// versions take its CRC-32.
    ///
    /// <https://github.com/jrsoftware/issrc/blob/is-5_6_1/Projects/Main.pas#L356>
    fn legacy_password_matches(
        password: &[u8],
        hash: Option<Checksum>,
        salt: Option<&[u8; 8]>,
    ) -> bool {
        fn salted<D: Digest>(password: &[u8], salt: Option<&[u8; 8]>) -> Vec<u8> {
            let mut digest = D::new();
            if let Some(salt) = salt {
                digest.update(PASSWORD_CHECK_HASH);
                digest.update(salt);
            }
            digest.update(password);
            digest.finalize().to_vec()
        }

        match hash {
            Some(Checksum::Sha1(expected)) => salted::<Sha1>(password, salt) == expected.as_ref(),
            Some(Checksum::MD5(expected)) => salted::<Md5>(password, salt) == expected.as_ref(),
            Some(Checksum::Crc32(expected)) => crc32fast::hash(password) == expected,
            // Nothing to check against
            _ => true,
        }
    }

    #[cfg(test)]
    mod tests {
        use chacha20::cipher::{KeyIvInit, StreamCipher};
        use encoding_rs::{UTF_16LE, WINDOWS_1252};
        use sha1::{Digest, Sha1};
        use zeroize::Zeroizing;

        use super::{DecryptionKey, SpecialContext, encode_password, legacy_password_matches};
        use crate::{
            encryption::{EncryptionHeader, EncryptionNonce},
            entry::Checksum,
            error::InnoError,
        };

        fn key(base_nonce: EncryptionNonce) -> DecryptionKey {
            DecryptionKey::XChaCha20 {
                key: Zeroizing::new([7; 32]),
                base_nonce,
            }
        }

        #[test]
        fn an_iteration_count_past_the_limit_is_refused_before_deriving() {
            let encryption_header = EncryptionHeader {
                kdf_iterations: i32::MAX as u32,
                ..EncryptionHeader::default()
            };
            let result = DecryptionKey::for_full_encryption("password", &encryption_header);
            assert!(matches!(
                result,
                Err(InnoError::TooManyKdfIterations(count)) if count == i32::MAX as u32
            ));
        }

        #[test]
        fn an_iteration_count_of_zero_is_corrupt() {
            let result =
                DecryptionKey::for_full_encryption("password", &EncryptionHeader::default());
            assert!(matches!(result, Err(InnoError::Io(_))));
        }

        #[test]
        fn special_contexts_use_the_slices_inno_setup_reserves() {
            // -1, -2 and -3 as a signed 32-bit integer
            assert_eq!(SpecialContext::PasswordTest.first_slice(), 0xFFFF_FFFF);
            assert_eq!(SpecialContext::PrimaryHeader.first_slice(), 0xFFFF_FFFE);
            assert_eq!(SpecialContext::SecondaryHeader.first_slice(), 0xFFFF_FFFD);
        }

        #[test]
        fn a_chunk_nonce_is_the_base_nonce_xored_with_offset_and_slice() {
            let base_nonce = EncryptionNonce::default();
            let key = key(base_nonce);

            // With a zero base nonce, the nonce is the offset and slice
            // themselves, so the cipher must match one made from them directly.
            let mut nonce = [0; 24];
            nonce[..8].copy_from_slice(&0x0102_0304_0506_0708_u64.to_le_bytes());
            nonce[8..12].copy_from_slice(&5_u32.to_le_bytes());
            let mut expected = chacha20::XChaCha20::new(&[7_u8; 32].into(), &nonce.into());

            let DecryptionKey::XChaCha20 { key, base_nonce } = &key else {
                unreachable!()
            };
            let mut actual = super::xchacha20(key, base_nonce, 0x0102_0304_0506_0708, 5);

            let (mut a, mut b) = ([0_u8; 64], [0_u8; 64]);
            expected.apply_keystream(&mut a);
            actual.apply_keystream(&mut b);
            assert_eq!(a, b);
        }

        #[test]
        fn special_streams_differ_from_each_other_and_from_chunk_zero() {
            let key = key(EncryptionNonce::default());
            let DecryptionKey::XChaCha20 {
                key: raw_key,
                base_nonce,
            } = &key
            else {
                unreachable!()
            };
            let streams = [
                Some(super::xchacha20(raw_key, base_nonce, 0, 0)),
                key.special(SpecialContext::PasswordTest),
                key.special(SpecialContext::PrimaryHeader),
                key.special(SpecialContext::SecondaryHeader),
            ]
            .map(|cipher| {
                let mut stream = [0; 16];
                cipher.unwrap().apply_keystream(&mut stream);
                stream
            });

            for (i, a) in streams.iter().enumerate() {
                for b in &streams[i + 1..] {
                    assert_ne!(a, b);
                }
            }
        }

        #[test]
        fn passwords_are_encoded_as_the_installer_encodes_text() {
            assert_eq!(
                encode_password("pä", UTF_16LE).as_slice(),
                [b'p', 0, 0xE4, 0]
            );
            assert_eq!(encode_password("pä", WINDOWS_1252).as_slice(), [b'p', 0xE4]);
        }

        #[test]
        fn a_salted_sha1_hash_matches_inno_setup_5() {
            let salt = *b"saltsalt";
            let password = encode_password("secret", UTF_16LE);
            let expected = Sha1::new()
                .chain_update(b"PasswordCheckHash")
                .chain_update(salt)
                .chain_update(password.as_slice())
                .finalize();

            let hash = Checksum::new_sha1(expected.into());

            assert!(legacy_password_matches(&password, Some(hash), Some(&salt)));
            assert!(!legacy_password_matches(
                &encode_password("wrong", UTF_16LE),
                Some(hash),
                Some(&salt)
            ));
        }

        #[test]
        fn before_4_2_2_the_hash_is_unsalted() {
            let password = encode_password("secret", WINDOWS_1252);
            let md5 = md5::Md5::digest(password.as_slice());
            let crc32 = crc32fast::hash(&password);

            assert!(legacy_password_matches(
                &password,
                Some(Checksum::new_md5(md5.into())),
                None
            ));
            assert!(legacy_password_matches(
                &password,
                Some(Checksum::new_crc32(crc32)),
                None
            ));
            assert!(!legacy_password_matches(
                &password,
                Some(Checksum::new_crc32(!crc32)),
                None
            ));
        }
    }
}

#[cfg(not(feature = "decrypt"))]
mod without_decrypt {
    use std::io::Read;

    use crate::{
        encryption::{Cipher, EncryptionHeader},
        error::{HeaderStream, InnoError, InnoResult},
        read::chunk::Chunk,
    };

    /// Without the `decrypt` feature there is no way to make a key, so nothing
    /// that needs one can be reached.
    pub enum DecryptionKey {}

    impl DecryptionKey {
        pub fn for_full_encryption(_: &str, _: &EncryptionHeader) -> InnoResult<Self> {
            Err(InnoError::PasswordRequired)
        }

        pub fn header_cipher(&self, _: HeaderStream) -> Option<Cipher> {
            match *self {}
        }

        pub fn chunk_cipher<R: Read>(&self, _: &Chunk, _: R) -> InnoResult<Cipher> {
            match *self {}
        }
    }
}
