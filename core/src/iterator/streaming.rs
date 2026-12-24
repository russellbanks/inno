use std::{
    collections::VecDeque,
    fmt, io,
    io::{Read, Seek},
};

use flate2::{Decompress, FlushDecompress, Status};

#[cfg(test)]
use crate::entry::checksum::Checksum;
use crate::{
    Inno, Source,
    entry::{
        CompressionFilter,
        checksum::{ChecksumHasher, ChecksumMismatchError},
    },
    error::InnoResult,
    iterator::{
        ExtractEntry,
        files_reader::{FilesReader, Watched},
    },
    read::{Embedded, chunk::Chunk},
};

/// How much is read and filtered at a time. Has to be the filters' own block,
/// since their boundary rule is expressed in it.
const BLOCK: usize = CompressionFilter::BLOCK_SIZE;

fn new_block() -> Box<[u8; BLOCK]> {
    vec![0; BLOCK]
        .into_boxed_slice()
        .try_into()
        .unwrap_or_else(|_| unreachable!())
}

/// A checksum failure has to reach the caller through [`Read`], which carries
/// only an [`io::Error`].
pub(super) fn mismatch_to_io(error: ChecksumMismatchError) -> io::Error {
    io::Error::new(io::ErrorKind::InvalidData, error)
}

/// An iterator over matching files that hands out a reader for each, rather
/// than the file's bytes.
///
/// This is a lending iterator: the reader borrows the iterator, so only one can
/// exist at a time and [`Iterator`] cannot express it.
pub struct StreamingFiles<'reader, R: Read + Seek> {
    reader: FilesReader<'reader, R>,
    /// In the order the installer records them, which is the order a caller
    /// correlating results with anything else derived from that list expects.
    entries: VecDeque<ExtractEntry>,
    /// The chunk the reader is positioned in, so an entry in a different one
    /// re-points it rather than seeking inside the wrong chunk.
    ///
    /// Cleared when opening, skipping through or reading the chunk fails,
    /// because the decoder may have stopped part way through a read and its
    /// position no longer matches `current_position`. The next entry then
    /// opens the chunk again, as Setup does with `FNeedReset`, unless
    /// `failure` shows that the chunk is broken before that entry ends.
    chunk: Option<Chunk>,
    /// The last failure to skip through or read a chunk.
    failure: Option<ChunkFailure>,
    current_position: u64,
    block: Box<[u8; BLOCK]>,
    /// The part of `block` that has been read from the chunk but not yet handed
    /// to the caller.
    block_start: usize,
    block_end: usize,
}

/// Where skipping through or reading a chunk failed.
///
/// Opening the chunk again lets the entries after a failure recover from one
/// that does not recur, such as a read that timed out. A fault in the data
/// recurs, and the entries after it would each decode the chunk again up to
/// it. So once a chunk that was opened again fails in a read that asked for
/// some of the bytes the earlier failed read asked for, it is taken as broken
/// somewhere in the bytes both asked for. A failure before or past those bytes
/// is a new one, and a read that gets past them shows the failure did not
/// recur, and clears it.
///
/// A decoder drops what it had of a read that fails, so the fault can be
/// anywhere in those bytes. An entry that ends past them fails at once. One
/// that ends within them may end before the fault, so it is tried.
///
/// No read asks for more than a [`BLOCK`], so these are close enough together
/// that a failure elsewhere in the chunk is not mistaken for the same one.
///
/// Only a fault in the data is recorded. A failure to get the data from the
/// source, such as a read that timed out, can happen in the same place again
/// while the source is still down, and says nothing about the data. So a
/// failure counts only if the source did not fail, as [`Watched`] notes, and
/// the decoder did not run out of memory, which can be freed between one entry
/// and the next. After any other failure, the chunk is opened again for every
/// entry.
struct ChunkFailure {
    chunk: Chunk,
    /// Everything before this offset in the chunk had arrived.
    from: u64,
    /// The failed read asked for everything from `from` up to this offset.
    /// Once the chunk is broken, these are where both failed reads asked for,
    /// so the fault lies between them.
    to: u64,
    /// Set once the chunk has failed twice, with the second error.
    broken: Option<(io::ErrorKind, String)>,
}

impl ChunkFailure {
    /// Returns the error for an entry that ends past where the chunk broke, if
    /// `chunk` is that chunk.
    fn refuse(&self, chunk: &Chunk, end: u64) -> Option<io::Error> {
        let (kind, message) = self.broken.as_ref()?;
        (self.chunk == *chunk && end >= self.to).then(|| {
            io::Error::new(
                *kind,
                format!(
                    "the chunk this file is in breaks before byte {}, where reading the files \
                     before it failed: {message}",
                    self.to
                ),
            )
        })
    }
}

