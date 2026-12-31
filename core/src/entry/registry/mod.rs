mod flags;
mod root;
mod r#type;

use std::io;

use encoding_rs::{Encoding, UTF_16LE};
pub use flags::RegistryFlags;
pub use root::RegRoot;
pub use r#type::RegistryValueType;
use zerocopy::{LE, try_transmute};

use super::{Bitness, Condition};
use crate::{
    InnoVersion, ReadBytesExt, WindowsVersionRange, header::flag_reader::read_flags::read_flags,
};

#[derive(Clone, Debug, Eq, PartialEq)]
pub struct RegistryEntry {
    key: Option<String>,
    name: Option<String>,
    value: Option<String>,
    permissions: Option<String>,
    reg_root: RegRoot,
    permission: i16,
    r#type: RegistryValueType,
    bitness: Bitness,
    flags: RegistryFlags,
}

impl RegistryEntry {
    pub fn read<R>(
        mut reader: R,
        codepage: &'static Encoding,
        version: InnoVersion,
    ) -> io::Result<Self>
    where
        R: io::Read,
    {
        if version < (1, 3) {
            let _uncompressed_size = reader.read_u32::<LE>()?;
        }

        let mut registry = Self {
            key: reader.read_decoded_pascal_string(codepage)?,
            name: reader.read_decoded_pascal_string(codepage)?,
            ..Self::default()
        };

        // How to decode the value depends on its type, which comes later
        let value = reader.read_pascal_string()?;

        Condition::read(&mut reader, codepage, version)?;

        if ((4, 0, 11)..(4, 1, 0)).contains(&version) {
            registry.permissions = reader.read_binary_pascal_string()?;
        }

        WindowsVersionRange::read_from(&mut reader, version)?;

        registry.reg_root =
            try_transmute!(reader.read_u32::<LE>()? & !0x8000_0000).unwrap_or_default();

        if version >= (4, 1) {
            registry.permission = reader.read_i16::<LE>()?;
        }

        registry.r#type = RegistryValueType::try_read_from_io(&mut reader)?;

        registry.value = value.map(|value| {
            // The bytes of a binary value are characters in a Unicode installer, but are stored as
            // they are in an ANSI one
            if registry.r#type == RegistryValueType::Binary && codepage != UTF_16LE {
                value.into_byte_chars()
            } else {
                value.decoded(codepage).into_string()
            }
        });

        if version >= (7, 0, 0, 3) {
            registry.bitness = Bitness::try_read_from_io(&mut reader)?;
        }

        registry.flags = read_flags!(&mut reader,
            [
                RegistryFlags::CREATE_VALUE_IF_DOESNT_EXIST,
                RegistryFlags::UNINSTALL_DELETE_VALUE,
                RegistryFlags::UNINSTALL_CLEAR_VALUE,
                RegistryFlags::UNINSTALL_DELETE_ENTIRE_KEY,
                RegistryFlags::UNINSTALL_DELETE_ENTIRE_KEY_IF_EMPTY,
            ],
            if version >= (1, 2, 6) => RegistryFlags::PRESERVE_STRING_TYPE,
            if version >= (1, 3, 9) => [RegistryFlags::DELETE_KEY, RegistryFlags::DELETE_VALUE],
            if version >= (1, 3, 12) => RegistryFlags::NO_ERROR,
            if version >= (1, 3, 16) => RegistryFlags::DONT_CREATE_KEY,
            if version >= (5, 1) && version < (7, 0, 0, 3) => [RegistryFlags::BITS_32, RegistryFlags::BITS_64]
        )?;

        if registry.bitness == Bitness::Bit32 {
            registry.flags |= RegistryFlags::BITS_32;
        } else if registry.bitness == Bitness::Bit64 {
            registry.flags |= RegistryFlags::BITS_64;
        }

        Ok(registry)
    }

    /// Returns the registry key name as a string slice.
    #[must_use]
    #[inline]
    pub fn key(&self) -> Option<&str> {
        self.key.as_deref()
    }

    /// Returns the registry value name as a string slice.
    #[must_use]
    #[inline]
    pub fn name(&self) -> Option<&str> {
        self.name.as_deref()
    }

    /// Returns the registry value as a string slice.
    ///
    /// The value of a [`Binary`](RegistryValueType::Binary) entry has a character from U+0000 to
    /// U+00FF for each byte. Numbers are written out as text, such as `$1F`.
    #[doc(alias = "ValueData")]
    #[must_use]
    #[inline]
    pub fn value(&self) -> Option<&str> {
        self.value.as_deref()
    }

    /// Returns the permissions as a string slice, which versions from 4.0.11 to before 4.1 store.
    ///
    /// These are binary data, with a character from U+0000 to U+00FF for each byte.
    #[must_use]
    pub fn permissions(&self) -> Option<&str> {
        self.permissions.as_deref()
    }

    /// Returns the registry root.
    #[must_use]
    #[inline]
    pub const fn registry_root(&self) -> RegRoot {
        self.reg_root
    }

    /// Returns the permission index.
    #[must_use]
    #[inline]
    pub const fn permission(&self) -> i16 {
        self.permission
    }

    /// Returns the registry value type.
    #[must_use]
    #[inline]
    pub const fn r#type(&self) -> RegistryValueType {
        self.r#type
    }

    /// Returns the bitness of the registry entry.
    #[must_use]
    #[inline]
    pub const fn bitness(&self) -> Bitness {
        self.bitness
    }

    /// Returns the registry flags.
    #[must_use]
    #[inline]
    pub const fn flags(&self) -> RegistryFlags {
        self.flags
    }
}

