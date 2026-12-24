//! [`StreamingFiles`] with a `Vec` on the end, so the two paths cannot
//! drift apart. A location a second entry names is read again rather than
//! kept, which costs the decode from its chunk's start and is free on an
//! installer that gives each file its own chunk.

use std::{
    collections::TryReserveError,
    io::{self, Read, Seek},
    iter,
};

use crate::{
    Inno,
    entry::checksum::ChecksumMismatchError,
    error::{InnoError, InnoResult},
    iterator::{ExtractEntry, StreamingFiles},
};

/// [`Read`] can only carry an [`io::Error`], but this iterator has always
/// reported a mismatch as [`InnoError::ChecksumMismatch`], which callers match
/// on to tell a corrupt file from a failed read.
fn to_inno_error(error: io::Error) -> InnoError {
    match error.downcast::<ChecksumMismatchError>() {
        Ok(inner) => InnoError::ChecksumMismatch {
            location: "extracted file",
            inner,
        },
        Err(error) => InnoError::Io(error),
    }
}

/// The most memory set aside for a file before any of it has arrived.
///
/// The size comes from the installer, so a crafted one can claim far more than
/// it holds.
const UP_FRONT: usize = 16 * 1024 * 1024;

/// Reads a file that claims to be `size` bytes long into a buffer that fits it
/// exactly if it is.
///
/// The claim alone sets aside at most `up_front` bytes. Each time the buffer
/// fills, it grows through the next of [`steps`], to at most twice what has
/// arrived, so a crafted installer cannot get more set aside than twice the
/// data it produces. A file can run past its claim, as the inflated bytes of a
/// `ZlibFilter` location do, and then the buffer keeps doubling.
///
/// Every allocation here can fail without aborting, and a failed one is an
/// [`io::ErrorKind::OutOfMemory`] error. `Vec::with_capacity` aborts the
/// process instead, and so does `read_to_end` when it has to grow a buffer
/// that is already full.
fn read_file<R: Read>(mut reader: R, size: u64, up_front: usize) -> io::Result<Vec<u8>> {
    let size = usize::try_from(size).unwrap_or(usize::MAX);
    let mut data = Vec::new();

    for step in steps(size, up_front) {
        if !fill_to(&mut reader, &mut data, step)? {
            // The reader has ended, and a `FileReader` has checked the
            // checksum.
            return Ok(data);
        }
    }

    // The buffer is full at the claim. Look for the end without growing it,
    // so that a file of the size it claims stays an exact fit. A `FileReader`
    // checks the checksum here.
    loop {
        let mut probe = [0; 32];
        let read = read_retrying(&mut reader, &mut probe)?;
        if read == 0 {
            return Ok(data);
        }
        data.try_reserve(read).map_err(out_of_memory)?;
        data.extend_from_slice(&probe[..read]);
        let capacity = data.capacity();
        if !fill_to(&mut reader, &mut data, capacity)? {
            return Ok(data);
        }
    }
}

/// Grows `data` to hold `target` bytes, then reads until it does or the reader
/// ends. Returns whether it is full.
fn fill_to<R: Read>(reader: &mut R, data: &mut Vec<u8>, target: usize) -> io::Result<bool> {
    // With room for all that `take` lets through, `read_to_end` never has to
    // grow the buffer.
    data.try_reserve_exact(target - data.len())
        .map_err(out_of_memory)?;
    let wanted = target - data.len();
    reader.by_ref().take(wanted as u64).read_to_end(data)?;
    Ok(data.len() == target)
}

/// The sizes a buffer grows through on its way to `size`, starting from no more
/// than `up_front`.
///
/// They are planned back from `size` by halving, so each is at most twice the
/// one before and the last grows the buffer from about half of `size` to all of
/// it. Doubling up from `up_front` instead could end with a step from nearly
/// `size` to `size`. Where a buffer cannot grow in place, the old and the new
/// one are both held while it moves, so that step would need about twice the
/// file, where this needs about one and a half times.
fn steps(size: usize, up_front: usize) -> impl Iterator<Item = usize> {
    let mut first = size;
    while first > up_front.max(1) {
        first = first.div_ceil(2);
    }

    iter::successors(Some(first), move |&step| {
        (step < size).then(|| {
            let mut next = size;
            while next.div_ceil(2) > step {
                next = next.div_ceil(2);
            }
            next
        })
    })
}

fn out_of_memory(error: TryReserveError) -> io::Error {
    io::Error::new(io::ErrorKind::OutOfMemory, error)
}

