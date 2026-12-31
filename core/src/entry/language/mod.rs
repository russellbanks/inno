mod dialog_font;
mod language_id;

use std::{fmt, io};

pub use dialog_font::DialogFont;
use encoding_rs::{Encoding, UTF_8, UTF_16LE, WINDOWS_1252};
use language_id::default_codepage;
use zerocopy::LE;

use crate::{read::ReadBytesExt, string::PascalString, version::InnoVersion};

/// <https://github.com/jrsoftware/issrc/blob/is-6_6_1/Projects/Src/Shared.Struct.pas#L152>
///
/// <https://github.com/jrsoftware/issrc/blob/is-6_6_1/Projects/Src/Shared.LangOptionsSectionDirectives.pas>
#[derive(Clone, Eq, PartialEq)]
pub struct Language {
    /// The internal name of the language in English.
    name: String,
    /// The name of the language in the language itself.
    language_name: String,
    /// The dialog font.
    dialog_font: DialogFont,
    title_font: String,       // Obsolete
    title_font_size: u32,     // Obsolete
    copyright_font: String,   // Obsolete
    copyright_font_size: u32, // Obsolete
    welcome_font: String,
    welcome_font_size: u32,
    data: String,
    license_text: String,
    info_before: String,
    info_after: String,
    id: u32,
    codepage: &'static Encoding,
    right_to_left: bool,
}

impl Language {
    pub fn read<R>(mut reader: R, version: InnoVersion) -> io::Result<Self>
    where
        R: io::Read,
    {
        let mut language = Self::default();

        // These are decoded once the codepage has been read
        let name = if version >= 4 {
            reader.read_pascal_string()?
        } else {
            None
        };

        let language_name = reader.read_pascal_string()?;

        if version == (5, 5, 7, 1) {
            reader.discard_pascal_string()?;
        }

        let dialog_font = reader.read_pascal_string()?;

        let title_font = if version < (6, 6) {
            reader.read_pascal_string()?
        } else {
            None
        };

        let welcome_font = reader.read_pascal_string()?;

        let copyright_font = if version < (6, 6) {
            reader.read_pascal_string()?
        } else {
            None
        };

        if version >= 4
            && let Some(data) = reader.read_binary_pascal_string()?
        {
            language.data = data;
        }

        let [license_text, info_before, info_after] = if version >= (4, 0, 1) {
            [
                reader.read_raw_pascal_string()?,
                reader.read_raw_pascal_string()?,
                reader.read_raw_pascal_string()?,
            ]
        } else {
            Default::default()
        };

        language.id = if version >= (6, 6) {
            reader.read_u16::<LE>()?.into()
        } else {
            reader.read_u32::<LE>()?
        };

        let ansi_codepage = default_codepage(language.id);

        if version < (4, 2, 2) {
            language.codepage = ansi_codepage;
        } else if !version.is_unicode() {
            // This is 0 if the script does not give one, or to offer the language on every system
            let codepage = reader.read_u32::<LE>()?;
            language.codepage = u16::try_from(codepage)
                .ok()
                .and_then(codepage::to_encoding)
                .unwrap_or(ansi_codepage);
        } else {
            if version < (5, 3) {
                reader.read_u32::<LE>()?;
            }
            language.codepage = UTF_16LE;
        }

        let codepage = language.codepage;

        if let Some(language_name) = language_name {
            // From 4.2.2, this is UTF-16 even in an ANSI installer. The exception is the default,
            // which an ANSI compiler stores as the 7 bytes of `English` when no name is given.
            //
            // <https://github.com/jrsoftware/issrc/blob/is-5_5_9/Projects/Compile.pas#L4381>
            // <https://github.com/jrsoftware/issrc/blob/is-5_5_9/Projects/Compile.pas#L7030>
            let is_utf_16 = matches!(
                &language_name,
                PascalString::Bytes(bytes) if bytes.len().is_multiple_of(2)
            );
            let codepage = if version >= (4, 2, 2) && is_utf_16 {
                UTF_16LE
            } else {
                codepage
            };
            language.language_name = language_name.decoded(codepage).into_string();
        }

        // A string that is not there keeps its default
        for (field, string) in [
            (&mut language.name, name),
            (&mut language.dialog_font.name, dialog_font),
            (&mut language.title_font, title_font),
            (&mut language.welcome_font, welcome_font),
            (&mut language.copyright_font, copyright_font),
        ] {
            if let Some(string) = string {
                *field = string.decoded(codepage).into_string();
            }
        }

        // Without a byte order mark, these are ANSI text even in a Unicode installer
        let text_codepage = if version.is_unicode() {
            ansi_codepage
        } else {
            codepage
        };
        language.license_text = decode_text(&license_text, text_codepage);
        language.info_before = decode_text(&info_before, text_codepage);
        language.info_after = decode_text(&info_after, text_codepage);

        language.dialog_font.size = reader.read_u32::<LE>()?;

        if version < (4, 1) {
            language.dialog_font.standard_height = reader.read_u32::<LE>()?;
        }

        if version >= (6, 6) {
            language.dialog_font.base_scale_height = reader.read_u32::<LE>()?;
            language.dialog_font.base_scale_width = reader.read_u32::<LE>()?;
        } else {
            language.title_font_size = reader.read_u32::<LE>()?;
        }

        language.welcome_font_size = reader.read_u32::<LE>()?;

        if version < (6, 6) {
            language.copyright_font_size = reader.read_u32::<LE>()?;
        }

        if version == (5, 5, 7, 1) {
            reader.read_u32::<LE>()?;
        }

        if version >= (5, 2, 3) {
            language.right_to_left = reader.read_u8()? != 0;
        }

        Ok(language)
    }