impl<'reader, R: Read + Seek> StreamingFiles<'reader, R> {
    pub(crate) fn new<P>(inno: &'reader mut Inno<R>, mut predicate: P) -> Self
    where
        P: FnMut(&ExtractEntry) -> bool,
    {
        // Entry order, and not sorted into chunks: it is the only order a
        // caller can predict, so it is what a caller pairing these against the
        // file entries can rely on. Inno Setup writes each file's data into a
        // chunk as it walks the entries, so an offset within a chunk does not
        // decrease along this order and the reader still only moves forward.
        // A sequence rather than a set, because two entries can name one
        // location and a set keyed on order would drop the second.
        let mut entries = VecDeque::new();

        for (index, file) in inno.file_entries().iter().enumerate() {
            let Some(location) = inno.file_locations().get(file.location() as usize) else {
                continue;
            };

            let extract_entry = ExtractEntry::new(index, file.clone(), *location);

            if predicate(&extract_entry) {
                entries.push_back(extract_entry);
            }
        }

        // `SetupLoader` refuses a negative data offset.
        let data_offset = inno
            .inner
            .setup_loader
            .data_offset()
            .try_into()
            .unwrap_or_else(|_| unreachable!());

        let source = match inno.slices.as_mut() {
            Some(slices) => Source::Slices(slices),
            None => Source::Embedded(Embedded::new(&mut inno.reader, data_offset)),
        };

        Self {
            reader: FilesReader::Source(Some(Watched::new(source))),
            entries,
            chunk: None,
            failure: None,
            current_position: 0,
            block: new_block(),
            block_start: 0,
            block_end: 0,
        }
    }

    /// Builds an iterator that reads straight from `reader`, which stands in
    /// for the decompressed chunk, so that a [`FileReader`] can be exercised
    /// without an installer to open.
    #[cfg(test)]
    pub(super) fn over(reader: &'reader mut R) -> Self {
        Self {
            reader: FilesReader::Source(Some(Watched::new(Source::Embedded(Embedded::new(
                reader, 0,
            ))))),
            entries: VecDeque::new(),
            chunk: None,
            failure: None,
            current_position: 0,
            block: new_block(),
            block_start: 0,
            block_end: 0,
        }
    }

    /// Queues `entry` to be read after those already queued.
    #[cfg(test)]
    pub(super) fn push(&mut self, entry: ExtractEntry) {
        self.entries.push_back(entry);
    }

    /// Returns the number of entries still to be yielded.
    #[must_use]
    pub fn len(&self) -> usize {
        self.entries.len()
    }

    /// Returns `true` if there are no entries left to yield.
    #[must_use]
    pub fn is_empty(&self) -> bool {
        self.len() == 0
    }

    /// Advances to the next matching file, returning a reader over its bytes.
    ///
    /// The reader borrows this iterator, so the previous one must be dropped
    /// first. Whatever it left unread is skipped here.
    #[allow(clippy::should_implement_trait)]
    pub fn next(&mut self) -> Option<InnoResult<(ExtractEntry, FileReader<'_, 'reader, R>)>> {
        let entry = self.entries.pop_front()?;

        let file = entry.file_location().file();
        let target_offset = file.offset();
        let chunk = *entry.file_location().chunk();

        // Already counted in `current_position` when it left the chunk.
        self.block_start = 0;
        self.block_end = 0;

        if let Some(error) = self
            .failure
            .as_ref()
            .and_then(|failure| failure.refuse(&chunk, target_offset.saturating_add(file.size())))
        {
            return Some(Err(error.into()));
        }

        // A chunk cannot seek backwards and the reader may be in a different
        // one, so either case starts that chunk again. Entry order does not go
        // backwards within a chunk on an installer Inno Setup built, so this is
        // one pass per chunk in practice rather than a rewind per entry.
        if self.chunk != Some(chunk) || target_offset < self.current_position {
            if let Err(err) = self.reader.reinitialize(&chunk) {
                self.chunk = None;
                return Some(Err(err));
            }

            self.chunk = Some(chunk);
            self.current_position = 0;
        }

        if self.current_position < target_offset {
            if let Err(err) = self.skip_to(target_offset) {
                return Some(Err(err.into()));
            }
            self.read_succeeded();
        }

        let filter = file.compression_filter();

        let reader = FileReader {
            // A `ZlibFilter` location is a nested zlib stream rather than a
            // transform of the block, so it is inflated instead of filtered.
            inflate: filter.is_zlib().then(|| Box::new(Decompress::new(true))),
            inflate_ended: false,
            filter,
            hasher: Some(file.checksum().hasher()),
            position: 0,
            location_remaining: file.size(),
            carry: 0,
            files: self,
        };

        Some(Ok((entry, reader)))
    }

    /// Reads through the chunk up to `target`, a [`BLOCK`] at a time.
    ///
    /// `io::copy` would do, but it does not say how much the read that failed
    /// asked for, which [`ChunkFailure`] needs.
    fn skip_to(&mut self, target: u64) -> io::Result<()> {
        while self.current_position < target {
            let count = usize::try_from(target - self.current_position)
                .map_or(BLOCK, |left| left.min(BLOCK));
            let error = match self.reader.read(&mut self.block[..count]) {
                Ok(0) => io::ErrorKind::UnexpectedEof.into(),
                Ok(read) => {
                    self.current_position += read as u64;
                    continue;
                }
                Err(error) if error.kind() == io::ErrorKind::Interrupted => continue,
                Err(error) => error,
            };

            let from = self.current_position;
            self.read_failed(from, from + count as u64, &error);
            return Err(error);
        }

        Ok(())
    }

    /// Fills `block` from `at` onwards with the next of the location, at most
    /// `limit` bytes, returning how many arrived.
    fn fill_block(&mut self, limit: u64, at: usize) -> io::Result<usize> {
        let count = usize::try_from(limit.min((BLOCK - at) as u64)).unwrap_or(BLOCK - at);

        if let Err(error) = self.reader.read_exact(&mut self.block[at..at + count]) {
            let from = self.current_position;
            self.read_failed(from, from + count as u64, &error);
            return Err(error);
        }
        self.current_position += count as u64;
        self.block_start = 0;
        self.block_end = at + count;
        self.read_succeeded();

        Ok(count)
    }

    /// Forgets a failure in the current chunk that reading has now got past,
    /// so a later one there is not taken as the same fault.
    fn read_succeeded(&mut self) {
        if let Some(failure) = &self.failure
            && failure.broken.is_none()
            && self.chunk == Some(failure.chunk)
            && self.current_position >= failure.to
        {
            self.failure = None;
        }
    }

    /// Lets go of the chunk after reading somewhere from `from` to `to` in it
    /// failed, and records the failure as [`ChunkFailure`] describes.
    fn read_failed(&mut self, from: u64, to: u64, error: &io::Error) {
        let in_data = !self.reader.source_failed() && error.kind() != io::ErrorKind::OutOfMemory;
        let Some(chunk) = self.chunk.take() else {
            return;
        };
        if !in_data {
            return;
        }

        self.failure = Some(match self.failure.take() {
            Some(earlier) if earlier.chunk == chunk && earlier.broken.is_some() => earlier,
            Some(earlier) if earlier.chunk == chunk && from < earlier.to && earlier.from < to => {
                ChunkFailure {
                    chunk,
                    from: from.max(earlier.from),
                    to: to.min(earlier.to),
                    broken: Some((error.kind(), error.to_string())),
                }
            }
            _ => ChunkFailure {
                chunk,
                from,
                to,
                broken: None,
            },
        });
    }
}

impl<R: Read + Seek> fmt::Debug for StreamingFiles<'_, R> {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("StreamingFiles")
            .field("remaining", &self.len())
            .field("current_position", &self.current_position)
            .finish_non_exhaustive()
    }
}