/// Reads once into `buf`, trying again when interrupted, as `read_to_end`
/// does.
fn read_retrying<R: Read>(reader: &mut R, buf: &mut [u8]) -> io::Result<usize> {
    loop {
        match reader.read(buf) {
            Err(error) if error.kind() == io::ErrorKind::Interrupted => {}
            result => return result,
        }
    }
}

pub struct FilteredFilesIterator<'reader, R: Read + Seek> {
    files: StreamingFiles<'reader, R>,
}

impl<'reader, R: Read + Seek> FilteredFilesIterator<'reader, R> {
    pub fn new<P>(inno: &'reader mut Inno<R>, predicate: P) -> Self
    where
        P: FnMut(&ExtractEntry) -> bool,
    {
        Self {
            files: StreamingFiles::new(inno, predicate),
        }
    }
}

impl<R: Read + Seek> Iterator for FilteredFilesIterator<'_, R> {
    type Item = InnoResult<(ExtractEntry, Vec<u8>)>;

    fn next(&mut self) -> Option<Self::Item> {
        let (entry, mut reader) = match self.files.next()? {
            Ok(pair) => pair,
            Err(error) => return Some(Err(error)),
        };

        let size = entry.file_location().file().size();
        match read_file(&mut reader, size, UP_FRONT) {
            Ok(data) => Some(Ok((entry, data))),
            Err(error) => Some(Err(to_inno_error(error))),
        }
    }

    fn size_hint(&self) -> (usize, Option<usize>) {
        let remaining = self.files.len();
        (remaining, Some(remaining))
    }
}

impl<R: Read + Seek> ExactSizeIterator for FilteredFilesIterator<'_, R> {}

#[cfg(test)]
mod tests {
    use std::io::{self, Cursor, Read, Seek};

    use super::{FilteredFilesIterator, read_file};
    use crate::{
        entry::{File, FileLocation, checksum::Checksum, location},
        error::InnoError,
        iterator::{ExtractEntry, StreamingFiles, streaming::mismatch_to_io},
        read::chunk::Chunk,
    };

    /// A stored chunk at the start of the data, holding `contents`.
    fn stored_chunk(contents: &[u8]) -> (Cursor<Vec<u8>>, Chunk) {
        let mut data = b"zlb\x1a".to_vec();
        data.extend_from_slice(contents);
        let chunk = Chunk {
            original_size: contents.len() as u64,
            ..Chunk::default()
        };
        (Cursor::new(data), chunk)
    }

    /// Queues the whole of `chunk` as a file that claims to be `size` bytes
    /// long, with the checksum of `expected`.
    fn queue_file<R: Read + Seek>(
        files: &mut StreamingFiles<'_, R>,
        chunk: Chunk,
        size: u64,
        expected: &[u8],
    ) {
        let location = location::File {
            offset: 0,
            size,
            checksum: Checksum::new_crc32(crc32fast::hash(expected)),
            compression_filter: location::CompressionFilter::default(),
        };
        files.push(ExtractEntry::new(
            0,
            File::default(),
            FileLocation::new(chunk, location),
        ));
    }