    /// Returns the internal name of the language in English.
    #[must_use]
    #[inline]
    pub fn name(&self) -> &str {
        self.name.as_str()
    }

    /// Returns the name of the language in the language itself.
    #[must_use]
    #[inline]
    pub fn language_name(&self) -> &str {
        self.language_name.as_str()
    }

    /// Returns the dialog font.
    #[must_use]
    #[inline]
    pub const fn dialog_font(&self) -> &DialogFont {
        &self.dialog_font
    }

    /// Returns the title font name.
    #[must_use]
    #[inline]
    pub fn title_font(&self) -> &str {
        self.title_font.as_str()
    }

    /// Returns the welcome font name.
    #[must_use]
    #[inline]
    pub fn welcome_font(&self) -> &str {
        self.welcome_font.as_str()
    }

    /// Returns the copyright font name.
    #[must_use]
    #[inline]
    pub fn copyright_font(&self) -> &str {
        self.copyright_font.as_str()
    }

    /// Returns the language's compiled messages, if available.
    ///
    /// These are binary data, with a character from U+0000 to U+00FF for each byte.
    #[must_use]
    #[inline]
    pub fn data(&self) -> &str {
        self.data.as_str()
    }

    /// Returns the license text, if available.
    #[must_use]
    #[inline]
    pub fn license_text(&self) -> &str {
        self.license_text.as_str()
    }

    /// Returns the info text before the license, if available.
    #[must_use]
    #[inline]
    pub fn info_before(&self) -> &str {
        self.info_before.as_str()
    }

    /// Returns the info text after the license, if available.
    #[must_use]
    #[inline]
    pub fn info_after(&self) -> &str {
        self.info_after.as_str()
    }

    /// Returns the language ID.
    #[must_use]
    #[inline]
    pub const fn id(&self) -> u32 {
        self.id
    }

    /// Returns the codepage used by the language.
    #[must_use]
    #[inline]
    pub const fn codepage(&self) -> &'static Encoding {
        self.codepage
    }

    /// Returns the title font size.
    #[must_use]
    #[inline]
    pub const fn title_font_size(&self) -> u32 {
        self.title_font_size
    }

    /// Returns the welcome font size.
    #[must_use]
    #[inline]
    pub const fn welcome_font_size(&self) -> u32 {
        self.welcome_font_size
    }

    /// Returns the copyright font size.
    #[must_use]
    #[inline]
    pub const fn copyright_font_size(&self) -> u32 {
        self.copyright_font_size
    }

    /// Returns whether the language is right-to-left.
    #[doc(alias = "rtl")]
    #[must_use]
    #[inline]
    pub const fn right_to_left(&self) -> bool {
        self.right_to_left
    }
}

/// Decodes a license or info text.
///
/// Inno Setup stores these as the bytes of the script's text file, whatever they are encoded in.
/// From 5.3.5, when the language has a codepage, its Unicode compiler converts a text without a
/// byte order mark from that codepage to UTF-16 with one. Otherwise, Setup shows such a text in the
/// codepage of the system it runs on, so `codepage` is only the likeliest one.
///
/// <https://github.com/jrsoftware/issrc/blob/is-6_4_3/Projects/Src/Compiler.SetupCompiler.pas#L2187>
fn decode_text(text: &[u8], codepage: &'static Encoding) -> String {
    let encoding = if std::str::from_utf8(text).is_ok() {
        UTF_8
    } else {
        codepage
    };

    // A byte order mark takes precedence over `encoding`, and is removed
    let (text, _encoding, _had_errors) = encoding.decode(text);
    text.into_owned()
}

