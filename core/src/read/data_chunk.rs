use std::{
    fmt,
    io::{self, Chain, Cursor, Error, ErrorKind, Read, Take},
};

use bzip2::read::BzDecoder;
use flate2::read::ZlibDecoder;
use lzma_rust2::{DICT_SIZE_MAX, Lzma2Reader, LzmaReader};
use zerocopy::{KnownLayout, TryFromBytes};

use crate::{
    ReadBytesExt,
    error::{InnoError, InnoResult},
    header::Compression,
    lzma_stream_header::LzmaStreamHeader,
    read::{DataSource, chunk::Chunk},
};

/// Magic bytes at the start of each data chunk.
///
/// <https://github.com/jrsoftware/issrc/blob/is-6_7_3/Projects/Src/Shared.Struct.pas#L41>
#[derive(Clone, Copy, TryFromBytes, KnownLayout)]
#[repr(u32)]
pub enum ZlibID {
    Magic = u32::from_le_bytes(*b"zlb\x1a"),
}

impl ZlibID {
    pub fn try_read_from_io<R>(mut src: R) -> InnoResult<Self>
    where
        Self: Sized,
        R: Read,
    {
        let mut magic = [0; size_of::<Self>()];
        src.read_exact(&mut magic)?;
        Self::try_read_from_bytes(&magic).map_err(|_| InnoError::InvalidChunkMagic(magic))
    }

    /// Returns the magic as a static string slice.
    #[must_use]
    #[inline]
    pub const fn as_str(self) -> &'static str {
        "zlb\u{1a}"
    }
}

impl fmt::Display for ZlibID {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        fmt::Display::fmt(self.as_str(), f)
    }
}

/// A reader for a single data chunk in the Inno Setup data stream.
///
/// Data chunks use a different format from the header streams: they start with
/// a 4-byte magic (`zlb\x1a`) followed by raw compressed data (no CRC32-checked
/// block layer).
pub enum DataChunkReader<R: Read> {
    Stored(Take<R>),
    Zlib(ZlibDecoder<Take<R>>),
    Bzip2(BzDecoder<Take<R>>),
    Lzma1(Box<LzmaReader<Lzma1Bytes<R>>>),
    Lzma2(Box<Lzma2Reader<Take<R>>>),
}

/// An LZMA1 chunk's compressed bytes, with the range coder's first bytes put
/// back in front after [`read_lzma1_start`] has checked them.
type Lzma1Bytes<R> = Chain<Cursor<[u8; RANGE_CODER_INIT]>, Take<R>>;

/// The bytes the range coder reads when an LZMA1 decoder starts: a zero, then
/// the first 32 bits of code.
const RANGE_CODER_INIT: usize = 5;

/// The largest LZMA1 properties byte: `(pb * 5 + lp) * 9 + lc` with `pb` and
/// `lp` at most 4 and `lc` at most 8.
const LZMA1_PROPS_MAX: u8 = (4 * 5 + 4) * 9 + 8;

/// Reads the LZMA1 stream header and the range coder's first bytes, and checks
/// everything that [`LzmaReader::new_with_props`] would refuse.
///
/// That refusal drops the reader it was given, and the source with it, so
/// checking first is what lets a corrupt LZMA1 chunk give the source back.
fn read_lzma1_start<R: Read>(
    reader: &mut R,
) -> io::Result<(LzmaStreamHeader, [u8; RANGE_CODER_INIT])> {
    let header = reader.read_t::<LzmaStreamHeader>()?;
    if header.props() > LZMA1_PROPS_MAX {
        return Err(Error::new(
            ErrorKind::InvalidData,
            "invalid LZMA properties",
        ));
    }
    if header.dictionary_size() > DICT_SIZE_MAX {
        return Err(Error::new(
            ErrorKind::InvalidData,
            "invalid LZMA dictionary size",
        ));
    }

    let mut range_coder = [0; RANGE_CODER_INIT];
    reader.read_exact(&mut range_coder)?;
    if range_coder[0] != 0 {
        return Err(Error::new(
            ErrorKind::InvalidData,
            "the LZMA stream does not start with a zero byte",
        ));
    }

    Ok((header, range_coder))
}

/// Read a 1-byte LZMA2 properties header and decode it into a raw dictionary
/// size in bytes, following the xz LZMA2 filter property encoding.
fn read_lzma2_dict_size<R: Read>(reader: &mut R) -> io::Result<u32> {
    let prop = reader.read_u8()?;
    if prop > 40 {
        return Err(Error::new(
            ErrorKind::InvalidData,
            "invalid LZMA2 dictionary size",
        ));
    }
    Ok(if prop == 40 {
        u32::MAX
    } else {
        let base = 2 | u32::from(prop & 1);
        base << (u32::from(prop) / 2 + 11)
    })
}

/// Returns the error for a source that an earlier failure took with it.
pub fn source_lost() -> Error {
    Error::other(
        "the installer's data can no longer be read, because opening an earlier chunk failed \
         part way",
    )
}

