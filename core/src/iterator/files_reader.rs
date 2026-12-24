use std::io::{self, Read, Seek};

use crate::{
    Source,
    error::InnoResult,
    read::{
        DataSource,
        chunk::Chunk,
        data_chunk::{DataChunkReader, source_lost},
    },
};

/// The installer's data, noting whether reading it has failed since a chunk
/// was last opened.
///
/// That tells a failure to get the data, which may not happen again, from the
/// decoder or the chunk's reading finding that the data which did arrive is
/// corrupt or cut short, which happens every time. The error cannot say which
/// it was: lzma-rust2 keeps only its kind and message, and a reader passed to
/// [`Inno::new`](crate::Inno::new) can fail with any kind.
pub(super) struct Watched<S> {
    inner: S,
    failed: bool,
}

impl<S> Watched<S> {
    pub(super) const fn new(inner: S) -> Self {
        Self {
            inner,
            failed: false,
        }
    }
}

impl<S: Read> Read for Watched<S> {
    fn read(&mut self, buf: &mut [u8]) -> io::Result<usize> {
        let result = self.inner.read(buf);
        if let Err(error) = &result
            && error.kind() != io::ErrorKind::Interrupted
        {
            self.failed = true;
        }
        result
    }
}

impl<S: DataSource> DataSource for Watched<S> {
    fn seek_to(&mut self, slice: u32, offset: u64) -> io::Result<()> {
        // Opening a chunk starts with this.
        self.failed = false;
        self.inner.seek_to(slice, offset)
    }
}

pub(super) enum FilesReader<'reader, R: Read + Seek> {
    Source(Option<Watched<Source<'reader, R>>>),
    Chunk(Option<DataChunkReader<Watched<Source<'reader, R>>>>),
}

impl<R: Read + Seek> FilesReader<'_, R> {
    pub(super) fn to_source_mut(&mut self) -> &mut Self {
        if let Self::Chunk(reader) = self
            && let Some(reader) = reader.take()
        {
            let reader = reader.into_inner().into_inner();
            *self = FilesReader::Source(Some(reader));
        }

        self
    }

    /// Opens `chunk`. If that fails, the source stays here to open the next
    /// one with, as [`DataChunkReader::new`] describes.
    pub(super) fn to_chunk_mut(&mut self, chunk: &Chunk) -> InnoResult<&mut Self> {
        if let Self::Source(source) = self {
            let chunk_reader = DataChunkReader::new(source, chunk)?;
            *self = FilesReader::Chunk(Some(chunk_reader));
        }

        Ok(self)
    }

    pub(super) fn reinitialize(&mut self, chunk: &Chunk) -> InnoResult<&mut Self> {
        self.to_source_mut();
        self.to_chunk_mut(chunk)
    }

    /// Whether reading the installer's data has failed since the chunk was
    /// opened, or the data can no longer be read at all.
    pub(super) fn source_failed(&self) -> bool {
        match self {
            Self::Source(Some(source)) => source.failed,
            Self::Chunk(Some(reader)) => reader.get_ref().get_ref().failed,
            Self::Source(None) | Self::Chunk(None) => true,
        }
    }
}

impl<R: Read + Seek> Read for FilesReader<'_, R> {
    fn read(&mut self, buf: &mut [u8]) -> io::Result<usize> {
        match self {
            Self::Source(Some(reader)) => reader.read(buf),
            Self::Chunk(Some(reader)) => reader.read(buf),
            Self::Source(None) | Self::Chunk(None) => Err(source_lost()),
        }
    }
}
