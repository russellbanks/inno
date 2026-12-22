use std::io::{self, Read, Seek};

use crate::{
    Source,
    encryption::DecryptionKey,
    error::InnoResult,
    read::{
        chunk::Chunk,
        data_chunk::{DataChunkReader, source_lost},
    },
};

pub(super) enum FilesReader<'reader, R: Read + Seek> {
    Source(Option<Source<'reader, R>>),
    Chunk(Option<Box<DataChunkReader<Source<'reader, R>>>>),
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
