use std::io::{self, Read, Seek};

use crate::{
    Source,
    encryption::DecryptionKey,
    error::InnoResult,
    read::{
        DataSource, NotGot,
        chunk::Chunk,
        data_chunk::{DataChunkReader, source_lost},
    },
};

/// The installer's data, noting whether, and why, it failed to deliver since a
/// chunk was opened, as [`DataSource::not_got`] says.
///
/// That separates the source failing, which may not happen again, from data
/// that arrived but is corrupt or stops early, which happens every time. The
/// error can't tell them apart: lzma-rust2 keeps only an error's kind and
/// message, a reader passed to [`Inno::new`](crate::Inno::new) can fail with
/// any kind, and a missing slice ends the data rather than failing.
pub(super) struct Watched<S> {
    inner: S,
    not_got: Option<NotGot>,
}

impl<S> Watched<S> {
    pub(super) const fn new(inner: S) -> Self {
        Self {
            inner,
            not_got: None,
        }
    }
}

impl<S: DataSource> Read for Watched<S> {
    fn read(&mut self, buf: &mut [u8]) -> io::Result<usize> {
        let result = self.inner.read(buf);
        if let Some(now) = self.inner.not_got(&result) {
            // There's no telling when a failed source will be back, so that
            // outweighs a slice that is waiting to be finished.
            match (&self.not_got, &now) {
                (None, _) | (Some(NotGot::Incomplete(_)), NotGot::Failed) => {
                    self.not_got = Some(now);
                }
                _ => {}
            }
        }
        result
    }
}

impl<S: DataSource> DataSource for Watched<S> {
    fn seek_to(&mut self, slice: u32, offset: u64) -> io::Result<()> {
        // Opening a chunk starts with this.
        self.not_got = None;
        self.inner.seek_to(slice, offset)
    }
}

pub(super) enum FilesReader<'reader, R: Read + Seek> {
    Source(Option<Watched<Source<'reader, R>>>),
    Chunk(Option<Box<DataChunkReader<Watched<Source<'reader, R>>>>>),
}

impl<R: Read + Seek> FilesReader<'_, R> {
    pub(super) fn to_source_mut(&mut self) -> &mut Self {
        if let Self::Chunk(reader) = self
            && let Some(reader) = reader.take()
        {
            let reader = reader.into_inner();
            *self = FilesReader::Source(Some(reader));
        }

        self
    }

    /// Opens `chunk`. If that fails, the source stays here to open the next
    /// one with, as [`DataChunkReader::new`] describes.
    pub(super) fn to_chunk_mut(
        &mut self,
        chunk: &Chunk,
        key: Option<&DecryptionKey>,
    ) -> InnoResult<&mut Self> {
        if let Self::Source(source) = self {
            let chunk_reader = DataChunkReader::new(source, chunk, key)?;
            *self = FilesReader::Chunk(Some(Box::new(chunk_reader)));
        }

        Ok(self)
    }

    pub(super) fn reinitialize(
        &mut self,
        chunk: &Chunk,
        key: Option<&DecryptionKey>,
    ) -> InnoResult<&mut Self> {
        self.to_source_mut();
        self.to_chunk_mut(chunk, key)
    }

    /// Whether, and why, reading the installer's data failed to deliver since
    /// the chunk was opened. The source being gone counts as a failure.
    pub(super) fn not_got(&self) -> Option<NotGot> {
        match self {
            Self::Source(Some(source)) => source.not_got.clone(),
            Self::Chunk(Some(reader)) => reader.get_ref().get_ref().get_ref().not_got.clone(),
            Self::Source(None) | Self::Chunk(None) => Some(NotGot::Failed),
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