impl fmt::Debug for Language {
    fn fmt(&self, f: &mut fmt::Formatter) -> fmt::Result {
        f.debug_struct("Language")
            .field("Name", &self.name())
            .field("LanguageName", &self.language_name())
            .field("DialogFontName", &self.dialog_font().name())
            .field("TitleFontName", &self.title_font())
            .field("WelcomeFontName", &self.welcome_font())
            .field("CopyrightFontName", &self.copyright_font())
            .field(
                "Data",
                &format_args!("{} bytes", self.data().chars().count()),
            )
            .field("LicenseText", &self.license_text())
            .field("InfoBefore", &self.info_before())
            .field("InfoAfter", &self.info_after())
            .field("LanguageID", &self.id())
            .field("Codepage", &self.codepage())
            .field("DialogFontSize", &self.dialog_font().size())
            .field(
                "DialogFontStandardHeight",
                &self.dialog_font().standard_height(),
            )
            .field("TitleFontSize", &self.title_font_size())
            .field("WelcomeFontSize", &self.welcome_font_size())
            .field("CopyrightFontSize", &self.copyright_font_size())
            .field("RightToLeft", &self.right_to_left())
            .finish()
    }
}

impl Default for Language {
    /// <https://github.com/jrsoftware/issrc/blob/is-6_6_1/Projects/Src/Compiler.SetupCompiler.pas#L6323>
    fn default() -> Self {
        Self {
            name: String::from("default"),
            language_name: String::from("English"),
            dialog_font: DialogFont::default(),
            title_font: String::from("Arial"),
            title_font_size: 29,
            welcome_font: String::from("Segoe UI"),
            welcome_font_size: 14,
            copyright_font: String::from("Arial"),
            copyright_font_size: 8,
            data: String::new(),
            license_text: String::new(),
            info_before: String::new(),
            info_after: String::new(),
            id: 1033, // English (United States)
            codepage: WINDOWS_1252,
            right_to_left: false,
        }
    }
}

#[cfg(test)]
mod tests {
    use encoding_rs::{
        BIG5, Encoding, GBK, SHIFT_JIS, WINDOWS_1250, WINDOWS_1251, WINDOWS_1252, WINDOWS_1256,
    };
    use rstest::rstest;

    use super::Language;
    use crate::version::{InnoVersion, VersionVariant};

    const ANSI: InnoVersion = InnoVersion::new(5, 5, 9, 0);
    const UNICODE: InnoVersion = InnoVersion::new_with_variant(5, 5, 9, 0, VersionVariant::UNICODE);

    /// Reads a language whose `Data` is `data`, and whose license and info texts are `text`.
    fn read(data: &[u8], text: &[u8], codepage: u32, version: InnoVersion) -> Language {
        read_with_id(0x0409, data, text, codepage, version)
    }

    fn read_with_id(
        id: u32,
        data: &[u8],
        text: &[u8],
        codepage: u32,
        version: InnoVersion,
    ) -> Language {
        let mut bytes = vec![0; 6 * size_of::<u32>()]; // Names and fonts
        for string in [data, text, text, text] {
            bytes.extend(u32::try_from(string.len()).unwrap().to_le_bytes());
            bytes.extend(string);
        }
        bytes.extend(id.to_le_bytes()); // Language ID
        if !version.is_unicode() {
            bytes.extend(codepage.to_le_bytes());
        }
        bytes.extend([0; 4 * size_of::<u32>()]); // Font sizes
        bytes.push(0); // Right to left

        let mut reader = bytes.as_slice();
        let language = Language::read(&mut reader, version).unwrap();

        assert!(reader.is_empty(), "{} bytes were not read", reader.len());
        language
    }

    #[rstest]
    #[case::utf_16_bom(b"\xFF\xFEC\0a\0f\0\xE9\0", 0, UNICODE, "Café")]
    #[case::utf_8_bom(b"\xEF\xBB\xBFCaf\xC3\xA9", 0, UNICODE, "Café")]
    #[case::utf_8_without_bom(b"Caf\xC3\xA9", 0, UNICODE, "Café")]
    #[case::ansi_in_a_unicode_installer(b"Caf\xE9", 0, UNICODE, "Café")]
    #[case::ansi(b"Caf\xE9", 0, ANSI, "Café")]
    #[case::ansi_with_a_codepage(b"\x93\xFA\x96\x7B", 932, ANSI, "日本")]
    #[case::rtf(br"{\rtf1\ansi}", 0, UNICODE, r"{\rtf1\ansi}")]
    fn license_and_info_texts_are_decoded(
        #[case] text: &[u8],
        #[case] codepage: u32,
        #[case] version: InnoVersion,
        #[case] expected: &str,
    ) {
        let language = read(&[], text, codepage, version);

        assert_eq!(language.license_text(), expected);
        assert_eq!(language.info_before(), expected);
        assert_eq!(language.info_after(), expected);
    }