/// A reader over one extracted file, filtering and checksumming its bytes as
/// they pass through a fixed block.
pub struct FileReader<'files, 'reader, R: Read + Seek> {
    files: &'files mut StreamingFiles<'reader, R>,
    filter: CompressionFilter,
    /// Set only for a [`CompressionFilter::ZlibFilter`] location.
    inflate: Option<Box<Decompress>>,
    /// Taken at the end of the location, so its absence marks that the checksum
    /// has been verified and nothing more will be read.
    hasher: Option<ChecksumHasher>,
    /// Offset of the next byte within the file: the instruction filters encode
    /// addresses relative to it. Unused on the zlib path.
    position: u64,
    /// Bytes of the location left to take from the chunk.
    location_remaining: u64,
    /// Whether the zlib stream reported its end alongside its final bytes.
    inflate_ended: bool,
    /// Held back from the last block, undecodable until what follows arrives.
    carry: usize,
}

impl<R: Read + Seek> FileReader<'_, '_, R> {
    fn finish(&mut self) -> io::Result<usize> {
        if let Some(hasher) = self.hasher.take() {
            hasher.finish().map_err(mismatch_to_io)?;
        }

        Ok(0)
    }

    fn read_filtered(&mut self, buf: &mut [u8]) -> io::Result<usize> {
        if self.files.block_start == self.files.block_end {
            if self.location_remaining == 0 {
                return self.finish();
            }

            let files = &mut *self.files;

            // The carry goes first, so the scan resumes where it stopped.
            files
                .block
                .copy_within(files.block_end..files.block_end + self.carry, 0);

            let count = files.fill_block(self.location_remaining, self.carry)?;
            self.location_remaining -= count as u64;

            let filled = self.carry + count;
            let decoded = self.filter.decode_block(
                &mut files.block[..filled],
                self.position,
                self.location_remaining == 0,
            );

            self.carry = filled - decoded;
            files.block_end = decoded;
            self.position += decoded as u64;

            if let Some(hasher) = &mut self.hasher {
                hasher.update(&files.block[..decoded]);
            }
        }

        let files = &mut *self.files;
        let count = buf.len().min(files.block_end - files.block_start);
        buf[..count].copy_from_slice(&files.block[files.block_start..files.block_start + count]);
        files.block_start += count;

        Ok(count)
    }