impl<R: DataSource> DataChunkReader<R> {
    /// Open a data chunk for reading.
    ///
    /// Positions the source at the chunk, which is `chunk.start_offset()`
    /// into the slice the chunk begins in, validates the chunk magic, and
    /// sets up the appropriate decompression.
    ///
    /// The source is taken from `source` only once the chunk has opened, so
    /// that after an error it is still there to open the next chunk with.
    pub fn new(source: &mut Option<R>, chunk: &Chunk) -> InnoResult<Self> {
        let reader = source.as_mut().ok_or_else(source_lost)?;

        if chunk.is_encrypted() {
            // We can't read encrypted chunks
            return Err(InnoError::Encrypted);
        }

        // Seek to the chunk position in the data stream
        reader.seek_to(chunk.first_slice(), chunk.start_offset())?;

        // Read and validate the magic
        ZlibID::try_read_from_io(&mut *reader)?;

        // Limit reads to the compressed chunk size
        let mut chunk_reader = source
            .take()
            .unwrap_or_else(|| unreachable!())
            .take(chunk.original_size());

        match chunk.compression() {
            Compression::Stored => Ok(Self::Stored(chunk_reader)),
            Compression::Zlib => Ok(Self::Zlib(ZlibDecoder::new(chunk_reader))),
            Compression::BZip2 => Ok(Self::Bzip2(BzDecoder::new(chunk_reader))),
            Compression::LZMA1 => {
                let (header, range_coder) = match read_lzma1_start(&mut chunk_reader) {
                    Ok(start) => start,
                    Err(error) => {
                        *source = Some(chunk_reader.into_inner());
                        return Err(error.into());
                    }
                };
                // Everything this could fail on has been checked above.
                let lzma = LzmaReader::new_with_props(
                    Cursor::new(range_coder).chain(chunk_reader),
                    u64::MAX,
                    header.props(),
                    header.dictionary_size(),
                    None,
                )
                .map_err(|err| Error::new(ErrorKind::InvalidData, err))?;
                Ok(Self::Lzma1(Box::new(lzma)))
            }
            Compression::LZMA2 => {
                let dict_size = match read_lzma2_dict_size(&mut chunk_reader) {
                    Ok(dict_size) => dict_size,
                    Err(error) => {
                        *source = Some(chunk_reader.into_inner());
                        return Err(error.into());
                    }
                };
                Ok(Self::Lzma2(Box::new(Lzma2Reader::new(
                    chunk_reader,
                    dict_size,
                    None,
                ))))
            }
        }
    }

    /// Gets a reference to the underlying reader.
    ///
    /// It is inadvisable to directly read from the underlying reader.
    #[must_use]
    pub fn get_ref(&self) -> &Take<R> {
        match self {
            Self::Stored(reader) => reader,
            Self::Zlib(reader) => reader.get_ref(),
            Self::Bzip2(reader) => reader.get_ref(),
            Self::Lzma1(reader) => reader.inner().get_ref().1,
            Self::Lzma2(reader) => reader.inner(),
        }
    }

    /// Gets a mutable reference to the underlying reader.
    ///
    /// It is inadvisable to directly read from the underlying reader.
    #[must_use]
    pub fn get_mut(&mut self) -> &mut Take<R> {
        match self {
            Self::Stored(reader) => reader,
            Self::Zlib(reader) => reader.get_mut(),
            Self::Bzip2(reader) => reader.get_mut(),
            Self::Lzma1(reader) => reader.inner_mut().get_mut().1,
            Self::Lzma2(reader) => reader.inner_mut(),
        }
    }

    /// Consumes this data chunk reader, returning the underlying reader.
    #[must_use]
    pub fn into_inner(self) -> Take<R> {
        match self {
            Self::Stored(reader) => reader,
            Self::Zlib(reader) => reader.into_inner(),
            Self::Bzip2(reader) => reader.into_inner(),
            Self::Lzma1(reader) => reader.into_inner().into_inner().1,
            Self::Lzma2(reader) => reader.into_inner(),
        }
    }
}

impl<R: Read> Read for DataChunkReader<R> {
    fn read(&mut self, buf: &mut [u8]) -> io::Result<usize> {
        match self {
            Self::Stored(reader) => reader.read(buf),
            Self::Zlib(reader) => reader.read(buf),
            Self::Bzip2(reader) => reader.read(buf),
            Self::Lzma1(reader) => reader.read(buf),
            Self::Lzma2(reader) => reader.read(buf),
        }
    }
}

#[cfg(test)]
mod tests {
    use std::io::{Cursor, Read};

    use bzip2::read::BzEncoder;
    use rstest::rstest;

    use super::DataChunkReader;
    use crate::{
        header::Compression,
        read::{Embedded, chunk::Chunk},
    };

    /// A payload that spans several bzip2 blocks and does not compress to
    /// nothing.
    fn payload() -> Vec<u8> {
        (0..300_000_u32)
            .map(|i| (i.wrapping_mul(2_654_435_761) >> 24) as u8)
            .collect()
    }