    #[rstest]
    #[case::utf_16_in_an_ansi_installer(b"\xE2\x05\xD1\x05", 1255, ANSI, "עב")]
    #[case::utf_16_from_4_2_2(b"\xE9\0", 1252, InnoVersion::new(4, 2, 2, 0), "é")]
    #[case::default_in_an_ansi_installer(b"English", 1252, ANSI, "English")]
    #[case::utf_16_in_a_unicode_installer(b"\xE2\x05\xD1\x05", 0, UNICODE, "עב")]
    fn the_language_name_is_utf_16_unless_it_is_the_ansi_default(
        #[case] name: &[u8],
        #[case] codepage: u32,
        #[case] version: InnoVersion,
        #[case] expected: &str,
    ) {
        let mut bytes = vec![0; size_of::<u32>()]; // Name
        bytes.extend(u32::try_from(name.len()).unwrap().to_le_bytes());
        bytes.extend(name);
        bytes.extend([0; 8 * size_of::<u32>()]); // Fonts, data and texts
        bytes.extend(1033_u32.to_le_bytes()); // Language ID
        bytes.extend(codepage.to_le_bytes());
        bytes.extend([0; 32]); // The rest of the entry

        let language = Language::read(bytes.as_slice(), version).unwrap();

        assert_eq!(language.language_name(), expected);
    }

    #[test]
    fn the_language_name_is_ansi_before_4_2_2() {
        let mut bytes = vec![0; size_of::<u32>()]; // Name
        bytes.extend(b"\x01\0\0\0\xE9");
        bytes.extend([0; 64]); // The rest of the entry

        let language = Language::read(bytes.as_slice(), InnoVersion::new(4, 2, 1, 0)).unwrap();

        assert_eq!(language.language_name(), "é");
    }

    #[rstest]
    #[case::russian(0x0419, b"\xCB\xE8\xF6\xE5\xED\xE7\xE8\xFF", "Лицензия")]
    #[case::czech(0x0405, b"\xC8e\x9Atina", "Čeština")]
    #[case::french(0x040C, b"Fran\xE7ais", "Français")]
    #[case::unknown(0xFFFF, b"Caf\xE9", "Café")]
    fn ansi_text_in_a_unicode_installer_uses_the_codepage_of_the_language_id(
        #[case] id: u32,
        #[case] text: &[u8],
        #[case] expected: &str,
    ) {
        let version = InnoVersion::new_with_variant(5, 3, 4, 0, VersionVariant::UNICODE);

        let language = read_with_id(id, &[], text, 0, version);

        assert_eq!(language.license_text(), expected);
        assert_eq!(language.info_before(), expected);
        assert_eq!(language.info_after(), expected);
    }

    #[rstest]
    #[case::czech(0x0405, WINDOWS_1250)]
    #[case::russian(0x0419, WINDOWS_1251)]
    #[case::english(0x0409, WINDOWS_1252)]
    #[case::egyptian_arabic(0x0C01, WINDOWS_1256)]
    #[case::japanese(0x0411, SHIFT_JIS)]
    #[case::simplified_chinese(0x0804, GBK)]
    #[case::traditional_chinese(0x0404, BIG5)]
    #[case::serbian_latin(0x081A, WINDOWS_1250)]
    #[case::serbian_cyrillic(0x0C1A, WINDOWS_1251)]
    #[case::none(0, WINDOWS_1252)]
    fn the_codepage_comes_from_the_language_id_when_none_is_given(
        #[case] id: u32,
        #[case] expected: &'static Encoding,
    ) {
        // A script could set `LanguageCodePage` to 0 to offer a language on every system
        assert_eq!(read_with_id(id, &[], &[], 0, ANSI).codepage(), expected);
        assert_eq!(
            read_with_id(id, &[], &[], 1257, ANSI).codepage().name(),
            "windows-1257"
        );
    }

    #[test]
    fn the_codepage_comes_from_the_language_id_before_4_2_2() {
        let mut bytes = vec![0; size_of::<u32>()]; // Name
        bytes.extend(b"\x07\0\0\0\xC8e\x9Atina");
        bytes.extend([0; 8 * size_of::<u32>()]); // Fonts, data and texts
        bytes.extend(0x0405_u32.to_le_bytes()); // Language ID
        bytes.extend([0; 4 * size_of::<u32>()]); // Font sizes

        let mut reader = bytes.as_slice();
        let language = Language::read(&mut reader, InnoVersion::new(4, 2, 1, 0)).unwrap();

        assert!(reader.is_empty(), "{} bytes were not read", reader.len());
        assert_eq!(language.codepage(), WINDOWS_1250);
        assert_eq!(language.language_name(), "Čeština");
    }

    #[rstest]
    #[case(ANSI)]
    #[case(UNICODE)]
    fn data_is_a_character_per_byte(#[case] version: InnoVersion) {
        let language = read(&[b'I', 0x00, 0x81, 0xFF], &[], 0, version);

        assert_eq!(language.data(), "I\0\u{81}\u{FF}");
    }
}