    fn read_inflated(&mut self, buf: &mut [u8]) -> io::Result<usize> {
        if self.inflate_ended {
            return self.finish();
        }

        loop {
            if self.files.block_start == self.files.block_end && self.location_remaining > 0 {
                let count = self.files.fill_block(self.location_remaining, 0)?;
                self.location_remaining -= count as u64;
            }

            let files = &mut *self.files;
            let Some(inflate) = self.inflate.as_mut() else {
                unreachable!()
            };

            let (read_before, written_before) = (inflate.total_in(), inflate.total_out());
            let status = inflate
                .decompress(
                    &files.block[files.block_start..files.block_end],
                    buf,
                    FlushDecompress::None,
                )
                .map_err(|err| io::Error::new(io::ErrorKind::InvalidData, err))?;

            let read = (inflate.total_in() - read_before) as usize;
            let count = (inflate.total_out() - written_before) as usize;
            files.block_start += read;

            if count > 0 {
                // The stream can end on the same call that returns its last
                // bytes, and a caller always reads once more after that. Which
                // branch that read takes cannot be left to the decoder: zlib
                // reports `StreamEnd` again, and miniz_oxide, which is
                // flate2's default backend, returns nothing at all and would
                // fall to the truncation check below.
                self.inflate_ended = matches!(status, Status::StreamEnd);

                if let Some(hasher) = &mut self.hasher {
                    hasher.update(&buf[..count]);
                }
                self.position += count as u64;

                return Ok(count);
            }

            if matches!(status, Status::StreamEnd) {
                break;
            }

            // Room in the buffer and bytes in the block, yet nothing moved:
            // the stream is cut short.
            if read == 0 {
                return Err(io::ErrorKind::UnexpectedEof.into());
            }
        }

        self.finish()
    }
}

impl<R: Read + Seek> Read for FileReader<'_, '_, R> {
    fn read(&mut self, buf: &mut [u8]) -> io::Result<usize> {
        // An empty `buf` would make `read_inflated` see every call as a
        // truncated stream.
        if buf.is_empty() || self.hasher.is_none() {
            return Ok(0);
        }

        if self.inflate.is_some() {
            self.read_inflated(buf)
        } else {
            self.read_filtered(buf)
        }
    }
}

#[cfg(test)]
impl<'files, 'reader, R: Read + Seek> FileReader<'files, 'reader, R> {
    /// Reads a location of `size` bytes from `files`, as
    /// [`StreamingFiles::next`] would have set one up.
    fn over(
        files: &'files mut StreamingFiles<'reader, R>,
        filter: CompressionFilter,
        checksum: Checksum,
        size: u64,
    ) -> Self {
        Self {
            inflate: filter.is_zlib().then(|| Box::new(Decompress::new(true))),
            inflate_ended: false,
            filter,
            hasher: Some(checksum.hasher()),
            position: 0,
            location_remaining: size,
            carry: 0,
            files,
        }
    }
}

impl<R: Read + Seek> fmt::Debug for FileReader<'_, '_, R> {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("FileReader")
            .field("filter", &self.filter)
            .field("position", &self.position)
            .field("location_remaining", &self.location_remaining)
            .field("hasher", &self.hasher)
            .finish_non_exhaustive()
    }
}

#[cfg(test)]
mod tests {
    use std::{
        cell::Cell,
        io::{self, Cursor, Read, Seek, SeekFrom},
        rc::Rc,
    };

    use super::{Checksum, CompressionFilter, FileReader, StreamingFiles};
    use crate::{
        entry::{File, FileLocation, location},
        error::InnoError,
        iterator::ExtractEntry,
        read::chunk::{Chunk, Encryption},
    };

