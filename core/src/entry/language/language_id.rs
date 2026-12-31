use encoding_rs::{
    BIG5, EUC_KR, Encoding, GBK, SHIFT_JIS, WINDOWS_874, WINDOWS_1250, WINDOWS_1251, WINDOWS_1252,
    WINDOWS_1253, WINDOWS_1254, WINDOWS_1255, WINDOWS_1256, WINDOWS_1257, WINDOWS_1258,
};

/// Returns the ANSI codepage that Windows uses by default for the language with this ID.
///
/// These are the values of `GetLocaleInfo` with `LOCALE_IDEFAULTANSICODEPAGE`, except that Kazakh
/// (0x043F) has Windows-1251, as in innoextract. Windows now treats it as having no ANSI codepage.
///
/// Languages that have none, and IDs that are not known, have Windows-1252.
///
/// <https://github.com/dscharrer/innoextract/blob/1.9/src/setup/language.cpp#L51>
pub const fn default_codepage(language_id: u32) -> &'static Encoding {
    match language_id {
        0x041E => WINDOWS_874,
        0x0411 => SHIFT_JIS,
        0x0804 | 0x1004 => GBK,
        0x0412 => EUC_KR,
        0x0404 | 0x0C04 | 0x1404 => BIG5,
        0x0405 | 0x040E | 0x0415 | 0x0418 | 0x041A | 0x041B | 0x041C | 0x0424 | 0x0442 | 0x0818
        | 0x081A | 0x101A | 0x141A | 0x181A | 0x241A | 0x2C1A => WINDOWS_1250,
        0x0402 | 0x0419 | 0x0422 | 0x0423 | 0x0428 | 0x042F | 0x043F | 0x0440 | 0x0444 | 0x0450
        | 0x046D | 0x0485 | 0x0819 | 0x082C | 0x0843 | 0x0C1A | 0x1C1A | 0x201A | 0x281A
        | 0x301A => WINDOWS_1251,
        0x0408 => WINDOWS_1253,
        0x041F | 0x042C | 0x0443 => WINDOWS_1254,
        0x040D => WINDOWS_1255,
        0x0401 | 0x0420 | 0x0429 | 0x045F | 0x0480 | 0x048C | 0x0492 | 0x0801 | 0x0820 | 0x0846
        | 0x0859 | 0x0C01 | 0x1001 | 0x1401 | 0x1801 | 0x1C01 | 0x2001 | 0x2401 | 0x2801
        | 0x2C01 | 0x3001 | 0x3401 | 0x3801 | 0x3C01 | 0x4001 => WINDOWS_1256,
        0x0425..=0x0427 => WINDOWS_1257,
        0x042A => WINDOWS_1258,
        _ => WINDOWS_1252,
    }
}