impl Default for RegistryEntry {
    fn default() -> Self {
        Self {
            key: None,
            name: None,
            value: None,
            permissions: None,
            reg_root: RegRoot::default(),
            permission: -1,
            r#type: RegistryValueType::default(),
            bitness: Bitness::default(),
            flags: RegistryFlags::default(),
        }
    }
}

#[cfg(test)]
mod tests {
    use encoding_rs::{Encoding, SHIFT_JIS, UTF_16LE, WINDOWS_1252};
    use rstest::rstest;

    use super::{RegistryEntry, RegistryValueType};
    use crate::version::{InnoVersion, VersionVariant};

    const ANSI: InnoVersion = InnoVersion::new(5, 5, 9, 0);
    const UNICODE: InnoVersion = InnoVersion::new_with_variant(5, 5, 9, 0, VersionVariant::UNICODE);

    /// Reads an entry that has only a value and its type.
    fn read(
        value: &[u8],
        r#type: RegistryValueType,
        codepage: &'static Encoding,
        version: InnoVersion,
    ) -> RegistryEntry {
        let mut bytes = vec![0; 2 * size_of::<u32>()]; // Key and name
        bytes.extend(u32::try_from(value.len()).unwrap().to_le_bytes());
        bytes.extend(value);
        bytes.extend([0; 6 * size_of::<u32>()]); // Condition
        bytes.extend([0; 20]); // Windows version range
        bytes.extend(0x8000_0002_u32.to_le_bytes()); // HKLM
        bytes.extend((-1_i16).to_le_bytes()); // Permission
        bytes.push(r#type as u8);
        bytes.extend([0; 2]); // Flags

        let mut reader = bytes.as_slice();
        let entry = RegistryEntry::read(&mut reader, codepage, version).unwrap();

        assert!(reader.is_empty(), "{} bytes were not read", reader.len());
        assert_eq!(entry.r#type(), r#type);
        entry
    }

    fn utf_16le(value: &str) -> Vec<u8> {
        value.encode_utf16().flat_map(u16::to_le_bytes).collect()
    }

    #[rstest]
    #[case(RegistryValueType::String, r"{app}\Café")]
    #[case(RegistryValueType::ExpandString, r"%PATH%;{app}\日本")]
    #[case(RegistryValueType::MultiString, "one{break}two")]
    #[case(RegistryValueType::DWord, "$1F")]
    fn a_unicode_value_is_decoded(#[case] r#type: RegistryValueType, #[case] value: &str) {
        let entry = read(&utf_16le(value), r#type, UTF_16LE, UNICODE);

        assert_eq!(entry.value(), Some(value));
    }

    #[rstest]
    #[case(WINDOWS_1252, b"Caf\xE9", "Café")]
    #[case(SHIFT_JIS, b"\x93\xFA\x96\x7B", "日本")]
    fn an_ansi_value_is_decoded_with_the_codepage(
        #[case] codepage: &'static Encoding,
        #[case] value: &[u8],
        #[case] expected: &str,
    ) {
        let entry = read(value, RegistryValueType::String, codepage, ANSI);

        assert_eq!(entry.value(), Some(expected));
    }

    /// Inno Setup stores a binary value as a character per byte, so its Unicode versions store two
    /// bytes for each and its ANSI versions store one.
    #[rstest]
    #[case(&[0x01, 0, 0x81, 0, 0xFF, 0], UTF_16LE, UNICODE)]
    #[case(&[0x01, 0x81, 0xFF], WINDOWS_1252, ANSI)]
    #[case(&[0x01, 0x81, 0xFF], SHIFT_JIS, ANSI)]
    fn a_binary_value_is_a_character_per_byte(
        #[case] value: &[u8],
        #[case] codepage: &'static Encoding,
        #[case] version: InnoVersion,
    ) {
        let entry = read(value, RegistryValueType::Binary, codepage, version);

        assert_eq!(entry.value(), Some("\u{01}\u{81}\u{FF}"));
    }

    #[test]
    fn permissions_are_a_character_per_byte() {
        let mut bytes = vec![0; 7 * size_of::<u32>()]; // Key, name, value and condition
        bytes.extend(b"\x03\0\0\0\x01\xBF\xFF");
        bytes.extend([0; 64]); // The rest of the entry

        let version = InnoVersion::new(4, 0, 11, 0);
        let entry = RegistryEntry::read(bytes.as_slice(), WINDOWS_1252, version).unwrap();

        assert_eq!(entry.permissions(), Some("\u{01}\u{BF}\u{FF}"));
    }

    #[test]
    fn an_empty_value_is_none() {
        let entry = read(&[], RegistryValueType::String, UTF_16LE, UNICODE);

        assert_eq!(entry.value(), None);
    }
}
