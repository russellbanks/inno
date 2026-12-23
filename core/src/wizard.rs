use std::{fmt, io};

use zerocopy::LE;

use super::{
    header::{Compression, Header, HeaderFlags},
    read::ReadBytesExt,
    version::InnoVersion,
};

#[derive(Default)]
pub struct Wizard {
    images: Vec<Vec<u8>>,
    small_images: Vec<Vec<u8>>,
    back_images: Vec<Vec<u8>>,
    images_dynamic_dark: Vec<Vec<u8>>,
    small_images_dynamic_dark: Vec<Vec<u8>>,
    back_images_dynamic_dark: Vec<Vec<u8>>,
    decompressor_dll: Vec<u8>,
    decrypt_dll: Vec<u8>,
    seven_zip_dll: Vec<u8>,
}

impl Wizard {
    pub fn read<R>(mut reader: R, header: &Header, version: InnoVersion) -> io::Result<Self>
    where
        R: io::Read,
    {
        let mut wizard = Self {
            images: Self::read_images(&mut reader, version)?,
            ..Self::default()
        };

        if version >= 2 || version.is_isx() {
            wizard.small_images = Self::read_images(&mut reader, version)?;
        }

        if version >= (6, 7) {
            wizard.back_images = Self::read_images(&mut reader, version)?;
        }

        if version >= (6, 6) {
            wizard.images_dynamic_dark = Self::read_images(&mut reader, version)?;
            wizard.small_images_dynamic_dark = Self::read_images(&mut reader, version)?;
        }

        if version >= (6, 7) {
            wizard.back_images_dynamic_dark = Self::read_images(&mut reader, version)?;
        }

        if header.compression() == Compression::BZip2
            || (header.compression() == Compression::LZMA1 && version == (4, 1, 5))
            || (header.compression() == Compression::Zlib && version >= (4, 2, 6))
        {
            wizard.decompressor_dll = reader.read_raw_pascal_string()?;
        }

        // Inno Setup 6.4 replaced ISCrypt.dll with built-in encryption
        if version < (6, 4) && header.flags.contains(HeaderFlags::ENCRYPTION_USED) {
            wizard.decrypt_dll = reader.read_raw_pascal_string()?;
        }

        // From 6.5, `ArchiveExtraction=enhanced`, `enhanced/nopassword` or `full` bundles one of
        // Inno Setup's 7-Zip libraries, and the header names it.
        // https://github.com/jrsoftware/issrc/blob/is-6_5_0/Projects/Src/Compiler.SetupCompiler.pas#L6989
        if header
            .seven_zip_library_name()
            .is_some_and(|name| !name.is_empty())
        {
            wizard.seven_zip_dll = reader.read_raw_pascal_string()?;
        }

        Ok(wizard)
    }

    fn read_images<R>(mut reader: R, version: InnoVersion) -> io::Result<Vec<Vec<u8>>>
    where
        R: io::Read,
    {
        let count = if version >= (5, 6) {
            reader.read_i32::<LE>()?
        } else {
            1
        };

        if count == -1 {
            return Ok(Vec::new());
        }

        let mut images = (0..count)
            .map(|_| reader.read_raw_pascal_string())
            .collect::<io::Result<Vec<_>>>()?;

        if version < (5, 6) && images.first().is_some_and(Vec::is_empty) {
            images.clear();
        }

        Ok(images)
    }

    /// Returns the images used in the [Wizard].
    #[must_use]
    #[inline]
    pub fn images(&self) -> &[Vec<u8>] {
        &self.images
    }

    /// Returns the small images used in the [Wizard].
    #[must_use]
    #[inline]
    pub fn small_images(&self) -> &[Vec<u8>] {
        &self.small_images
    }

    /// Returns the back images used in the [Wizard].
    #[must_use]
    #[inline]
    pub fn back_images(&self) -> &[Vec<u8>] {
        &self.back_images
    }

    /// Returns the dynamic dark variant images used in the [Wizard].
    #[must_use]
    #[inline]
    pub fn images_dynamic_dark(&self) -> &[Vec<u8>] {
        &self.images_dynamic_dark
    }