    /// A stored chunk at the start of the data, holding `hello`.
    const DATA: &[u8] = b"zlb\x1ahello";

    fn stored_chunk(start_offset: u64) -> Chunk {
        Chunk {
            start_offset,
            original_size: 5,
            ..Chunk::default()
        }
    }

    /// Queues the `size` bytes at `offset` in `chunk` of [`DATA`] to be read
    /// next.
    fn queue<R: Read + Seek>(
        files: &mut StreamingFiles<'_, R>,
        chunk: Chunk,
        offset: u64,
        size: u64,
    ) {
        queue_from(files, &DATA[4..], chunk, offset, size);
    }

    /// Queues the `size` bytes at `offset` in `chunk`, which holds `contents`,
    /// to be read next.
    fn queue_from<R: Read + Seek>(
        files: &mut StreamingFiles<'_, R>,
        contents: &[u8],
        chunk: Chunk,
        offset: u64,
        size: u64,
    ) {
        let start = usize::try_from(offset).unwrap();
        let end = usize::try_from(offset + size).unwrap().min(contents.len());
        let checksum = Checksum::new_crc32(crc32fast::hash(&contents[start.min(end)..end]));
        let file = location::File {
            offset,
            size,
            checksum,
            compression_filter: CompressionFilter::default(),
        };
        let index = files.entries.len();
        files.entries.push_back(ExtractEntry::new(
            index,
            File::default(),
            FileLocation::new(chunk, file),
        ));
    }

    fn read_next<R: Read + Seek>(files: &mut StreamingFiles<'_, R>) -> Result<Vec<u8>, String> {
        let (_, mut reader) = files.next().unwrap().map_err(|error| error.to_string())?;
        let mut bytes = Vec::new();
        reader
            .read_to_end(&mut bytes)
            .map_err(|error| error.to_string())?;
        Ok(bytes)
    }

    #[test]
    fn a_chunk_that_fails_to_open_does_not_stop_the_files_after_it() {
        let mut data = Cursor::new(DATA);
        let mut files = StreamingFiles::over(&mut data);

        let encrypted = Chunk {
            encryption: Encryption::Arc4Sha1,
            ..stored_chunk(0)
        };
        queue(&mut files, encrypted, 0, 5);
        // Starts at `h`, which is not the magic.
        queue(&mut files, stored_chunk(4), 0, 5);
        queue(&mut files, stored_chunk(0), 0, 5);

        assert!(matches!(files.next(), Some(Err(InnoError::Encrypted))));
        assert!(matches!(
            files.next(),
            Some(Err(InnoError::InvalidChunkMagic(_)))
        ));
        assert_eq!(read_next(&mut files).unwrap(), b"hello");
    }

    /// Hands out at most two bytes a read, and fails the first read that
    /// starts at `fail_at`.
    struct Flaky {
        inner: Cursor<&'static [u8]>,
        fail_at: Option<u64>,
    }

    impl Read for Flaky {
        fn read(&mut self, buf: &mut [u8]) -> io::Result<usize> {
            if self.fail_at == Some(self.inner.position()) {
                self.fail_at = None;
                return Err(io::ErrorKind::TimedOut.into());
            }
            let len = buf.len().min(2);
            self.inner.read(&mut buf[..len])
        }
    }

    impl Seek for Flaky {
        fn seek(&mut self, pos: SeekFrom) -> io::Result<u64> {
            self.inner.seek(pos)
        }
    }

    #[test]
    fn a_failed_read_opens_the_chunk_again_for_the_next_file() {
        // The read of `hel` fails after `he` has left the chunk, so carrying
        // on from there would skip `llo` to reach the next file.
        let mut data = Flaky {
            inner: Cursor::new(DATA),
            fail_at: Some(6),
        };
        let mut files = StreamingFiles::over(&mut data);
        queue(&mut files, stored_chunk(0), 0, 3);
        queue(&mut files, stored_chunk(0), 3, 2);

        assert!(read_next(&mut files).unwrap_err().contains("timed out"));
        assert_eq!(read_next(&mut files).unwrap(), b"lo");
    }

    /// How [`FailsOnPasses`] fails.
    #[derive(Clone, Copy)]
    enum Fault {
        /// The source fails with this kind.
        Source(io::ErrorKind),
        /// The data stops, so the chunk's reading finds it cut short. The read
        /// that reaches the offset gets nothing, as from a decoder, which drops
        /// what it had of a read that fails.
        CutShort,
    }

    /// A stored chunk at the start of the data, which fails once on each pass
    /// in `failures`, at the offset in the chunk paired with it. A pass is
    /// counted each time the chunk is opened.
    struct FailsOnPasses {
        inner: Cursor<Vec<u8>>,
        fault: Fault,
        failures: &'static [(usize, u64)],
        pass: usize,
        failed_this_pass: bool,
    }