    /// Hands out its bytes through `read` alone, as `FileReader` does, so that
    /// `read_to_end` takes its general path.
    struct OnlyRead<'a>(&'a [u8]);

    impl Read for OnlyRead<'_> {
        fn read(&mut self, buf: &mut [u8]) -> io::Result<usize> {
            self.0.read(buf)
        }
    }

    #[test]
    fn a_file_past_what_is_set_aside_up_front_still_gets_an_exact_fit() {
        let contents = (0..100).collect::<Vec<u8>>();
        let (mut data, chunk) = stored_chunk(&contents);
        let mut files = StreamingFiles::over(&mut data);
        queue_file(&mut files, chunk, 100, &contents);

        let (_, reader) = files.next().unwrap().unwrap();
        let read = read_file(reader, 100, 16).unwrap();
        assert_eq!(read, contents);
        assert_eq!(read.capacity(), read.len());
    }

    #[test]
    fn a_file_within_what_is_set_aside_up_front_gets_an_exact_fit() {
        let read = read_file(OnlyRead(&[7; 100]), 100, 1000).unwrap();
        assert_eq!(read, [7; 100]);
        assert_eq!(read.capacity(), read.len());
    }

    #[test]
    fn the_checksum_is_checked_after_the_rest_is_set_aside() {
        let contents = (0..100).collect::<Vec<u8>>();
        let (mut data, chunk) = stored_chunk(&contents);
        let mut files = StreamingFiles::over(&mut data);
        queue_file(&mut files, chunk, 100, b"something else");

        let (_, reader) = files.next().unwrap().unwrap();
        let error = super::to_inno_error(read_file(reader, 100, 16).unwrap_err());
        assert!(
            matches!(error, InnoError::ChecksumMismatch { .. }),
            "{error}"
        );
    }

    #[test]
    fn a_claim_too_large_to_set_aside_still_reads_what_arrives() {
        let read = read_file(OnlyRead(&[7; 10]), u64::MAX, 4).unwrap();
        assert_eq!(read, [7; 10]);
    }

    /// A crafted installer can make the first few MiB of a file cost a few KB.
    #[test]
    fn the_memory_set_aside_stays_within_twice_what_has_arrived() {
        let read = read_file(OnlyRead(&[7; 100]), 256 * 1024 * 1024, 16).unwrap();
        assert_eq!(read, [7; 100]);
        assert!(read.capacity() <= 2 * read.len(), "{}", read.capacity());
    }

    /// Growing a buffer that cannot be extended in place needs the old and the
    /// new one at once, so a last step from nearly the claim to all of it
    /// would need twice the file.
    #[test]
    fn the_steps_double_up_to_the_claim_from_about_half_of_it() {
        for (size, up_front) in [
            (1030, 16),
            (1024, 16),
            (100, 16),
            (17, 16),
            (16, 16),
            (5, 16),
            (0, 16),
            (usize::MAX, 4),
        ] {
            let steps = super::steps(size, up_front).collect::<Vec<_>>();
            assert!(steps[0] <= up_front, "{size}: {steps:?}");
            if size > up_front {
                assert!(steps[0] > up_front / 2, "{size}: {steps:?}");
            }
            assert_eq!(steps.last(), Some(&size));
            for pair in steps.windows(2) {
                assert!(pair[0] < pair[1], "{size}: {steps:?}");
                assert!(pair[1] <= pair[0].saturating_mul(2), "{size}: {steps:?}");
            }
            if let [.., before, _] = steps[..] {
                assert_eq!(before, size.div_ceil(2), "{size}: {steps:?}");
            }
        }
    }

    /// Once a buffer is full, `read_to_end` grows it with an allocation that
    /// aborts the process if it fails, so a failed reservation must not be
    /// left to it.
    #[test]
    fn a_reservation_that_fails_is_an_error() {
        let error = read_file(OnlyRead(&[7; 10]), u64::MAX, usize::MAX).unwrap_err();
        assert_eq!(error.kind(), io::ErrorKind::OutOfMemory);
    }

    #[test]
    fn a_file_longer_than_it_claims_is_read_whole() {
        let read = read_file(OnlyRead(&[7; 10]), 4, 16).unwrap();
        assert_eq!(read, [7; 10]);

        let read = read_file(OnlyRead(&[7; 1000]), 4, 16).unwrap();
        assert_eq!(read, [7; 1000]);
        assert!(read.capacity() <= 2 * read.len(), "{}", read.capacity());
    }

    /// Setting aside the claimed size first would abort the test process.
    #[test]
    fn a_file_that_claims_far_more_than_it_holds_is_an_error() {
        let mut data = Cursor::new(b"zlb\x1ahello");
        let mut files = StreamingFiles::over(&mut data);
        let location = location::File {
            offset: 0,
            size: 1 << 50,
            checksum: Checksum::new_crc32(0),
            compression_filter: location::CompressionFilter::default(),
        };
        let chunk = Chunk {
            original_size: 5,
            ..Chunk::default()
        };
        files.push(ExtractEntry::new(
            0,
            File::default(),
            FileLocation::new(chunk, location),
        ));

        let mut iterator = FilteredFilesIterator { files };
        let error = iterator.next().unwrap().unwrap_err();
        assert!(
            matches!(&error, InnoError::Io(error) if error.kind() == io::ErrorKind::UnexpectedEof),
            "{error}"
        );
    }

    /// Rebuilding this iterator on the streaming reader must not turn a
    /// corrupt file into an `Io` error.
    #[test]
    fn a_checksum_mismatch_keeps_its_own_variant() {
        let mut hasher = Checksum::new_crc32(crc32fast::hash(b"expected")).hasher();
        hasher.update(b"actual");
        let error = super::to_inno_error(mismatch_to_io(hasher.finish().unwrap_err()));

        assert!(matches!(
            error,
            InnoError::ChecksumMismatch {
                location: "extracted file",
                ..
            }
        ));
        assert!(
            error
                .to_string()
                .starts_with("Inno Setup checksum mismatch reading extracted file.")
        );
    }

    #[test]
    fn any_other_failure_stays_an_io_error() {
        let error = super::to_inno_error(io::Error::from(io::ErrorKind::UnexpectedEof));
        assert!(matches!(error, InnoError::Io(_)));
    }
}
