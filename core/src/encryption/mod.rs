#[cfg(feature = "decrypt")]
mod arc4;
mod cipher;
mod encryption_use;
mod kdf_salt;
mod key;
mod nonce;
mod reader;

use std::io::Read;

#[cfg(feature = "decrypt")]
pub(crate) use arc4::Arc4;
pub(crate) use cipher::Cipher;
#[cfg(feature = "extract")]
pub(crate) use cipher::Decrypt;
pub use encryption_use::EncryptionUse;
pub use kdf_salt::KDFSalt;
pub(crate) use key::DecryptionKey;
pub use nonce::EncryptionNonce;
use zerocopy::LE;

use crate::{
    encryption::reader::EncryptionHeaderReader,
    entry::checksum::ChecksumMismatchError,
    error::{InnoError, InnoResult},
    read::{ReadBytesExt, crc32::Crc32Reader},
    version::InnoVersion,
};

/// <https://github.com/jrsoftware/issrc/blob/is-6_7_3/Projects/Src/Shared.Struct.pas#L105>
#[derive(Clone, Copy, Debug, Default, Eq, PartialEq)]
#[repr(C)]
pub struct EncryptionHeader {
    encryption_use: EncryptionUse,
    kdf_salt: KDFSalt,
    kdf_iterations: u32,
    base_nonce: EncryptionNonce,
    password_test: u32,
}

impl EncryptionHeader {
    pub fn read<R>(mut reader: R, version: InnoVersion) -> InnoResult<Self>
    where
        R: Read,
    {
        let crc32 = if version >= (6, 5) {
            reader.read_u32::<LE>()?
        } else {
            0
        };

        let mut reader = if version >= (6, 5) {
            EncryptionHeaderReader::CRC32(Crc32Reader::new(&mut reader))
        } else {
            EncryptionHeaderReader::None(&mut reader)
        };

        let mut encryption_header = Self {
            encryption_use: if version >= (6, 5) {
                EncryptionUse::try_read_from_io(&mut reader)?
            } else {
                EncryptionUse::None
            },
            password_test: if version < (6, 5) {
                reader.read_u32::<LE>()?
            } else {
                0
            },
            kdf_salt: reader.read_t::<KDFSalt>()?,
            kdf_iterations: reader.read_u32::<LE>()?,
            base_nonce: reader.read_t::<EncryptionNonce>()?,
        };

        if version >= (6, 5) {
            encryption_header.password_test = reader.read_u32::<LE>()?;
        }

        // Check if the expected CRC-32 matches the calculated CRC-32.
        let actual_crc32 = reader.finalize();
        if crc32 != actual_crc32 {
            return Err(InnoError::ChecksumMismatch {
                location: "Encryption header",
                inner: ChecksumMismatchError::new_crc32(crc32, actual_crc32),
            });
        }

        Ok(encryption_header)
    }

    /// Returns what the installer encrypts.
    ///
    /// Installers before 6.5 do not store this, and could only encrypt files,
    /// so for them it is [`EncryptionUse::Files`] if
    /// [`HeaderFlags::ENCRYPTION_USED`] is set.
    ///
    /// [`HeaderFlags::ENCRYPTION_USED`]: crate::header::HeaderFlags::ENCRYPTION_USED
    #[doc(alias = "EncryptionUse")]
    #[must_use]
    #[inline]
    pub const fn encryption_use(&self) -> EncryptionUse {
        self.encryption_use
    }

    /// Records that files are encrypted, for a 6.4 installer, whose header
    /// says so with a flag rather than here.
    pub(crate) const fn set_files_encrypted(&mut self) {
        self.encryption_use = EncryptionUse::Files;
    }

    #[must_use]
    #[inline]
    pub const fn kdf_salt(&self) -> KDFSalt {
        self.kdf_salt
    }

    #[must_use]
    #[inline]
    pub const fn kdf_iterations(&self) -> u32 {
        self.kdf_iterations
    }

    #[must_use]
    #[inline]
    pub const fn base_nonce(&self) -> EncryptionNonce {
        self.base_nonce
    }

    #[must_use]
    #[inline]
    pub const fn password_test(&self) -> u32 {
        self.password_test
    }
}