    /// Lays out a BZip2 data chunk as Inno Setup writes it, followed by
    /// `trailing`, and returns the bytes and the chunk describing them.
    fn bzip2_chunk(payload: &[u8], trailing: &[u8]) -> (Vec<u8>, Chunk) {
        let mut compressed = Vec::new();
        BzEncoder::new(payload, bzip2::Compression::best())
            .read_to_end(&mut compressed)
            .unwrap();

        let chunk = Chunk {
            original_size: compressed.len() as u64,
            compression: Compression::BZip2,
            ..Chunk::default()
        };

        let mut data = b"zlb".to_vec();
        data.extend_from_slice(&compressed);
        data.extend_from_slice(trailing);
        (data, chunk)
    }

    #[test]
    fn a_bzip2_chunk_decodes_to_its_payload() {
        let payload = payload();
        let (data, chunk) = bzip2_chunk(&payload, &[]);

        let mut reader =
            DataChunkReader::new(&mut Some(Embedded::new(Cursor::new(data), 0)), &chunk).unwrap();
        let mut out = Vec::new();
        reader.read_to_end(&mut out).unwrap();
        assert!(
            out == payload,
            "decoded {} bytes, expected {}",
            out.len(),
            payload.len()
        );
    }

    #[test]
    fn a_bzip2_chunk_ends_at_its_boundary() {
        // The next chunk's magic follows in a real installer.
        let payload = payload();
        let (data, chunk) = bzip2_chunk(&payload, b"zlb and whatever comes next");

        let mut reader =
            DataChunkReader::new(&mut Some(Embedded::new(Cursor::new(data), 0)), &chunk).unwrap();
        let mut out = Vec::new();
        reader.read_to_end(&mut out).unwrap();
        assert!(
            out == payload,
            "decoded {} bytes, expected {}",
            out.len(),
            payload.len()
        );
    }

    /// `hello, lzma`, as liblzma compresses it to raw LZMA1 with a 4 KiB
    /// dictionary and `lc=3 lp=0 pb=2`, which is properties byte `0x5d`.
    const LZMA1_HELLO: [u8; 21] = [
        0x00, 0x34, 0x19, 0x49, 0xee, 0x8d, 0xef, 0x8c, 0x6a, 0x57, 0x93, 0xf0, 0xc5, 0x53, 0xd9,
        0x65, 0xff, 0xfd, 0x9b, 0xa0, 0x00,
    ];

    /// The LZMA1 stream header for [`LZMA1_HELLO`].
    const LZMA1_HEADER: [u8; 5] = [0x5d, 0x00, 0x10, 0x00, 0x00];

    /// Lays out an LZMA1 data chunk holding `stream`, which starts with its
    /// stream header.
    fn lzma1_chunk(stream: &[u8]) -> (Vec<u8>, Chunk) {
        let chunk = Chunk {
            original_size: stream.len() as u64,
            compression: Compression::LZMA1,
            ..Chunk::default()
        };

        let mut data = b"zlb\x1a".to_vec();
        data.extend_from_slice(stream);
        (data, chunk)
    }

    #[test]
    fn an_lzma1_chunk_decodes_to_its_payload() {
        let (data, chunk) = lzma1_chunk(&[&LZMA1_HEADER[..], &LZMA1_HELLO].concat());

        let mut reader =
            DataChunkReader::new(&mut Some(Embedded::new(Cursor::new(data), 0)), &chunk).unwrap();
        let mut out = Vec::new();
        reader.read_to_end(&mut out).unwrap();
        assert_eq!(out, b"hello, lzma");
    }

    #[rstest]
    #[case::properties_out_of_range([&[0xe1][..], &LZMA1_HEADER[1..], &LZMA1_HELLO].concat())]
    #[case::dictionary_too_large(
        [&[0x5d, 0xff, 0xff, 0xff, 0xff][..], &LZMA1_HELLO].concat()
    )]
    #[case::range_coder_not_starting_with_zero(
        [&LZMA1_HEADER[..], &[0x01], &LZMA1_HELLO[1..]].concat()
    )]
    #[case::stream_cut_short([&LZMA1_HEADER[..], &LZMA1_HELLO[..2]].concat())]
    fn a_corrupt_lzma1_chunk_leaves_the_source_for_the_next_chunk(#[case] stream: Vec<u8>) {
        let (mut data, corrupt) = lzma1_chunk(&stream);
        let stored = Chunk {
            start_offset: data.len() as u64,
            original_size: 5,
            ..Chunk::default()
        };
        data.extend_from_slice(b"zlb\x1ahello");

        let mut source = Some(Embedded::new(Cursor::new(data), 0));
        assert!(DataChunkReader::new(&mut source, &corrupt).is_err());
        assert!(source.is_some(), "the source went with the corrupt chunk");

        let mut out = Vec::new();
        DataChunkReader::new(&mut source, &stored)
            .unwrap()
            .read_to_end(&mut out)
            .unwrap();
        assert_eq!(out, b"hello");
    }
}