    impl FailsOnPasses {
        fn new(contents: &[u8], fault: Fault, failures: &'static [(usize, u64)]) -> Self {
            let mut data = b"zlb\x1a".to_vec();
            data.extend_from_slice(contents);
            Self {
                inner: Cursor::new(data),
                fault,
                failures,
                pass: 0,
                failed_this_pass: false,
            }
        }
    }

    impl Read for FailsOnPasses {
        fn read(&mut self, buf: &mut [u8]) -> io::Result<usize> {
            let mut len = buf.len();
            if !self.failed_this_pass
                && let Some(&(_, offset)) =
                    self.failures.iter().find(|(pass, _)| *pass == self.pass)
            {
                let fail_at = offset + 4;
                let position = self.inner.position();
                let reaches = position + buf.len() as u64 > fail_at;
                match self.fault {
                    Fault::Source(kind) if position == fail_at => {
                        self.failed_this_pass = true;
                        return Err(kind.into());
                    }
                    // Stops short, so that the next read fails.
                    Fault::Source(_) if position < fail_at => {
                        len = len.min(usize::try_from(fail_at - position).unwrap());
                    }
                    Fault::CutShort if position <= fail_at && reaches => {
                        self.failed_this_pass = true;
                        return Ok(0);
                    }
                    _ => {}
                }
            }
            self.inner.read(&mut buf[..len])
        }
    }

    impl Seek for FailsOnPasses {
        fn seek(&mut self, pos: SeekFrom) -> io::Result<u64> {
            let position = self.inner.seek(pos)?;
            if position == 0 {
                self.pass += 1;
                self.failed_this_pass = false;
            }
            Ok(position)
        }
    }

    #[test]
    fn a_failure_that_a_later_read_got_past_is_not_taken_as_a_repeat() {
        // Reading `hel` fails after `he` on the first and third passes.
        let mut data = FailsOnPasses::new(&DATA[4..], Fault::CutShort, &[(1, 2), (3, 2)]);
        let mut files = StreamingFiles::over(&mut data);
        queue(&mut files, stored_chunk(0), 0, 3);
        queue(&mut files, stored_chunk(0), 3, 2);
        queue(&mut files, stored_chunk(0), 0, 3);
        queue(&mut files, stored_chunk(0), 3, 2);

        assert!(read_next(&mut files).is_err());
        // Reads past where the first pass failed.
        assert_eq!(read_next(&mut files).unwrap(), b"lo");
        // Goes back, so the chunk is opened again, and fails in the same place.
        assert!(read_next(&mut files).is_err());
        // The second pass got past that place, so this is not a repeat.
        assert_eq!(read_next(&mut files).unwrap(), b"lo");
    }

    /// A source that is still down when the chunk is opened again fails in the
    /// same place, but that says nothing about the data, whatever kind of error
    /// it fails with.
    #[test]
    fn a_source_failing_twice_in_the_same_place_leaves_the_chunk_to_be_opened_again() {
        use io::ErrorKind::*;

        for kind in [TimedOut, Other, UnexpectedEof, InvalidInput, InvalidData] {
            let mut data = FailsOnPasses::new(&DATA[4..], Fault::Source(kind), &[(1, 2), (2, 2)]);
            let mut files = StreamingFiles::over(&mut data);
            for _ in 0..3 {
                queue(&mut files, stored_chunk(0), 0, 3);
            }

            assert!(read_next(&mut files).is_err(), "{kind:?}");
            assert!(read_next(&mut files).is_err(), "{kind:?}");
            let read = read_next(&mut files).unwrap_or_else(|error| panic!("{kind:?}: {error}"));
            assert_eq!(read, b"hel", "{kind:?}");
        }
    }

    /// Bytes that do not repeat within a block, in a chunk of several blocks.
    fn blocks() -> (Vec<u8>, Chunk) {
        let contents = (0..200_000).map(|i| (i % 251) as u8).collect::<Vec<_>>();
        let chunk = Chunk {
            original_size: contents.len() as u64,
            ..Chunk::default()
        };
        (contents, chunk)
    }