    /// Returns the dynamic dark variant small images used in the [Wizard].
    #[must_use]
    #[inline]
    pub fn small_images_dynamic_dark(&self) -> &[Vec<u8>] {
        &self.small_images_dynamic_dark
    }

    /// Returns the dynamic dark variant back images used in the [Wizard].
    #[must_use]
    #[inline]
    pub fn back_images_dynamic_dark(&self) -> &[Vec<u8>] {
        &self.back_images_dynamic_dark
    }

    /// Returns the decompressor DLL, if present.
    #[must_use]
    #[inline]
    pub fn decompressor_dll(&self) -> &[u8] {
        &self.decompressor_dll
    }

    /// Returns the decrypt DLL, if present.
    #[must_use]
    #[inline]
    pub fn decrypt_dll(&self) -> &[u8] {
        &self.decrypt_dll
    }

    /// Returns the 7-Zip library that Inno Setup 6.5 and later bundle for extracting archives
    /// when the script sets `ArchiveExtraction` to `enhanced`, `enhanced/nopassword` or `full`.
    ///
    /// Empty if the installer does not bundle one. [`Header::seven_zip_library_name`] gives its
    /// file name.
    #[doc(alias = "SevenZipDLL")]
    #[must_use]
    #[inline]
    pub fn seven_zip_dll(&self) -> &[u8] {
        &self.seven_zip_dll
    }
}

impl fmt::Debug for Wizard {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        // Create a best-fit debug representation without dumping the image's bytes.
        f.debug_struct("Wizard")
            .field(
                "Images (image lengths)",
                &self.images().iter().map(Vec::len).collect::<Vec<_>>(),
            )
            .field(
                "SmallImages (image lengths)",
                &self.small_images().iter().map(Vec::len).collect::<Vec<_>>(),
            )
            .field(
                "BackImages (image lengths)",
                &self.back_images().iter().map(Vec::len).collect::<Vec<_>>(),
            )
            .field(
                "Images Dynamic Dark (image lengths)",
                &self
                    .images_dynamic_dark()
                    .iter()
                    .map(Vec::len)
                    .collect::<Vec<_>>(),
            )
            .field(
                "SmallImages Dynamic Dark (image lengths)",
                &self
                    .small_images_dynamic_dark()
                    .iter()
                    .map(Vec::len)
                    .collect::<Vec<_>>(),
            )
            .field(
                "BackImages Dynamic Dark (image lengths)",
                &self
                    .back_images_dynamic_dark()
                    .iter()
                    .map(Vec::len)
                    .collect::<Vec<_>>(),
            )
            .field("DecompressorDLL (length)", &self.decompressor_dll().len())
            .field("DecryptDLL (length)", &self.decrypt_dll().len())
            .field("SevenZipDLL (length)", &self.seven_zip_dll().len())
            .finish()
    }
}

#[cfg(test)]
mod tests {
    use super::Wizard;
    use crate::{header::Header, version::InnoVersion};

    /// The six image lists a 6.7 installer writes, each empty, followed by
    /// `rest`.
    fn stream(rest: &[u8]) -> Vec<u8> {
        let mut stream = [0_u8; 6 * 4].to_vec();
        stream.extend_from_slice(rest);
        stream
    }

    #[test]
    fn a_bundled_7zip_library_is_read_after_the_images() {
        let mut header = Header::default();
        header.set_seven_zip_library_name("is7zxa.dll");

        let mut dll = 3_u32.to_le_bytes().to_vec();
        dll.extend_from_slice(b"MZ!");
        let stream = stream(&dll);

        let mut reader = stream.as_slice();
        let wizard = Wizard::read(&mut reader, &header, InnoVersion::new(7, 1, 1, 0)).unwrap();
        assert_eq!(wizard.seven_zip_dll(), b"MZ!");
        assert!(reader.is_empty());
    }

    #[test]
    fn without_a_7zip_library_nothing_more_is_read() {
        let stream = stream(b"next");

        let mut reader = stream.as_slice();
        let wizard = Wizard::read(
            &mut reader,
            &Header::default(),
            InnoVersion::new(7, 1, 1, 0),
        )
        .unwrap();
        assert!(wizard.seven_zip_dll().is_empty());
        assert_eq!(reader, b"next");
    }
}
