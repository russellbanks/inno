//! Turning a password into the key that decrypts an installer.

#[cfg(feature = "decrypt")]
pub use with_decrypt::DecryptionKey;
#[cfg(not(feature = "decrypt"))]
pub use without_decrypt::DecryptionKey;

#[cfg(feature = "decrypt")]
mod with_decrypt {
    use std::io::{self, Read};

    use chacha20::{
        ChaCha20Legacy, R20,
        cipher::{KeyIvInit, StreamCipher},
        hchacha,
    };
    use encoding_rs::{
        BIG5, EUC_KR, Encoding, GBK, SHIFT_JIS, UTF_8, UTF_16LE, WINDOWS_874, WINDOWS_1250,
        WINDOWS_1251, WINDOWS_1252, WINDOWS_1253, WINDOWS_1254, WINDOWS_1255, WINDOWS_1256,
        WINDOWS_1257, WINDOWS_1258,
    };
    use md5::{Digest, Md5};
    use sha1::Sha1;
    use sha2::Sha256;
    use zeroize::{Zeroize, Zeroizing};

    use crate::{
        InnoInner, MAX_KDF_ITERATIONS,
        encryption::{Arc4, Cipher, EncryptionHeader, EncryptionNonce, EncryptionUse},
        entry::{Checksum, Language},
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
        /// against the hash or test value the installer records.
        ///
        /// Returns `None` if the installer encrypts nothing, in which case
        /// there is nothing to decrypt even with the right password.
        ///
        /// # Errors
        ///
        /// Returns [`InnoError::IncorrectPassword`] if the password is wrong.
        pub fn derive(password: &str, inno: &InnoInner) -> InnoResult<Option<Self>> {
            let version = inno.version();
            let header = inno.header();
            let password_protected = header.flags.contains(HeaderFlags::PASSWORD);

            if version >= (6, 4) {
                let Some(encryption_header) = inno.encryption_header() else {
                    return Ok(None);
                };
                let encrypted = encryption_header.encryption_use() != EncryptionUse::None;

                if !password_protected && !encrypted {
                    return Ok(None);
                }

                // The compiler writes the password test whenever it has a
                // password, which it needs in order to encrypt.
                let key = Self::derive_xchacha20(password, encryption_header)?;
                if !key.passes_test(encryption_header) {
                    return Err(InnoError::IncorrectPassword);
                }

                Ok(encrypted.then_some(key))
            } else {
                let encrypted = header.flags.contains(HeaderFlags::ENCRYPTION_USED);

                // The password goes unused, and the installer's codepage may
                // not be able to hold it.
                if !password_protected && !encrypted {
                    return Ok(None);
                }

                // The compiler writes the hash whenever it has a password,
                // which it needs in order to encrypt. An ANSI installer hashed
                // the password in the codepage of the machine that compiled
                // it, which it does not record, so each likely one is tried
                // until the hash matches.
                let password = encode_matching_password(
                    password,
                    password_codepages(inno),
                    header.password_hash(),
                    header.password_salt(),
                )
                .ok_or(InnoError::IncorrectPassword)?;

                Ok(encrypted.then(|| Self::Arc4(password)))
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

            let password = encode_utf16(password);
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
        fn special(&self, context: SpecialContext) -> Option<ChaCha20Legacy> {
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
    /// Inno Setup hashes the key and the first 16 bytes of the nonce with
    /// HChaCha20, then runs the original ChaCha20 with the last 8 bytes, whose
    /// block counter is 64 bits wide. `chacha20::XChaCha20` gives the same
    /// keystream for the first 2^32 blocks but panics after them, which a
    /// chunk of more than 256 GiB would reach.
    ///
    /// <https://github.com/jrsoftware/issrc/blob/is-7_1_1/Projects/Src/Shared.EncryptionFunc.pas#L55>
    /// <https://github.com/jrsoftware/issrc/blob/is-7_1_1/Components/ChaCha20.pas#L187>
    fn xchacha20(
        key: &[u8; 32],
        base_nonce: &EncryptionNonce,
        start_offset: u64,
        first_slice: u32,
    ) -> ChaCha20Legacy {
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

        let (hchacha_input, legacy_nonce) = nonce.split_at(16);
        let mut subkey = hchacha::<R20>(
            key.into(),
            hchacha_input.try_into().unwrap_or_else(|_| unreachable!()),
        );
        let cipher = ChaCha20Legacy::new(
            &subkey,
            legacy_nonce.try_into().unwrap_or_else(|_| unreachable!()),
        );
        subkey.as_mut_slice().zeroize();
        cipher
    }

    /// The Windows ANSI codepages, which an installer's password may have been
    /// hashed in when its languages do not say. UTF-8 is the ANSI codepage of
    /// a machine with "Use Unicode UTF-8 for worldwide language support" on.
    const ANSI_CODEPAGES: [&Encoding; 15] = [
        WINDOWS_1252,
        WINDOWS_1250,
        WINDOWS_1251,
        WINDOWS_1253,
        WINDOWS_1254,
        WINDOWS_1255,
        WINDOWS_1256,
        WINDOWS_1257,
        WINDOWS_1258,
        WINDOWS_874,
        SHIFT_JIS,
        GBK,
        EUC_KR,
        BIG5,
        UTF_8,
    ];

    /// Returns the encodings to try a password in for an installer before
    /// 6.4, most likely first: UTF-16LE alone for a Unicode installer, and for
    /// an ANSI one its codepage, then those of its languages, then the rest of
    /// the Windows ANSI codepages.
    fn password_codepages(inno: &InnoInner) -> impl Iterator<Item = &'static Encoding> {
        let mut codepages = vec![inno.codepage];
        if inno.codepage != UTF_16LE {
            for codepage in inno
                .languages()
                .iter()
                .map(Language::codepage)
                .chain(ANSI_CODEPAGES)
            {
                if !codepages.contains(&codepage) {
                    codepages.push(codepage);
                }
            }
        }
        codepages.into_iter()
    }

    /// Returns the password encoded in the first of `codepages` that can
    /// represent it and whose encoding matches the installer's hash.
    fn encode_matching_password(
        password: &str,
        codepages: impl IntoIterator<Item = &'static Encoding>,
        hash: Option<Checksum>,
        salt: Option<&[u8; 8]>,
    ) -> Option<Zeroizing<Vec<u8>>> {
        codepages
            .into_iter()
            .filter_map(|codepage| encode_password(password, codepage))
            .find(|encoded| legacy_password_matches(encoded, hash, salt))
    }

    /// Encodes the password in `codepage`, or returns `None` if the codepage
    /// cannot represent it.
    fn encode_password(password: &str, codepage: &'static Encoding) -> Option<Zeroizing<Vec<u8>>> {
        if codepage == UTF_16LE {
            return Some(encode_utf16(password));
        }
        let (encoded, _, unmappable) = codepage.encode(password);
        let encoded = Zeroizing::new(encoded.into_owned());
        (!unmappable).then_some(encoded)
    }

    /// Encodes the password as UTF-16LE, into a buffer allocated at its full
    /// size up front so that no copy of it is left behind by growing one.
    fn encode_utf16(password: &str) -> Zeroizing<Vec<u8>> {
        // Each UTF-8 byte becomes at most two bytes of UTF-16.
        let mut encoded = Zeroizing::new(Vec::with_capacity(password.len() * 2));
        encoded.extend(password.encode_utf16().flat_map(u16::to_le_bytes));
        encoded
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
        use encoding_rs::{UTF_16LE, WINDOWS_1250, WINDOWS_1251, WINDOWS_1252, WINDOWS_1257};
        use sha1::{Digest, Sha1};
        use sha2::Sha256;
        use zeroize::Zeroizing;

        use super::{
            DecryptionKey, SpecialContext, encode_matching_password, encode_password,
            legacy_password_matches,
        };
        use crate::{
            Header, InnoInner,
            encryption::{EncryptionHeader, EncryptionNonce, EncryptionUse},
            entry::Checksum,
            error::{HeaderStream, InnoError},
            header::HeaderFlags,
            version::{InnoVersion, VersionVariant},
        };

        const SALT: [u8; 8] = *b"saltsalt";

        /// Returns the hash that installers from 5.3.9 to 6.3 check a password
        /// against.
        fn salted_sha1(password: &[u8]) -> Checksum {
            Checksum::new_sha1(
                Sha1::new()
                    .chain_update(b"PasswordCheckHash")
                    .chain_update(SALT)
                    .chain_update(password)
                    .finalize()
                    .into(),
            )
        }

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
        fn the_keystream_carries_on_past_256_gib_as_inno_setups_does() {
            use chacha20::cipher::StreamCipherSeek;

            let key = key(EncryptionNonce::default());
            let DecryptionKey::XChaCha20 { key, base_nonce } = &key else {
                unreachable!()
            };
            // `chacha20::XChaCha20` stops before the block at `u32::MAX`.
            let last_ietf_block = u64::from(u32::MAX - 1) * 64;

            // Up to the last block `chacha20::XChaCha20` reaches, the keystream
            // is the same.
            let mut nonce = [0; 24];
            nonce[..8].copy_from_slice(&7_u64.to_le_bytes());
            let mut ietf = chacha20::XChaCha20::new(&[7_u8; 32].into(), &nonce.into());
            let mut actual = super::xchacha20(key, base_nonce, 7, 0);
            ietf.seek(last_ietf_block);
            actual.seek(last_ietf_block);
            let (mut expected_block, mut actual_block) = ([0_u8; 64], [0_u8; 64]);
            ietf.apply_keystream(&mut expected_block);
            actual.apply_keystream(&mut actual_block);
            assert_eq!(expected_block, actual_block);

            // Past it, through block 2^32, the counter carries into the next
            // word rather than panicking or starting over.
            let mut next_block = [0_u8; 128];
            actual.apply_keystream(&mut next_block);
            let mut first_block = [0_u8; 64];
            super::xchacha20(key, base_nonce, 7, 0).apply_keystream(&mut first_block);
            assert_ne!(next_block[64..], first_block);
            assert_ne!(next_block[64..], [0; 64]);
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
                encode_password("pä", UTF_16LE).unwrap().as_slice(),
                [b'p', 0, 0xE4, 0]
            );
            assert_eq!(
                encode_password("pä", WINDOWS_1252).unwrap().as_slice(),
                [b'p', 0xE4]
            );
            assert_eq!(
                encode_password("пä😀", UTF_16LE).unwrap().as_slice(),
                [0x3F, 0x04, 0xE4, 0, 0x3D, 0xD8, 0x00, 0xDE]
            );
        }

        #[test]
        fn a_codepage_that_cannot_represent_the_password_is_skipped() {
            assert!(encode_password("пароль", WINDOWS_1252).is_none());
            assert_eq!(
                encode_password("п", WINDOWS_1251).unwrap().as_slice(),
                [0xEF]
            );
        }

        #[test]
        fn the_password_is_tried_in_each_codepage_until_its_hash_matches() {
            // Compiled on a Russian system, in an installer whose own codepage
            // is Windows-1252: 1252 cannot hold the password and 1250 hashes it
            // differently, so 1251 is the one that matches.
            let russian = salted_sha1(&[0xEF, 0xE0, 0xF0, 0xEE, 0xEB, 0xFC]);
            let encoded = encode_matching_password(
                "пароль",
                [WINDOWS_1252, WINDOWS_1250, WINDOWS_1251],
                Some(russian),
                Some(&SALT),
            );
            assert_eq!(
                encoded.unwrap().as_slice(),
                [0xEF, 0xE0, 0xF0, 0xEE, 0xEB, 0xFC]
            );

            // Bytes valid in two codepages are kept only where the hash agrees.
            let latin2 = salted_sha1(&[0xB9]);
            let encoded = encode_matching_password(
                "ą",
                [WINDOWS_1257, WINDOWS_1250],
                Some(latin2),
                Some(&SALT),
            );
            assert_eq!(encoded.unwrap().as_slice(), [0xB9]);

            assert!(
                encode_matching_password("пароль", [WINDOWS_1252], Some(russian), Some(&SALT))
                    .is_none()
            );
        }

        #[test]
        fn a_salted_sha1_hash_matches_inno_setup_5() {
            let salt = *b"saltsalt";
            let password = encode_password("secret", UTF_16LE).unwrap();
            let expected = Sha1::new()
                .chain_update(b"PasswordCheckHash")
                .chain_update(salt)
                .chain_update(password.as_slice())
                .finalize();

            let hash = Checksum::new_sha1(expected.into());

            assert!(legacy_password_matches(&password, Some(hash), Some(&salt)));
            assert!(!legacy_password_matches(
                &encode_password("wrong", UTF_16LE).unwrap(),
                Some(hash),
                Some(&salt)
            ));
        }

        #[test]
        fn before_4_2_2_the_hash_is_unsalted() {
            let password = encode_password("secret", WINDOWS_1252).unwrap();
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

        /// The encryption header of an installer that Inno Setup 7.1.1 compiled
        /// with `Password=pässwörd`, `Encryption=full`,
        /// `EncryptionKeyDerivation=pbkdf2/1` and `InternalCompressLevel=none`,
        /// and one file holding `hello\n`.
        const COMPILED_ENCRYPTION_HEADER: [u8; 53] = [
            0x75, 0x97, 0x60, 0x4f, 0x02, 0x58, 0x46, 0x86, 0xbd, 0x20, 0xd9, 0x85, 0xfc, 0x71,
            0xec, 0xe1, 0x09, 0x57, 0x8d, 0xab, 0x87, 0x01, 0x00, 0x00, 0x00, 0x29, 0x7f, 0x1f,
            0xb4, 0x28, 0x92, 0xf8, 0x81, 0x9e, 0xb7, 0xfa, 0x36, 0x8d, 0x03, 0x0b, 0x09, 0xd8,
            0x67, 0x69, 0x8d, 0xc8, 0x6b, 0xb7, 0x5c, 0x0c, 0xd9, 0xd6, 0x3f,
        ];

        /// The first encrypted bytes of that installer's primary header stream.
        const COMPILED_PRIMARY_HEADER: [u8; 12] = [
            0x2d, 0x5e, 0x20, 0xd2, 0x28, 0xaf, 0x39, 0xc4, 0x1a, 0x8d, 0xa0, 0xff,
        ];

        /// The first encrypted bytes of its secondary header stream, which locates
        /// the file.
        const COMPILED_SECONDARY_HEADER: [u8; 72] = [
            0xae, 0xd2, 0x14, 0xa4, 0x60, 0xdc, 0x41, 0xc0, 0xd1, 0x9b, 0x8b, 0x2d, 0xe5, 0xa0,
            0x54, 0x5c, 0x57, 0x96, 0x33, 0x7e, 0x96, 0xef, 0x7c, 0xcd, 0xbc, 0xb6, 0xf7, 0x6c,
            0x56, 0x90, 0x1f, 0x4a, 0x1e, 0xf1, 0x17, 0x69, 0x21, 0xe5, 0x3b, 0x86, 0x7f, 0x28,
            0x3d, 0x65, 0x75, 0x05, 0xf9, 0xb0, 0xdc, 0x29, 0xba, 0x2e, 0xe3, 0x22, 0xbc, 0x0e,
            0x72, 0x97, 0x3a, 0x0e, 0xc3, 0x6e, 0xd2, 0x60, 0x27, 0xd5, 0xa9, 0xfd, 0x26, 0xc0,
            0x01, 0x08,
        ];

        fn compiled_encryption_header() -> EncryptionHeader {
            EncryptionHeader::read(
                COMPILED_ENCRYPTION_HEADER.as_slice(),
                InnoVersion::new(7, 1, 1, 0),
            )
            .unwrap()
        }

        #[test]
        fn the_header_streams_decrypt_as_inno_setup_encrypted_them() {
            let encryption_header = compiled_encryption_header();
            assert!(matches!(
                DecryptionKey::for_full_encryption("password", &encryption_header),
                Err(InnoError::IncorrectPassword)
            ));
            let key = DecryptionKey::for_full_encryption("pässwörd", &encryption_header).unwrap();

            // The setup header starts with the app name, `Test`.
            let mut primary = COMPILED_PRIMARY_HEADER;
            key.header_cipher(HeaderStream::Primary)
                .unwrap()
                .apply(&mut primary);
            assert_eq!(primary, *b"\x08\0\0\0T\0e\0s\0t\0");

            // The file's location holds its size and its SHA-256.
            let mut secondary = COMPILED_SECONDARY_HEADER;
            key.header_cipher(HeaderStream::Secondary)
                .unwrap()
                .apply(&mut secondary);
            assert_eq!(secondary[24..32], 6_u64.to_le_bytes());
            assert_eq!(&secondary[40..], Sha256::digest(b"hello\n").as_slice());
        }

        #[test]
        fn a_password_is_checked_whenever_files_are_encrypted() {
            // Inno Setup sets the password flag whenever it encrypts, but an
            // installer without the flag still has the password test, or
            // before 6.4 the hash.
            let encryption_header = EncryptionHeader {
                encryption_use: EncryptionUse::Files,
                ..compiled_encryption_header()
            };
            let mut before_6_4 = Header::default().with_password_hash(
                salted_sha1(&encode_password("pässwörd", UTF_16LE).unwrap()),
                SALT,
            );
            before_6_4.flags = HeaderFlags::ENCRYPTION_USED;

            let installers = [
                InnoInner::with_header(
                    InnoVersion::new(7, 1, 1, 0),
                    Header::default(),
                    Some(encryption_header),
                ),
                InnoInner::with_header(
                    InnoVersion::new_with_variant(5, 5, 9, 0, VersionVariant::UNICODE),
                    before_6_4,
                    None,
                ),
            ];
            for inno in &installers {
                assert!(matches!(
                    DecryptionKey::derive("password", inno),
                    Err(InnoError::IncorrectPassword)
                ));
                assert!(matches!(
                    DecryptionKey::derive("pässwörd", inno),
                    Ok(Some(_))
                ));
            }
        }

        #[test]
        fn a_password_hashed_as_utf_8_is_found() {
            // An ANSI installer compiled on a machine whose ANSI codepage is
            // UTF-8.
            let mut header =
                Header::default().with_password_hash(salted_sha1("пароль".as_bytes()), SALT);
            header.flags = HeaderFlags::PASSWORD | HeaderFlags::ENCRYPTION_USED;
            let inno = InnoInner::with_header(InnoVersion::new(5, 5, 9, 0), header, None);

            let Ok(Some(DecryptionKey::Arc4(password))) = DecryptionKey::derive("пароль", &inno)
            else {
                panic!("the password was not found");
            };
            assert_eq!(password.as_slice(), "пароль".as_bytes());
        }

        #[test]
        fn a_password_is_ignored_by_an_installer_that_has_no_use_for_it() {
            // Neither has a password or encrypts anything. Using the password
            // would fail for both: the ANSI installer's codepage cannot hold
            // it, and the other's encryption header asks for no iterations.
            let installers = [
                InnoInner::with_header(InnoVersion::new(5, 5, 0, 0), Header::default(), None),
                InnoInner::with_header(
                    InnoVersion::new(7, 1, 1, 0),
                    Header::default(),
                    Some(EncryptionHeader::default()),
                ),
            ];
            for inno in &installers {
                assert!(matches!(DecryptionKey::derive("🔑", inno), Ok(None)));
            }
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