    #[test]
    fn a_failure_past_the_last_one_is_not_taken_as_a_repeat() {
        let (contents, chunk) = blocks();
        let mut data = FailsOnPasses::new(&contents, Fault::CutShort, &[(1, 10_000), (2, 150_000)]);
        let mut files = StreamingFiles::over(&mut data);
        queue_from(&mut files, &contents, chunk, 190_000, 10);
        queue_from(&mut files, &contents, chunk, 195_000, 10);
        queue_from(&mut files, &contents, chunk, 196_000, 10);

        // Skipping to the first file fails at 10,000.
        assert!(read_next(&mut files).is_err());
        // Skipping to the second gets past that, then fails at 150,000, which
        // is still short of the first file.
        assert!(read_next(&mut files).is_err());
        assert_eq!(read_next(&mut files).unwrap(), contents[196_000..196_010]);
    }

    #[test]
    fn a_failure_short_of_the_last_one_is_not_taken_as_a_repeat() {
        let (contents, chunk) = blocks();
        let mut data = FailsOnPasses::new(&contents, Fault::CutShort, &[(1, 100_000), (2, 10_000)]);
        let mut files = StreamingFiles::over(&mut data);
        queue_from(&mut files, &contents, chunk, 190_000, 10);
        queue_from(&mut files, &contents, chunk, 50_000, 10);
        queue_from(&mut files, &contents, chunk, 190_000, 10);

        assert!(read_next(&mut files).is_err());
        // Fails at 10,000, before it gets near where the first pass failed.
        assert!(read_next(&mut files).is_err());
        assert_eq!(read_next(&mut files).unwrap(), contents[190_000..190_010]);
    }

    /// A decoder drops what it had of a read that fails, so the failed reads
    /// can start well before where the chunk breaks.
    #[test]
    fn a_file_that_ends_before_where_the_chunk_breaks_is_still_read() {
        let (contents, chunk) = blocks();
        // The chunk breaks at 150,000 every time it gets there.
        let mut data = FailsOnPasses::new(
            &contents,
            Fault::CutShort,
            &[(1, 150_000), (2, 150_000), (3, 150_000), (4, 150_000)],
        );
        let mut files = StreamingFiles::over(&mut data);
        queue_from(&mut files, &contents, chunk, 160_000, 10);
        queue_from(&mut files, &contents, chunk, 170_000, 10);
        queue_from(&mut files, &contents, chunk, 140_000, 100);
        queue_from(&mut files, &contents, chunk, 155_000, 10);
        queue_from(&mut files, &contents, chunk, 165_000, 10);

        // Both skips fail in the read from 131,072, which reaches 150,000. The
        // first asks up to 160,000 and the second up to 170,000.
        assert!(read_next(&mut files).is_err());
        assert!(read_next(&mut files).is_err());

        assert_eq!(read_next(&mut files).unwrap(), contents[140_000..140_100]);
        // Could end before the break, so it is tried, and fails there.
        let error = read_next(&mut files).unwrap_err();
        assert!(!error.contains("breaks before"), "{error}");
        // Ends past all that the first failed read asked for.
        let error = read_next(&mut files).unwrap_err();
        assert!(error.contains("breaks before byte 160000"), "{error}");
    }

    #[test]
    fn a_fault_met_by_a_file_and_then_by_a_skip_is_taken_as_a_repeat() {
        let (contents, chunk) = blocks();
        // The data stops at 150,000, though the chunk says it holds 200,000.
        let mut data = Cursor::new([&b"zlb\x1a"[..], &contents[..150_000]].concat());
        let mut files = StreamingFiles::over(&mut data);
        queue_from(&mut files, &contents, chunk, 140_000, 20_000);
        queue_from(&mut files, &contents, chunk, 170_000, 10);
        queue_from(&mut files, &contents, chunk, 180_000, 10);
        queue_from(&mut files, &contents, chunk, 100_000, 10);

        // Reading the first file fails part way through the block it asked
        // for. Skipping to the second, a block at a time from the start of the
        // chunk, then fails at the same place.
        assert!(read_next(&mut files).is_err());
        assert!(read_next(&mut files).is_err());

        let error = read_next(&mut files).unwrap_err();
        assert!(error.contains("breaks before byte 160000"), "{error}");
        assert_eq!(read_next(&mut files).unwrap(), contents[100_000..100_010]);
    }

    /// Counts the bytes read through it.
    struct Counting {
        inner: Cursor<&'static [u8]>,
        read: Rc<Cell<u64>>,
    }

    impl Read for Counting {
        fn read(&mut self, buf: &mut [u8]) -> io::Result<usize> {
            let count = self.inner.read(buf)?;
            self.read.set(self.read.get() + count as u64);
            Ok(count)
        }
    }

    impl Seek for Counting {
        fn seek(&mut self, pos: SeekFrom) -> io::Result<u64> {
            self.inner.seek(pos)
        }
    }

