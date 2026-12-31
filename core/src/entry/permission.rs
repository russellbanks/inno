use std::{fmt, io};

use crate::read::ReadBytesExt;

/// An array of Inno Setup's `TGrantPermissionEntry` records.
///
/// This is binary data, held as a string with a character from U+0000 to U+00FF for each byte.
#[derive(Clone, Debug, Default, Eq, PartialEq)]
pub struct Permission(String);

impl Permission {
    pub fn read<R>(read: &mut R) -> io::Result<Self>
    where
        R: io::Read,
    {
        read.read_binary_pascal_string()
            .map(|str| Self(str.unwrap_or_default()))
    }

    /// Extracts a string slice containing the entire `Permission`.
    #[must_use]
    #[inline]
    pub fn as_str(&self) -> &str {
        self.0.as_str()
    }
}

impl AsRef<str> for Permission {
    #[inline]
    fn as_ref(&self) -> &str {
        self.as_str()
    }
}

impl fmt::Display for Permission {
    #[inline]
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        self.0.fmt(f)
    }
}

#[cfg(test)]
mod tests {
    use super::Permission;

    #[test]
    fn a_permission_is_a_character_per_byte() {
        let permission = Permission::read(&mut b"\x03\0\0\0\x01\xBF\xFF".as_slice()).unwrap();

        assert_eq!(permission.as_str(), "\u{01}\u{BF}\u{FF}");
        assert_eq!(permission.to_string(), "\u{01}\u{BF}\u{FF}");
    }
}