    #[test]
    fn a_chunk_that_fails_twice_at_the_same_place_is_not_read_again_past_it() {
        // The chunk says it holds ten bytes, but the data stops after four.
        const CUT: &[u8] = b"zlb\x1aabcd";
        const CONTENTS: &[u8] = b"abcdefghij";
        let chunk = Chunk {
            original_size: 10,
            ..Chunk::default()
        };

        let read = Rc::new(Cell::new(0));
        let mut data = Counting {
            inner: Cursor::new(CUT),
            read: Rc::clone(&read),
        };
        let mut files = StreamingFiles::over(&mut data);
        for (offset, size) in [(0, 2), (2, 4), (6, 1), (7, 1), (8, 2), (0, 3)] {
            queue_from(&mut files, CONTENTS, chunk, offset, size);
        }

        assert_eq!(read_next(&mut files).unwrap(), b"ab");
        // Fails part way, and the next file opens the chunk again to find it
        // fails in the same place.
        assert!(read_next(&mut files).is_err());
        assert!(read_next(&mut files).is_err());

        let before = read.get();
        for _ in 0..2 {
            let error = read_next(&mut files).unwrap_err();
            assert!(error.contains("breaks before byte 6"), "{error}");
        }
        assert_eq!(
            read.get(),
            before,
            "the chunk was read again past the break"
        );

        // A file before the break can still be read.
        assert_eq!(read_next(&mut files).unwrap(), b"abc");
    }

    /// A checksum failure has to reach the caller through `Read`, which only
    /// carries `io::Error`.
    #[test]
    fn a_checksum_mismatch_becomes_invalid_data() {
        let mut hasher = Checksum::new_crc32(crc32fast::hash(b"expected")).hasher();
        hasher.update(b"actual");
        let error = super::mismatch_to_io(hasher.finish().unwrap_err());
        assert_eq!(error.kind(), io::ErrorKind::InvalidData);
    }

    /// The contract that separates this from `filtered_files`: bytes are handed
    /// over before they are known to be sound, so a mismatch arrives last.
    #[test]
    fn a_corrupt_location_reads_its_bytes_and_then_fails() {
        const DATA: &[u8] = b"the quick brown fox jumps over the lazy dog";

        let mut chunk = Cursor::new(DATA.to_vec());
        let mut files = StreamingFiles::over(&mut chunk);
        let mut reader = FileReader::over(
            &mut files,
            CompressionFilter::NoFilter,
            Checksum::new_crc32(crc32fast::hash(b"something else entirely")),
            DATA.len() as u64,
        );

        let mut buf = [0u8; 64];
        let count = reader.read(&mut buf).expect("the bytes arrive");
        assert_eq!(&buf[..count], DATA);

        let error = reader.read(&mut buf).expect_err("the mismatch arrives");
        assert_eq!(error.kind(), io::ErrorKind::InvalidData);
    }

    /// A truncated location must not look like a checksum mismatch.
    #[test]
    fn a_truncated_location_fails_differently() {
        const DATA: &[u8] = b"not as much as promised";

        let mut chunk = Cursor::new(DATA.to_vec());
        let mut files = StreamingFiles::over(&mut chunk);
        let mut reader = FileReader::over(
            &mut files,
            CompressionFilter::NoFilter,
            Checksum::new_crc32(crc32fast::hash(DATA)),
            DATA.len() as u64 + 1,
        );

        let error = io::copy(&mut reader, &mut io::sink()).expect_err("the read is cut short");
        assert_eq!(error.kind(), io::ErrorKind::UnexpectedEof);
    }

    /// An entry of no bytes still has a checksum, of nothing.
    #[test]
    fn a_zero_length_entry_reads_nothing_and_validates() {
        let mut chunk = Cursor::new(Vec::new());
        let mut files = StreamingFiles::over(&mut chunk);
        let mut reader = FileReader::over(
            &mut files,
            CompressionFilter::NoFilter,
            Checksum::new_crc32(crc32fast::hash(b"")),
            0,
        );

        let mut data = Vec::new();
        assert_eq!(reader.read_to_end(&mut data).expect("read"), 0);
        assert!(data.is_empty());
    }

    /// Or the zero-length case would be a hole in the checking.
    #[test]
    fn a_zero_length_entry_with_a_wrong_checksum_fails() {
        let mut chunk = Cursor::new(Vec::new());
        let mut files = StreamingFiles::over(&mut chunk);
        let mut reader = FileReader::over(
            &mut files,
            CompressionFilter::NoFilter,
            Checksum::new_crc32(crc32fast::hash(b"not nothing")),
            0,
        );

        let error = io::copy(&mut reader, &mut io::sink()).expect_err("the mismatch arrives");
        assert_eq!(error.kind(), io::ErrorKind::InvalidData);
    }
}
