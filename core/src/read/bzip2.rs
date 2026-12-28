use std::io::{self, BufRead, BufReader, Error, ErrorKind, Read};

use bzip2::{Decompress, Status};

/// A bzip2 chunk's decoder.
///
/// [`bzip2::read::BzDecoder`] ignores the decoder running out of memory for a
/// block, and then fails as though the data were corrupt. This reports it as
/// out of memory instead, which a later try may get past.
pub struct Bzip2Decoder<R> {
    reader: BufReader<R>,
    decoder: Decompress,
    state: State,
}

#[derive(Clone, Copy)]
enum State {
    Decoding,
    Ended,
    /// The decoder couldn't get memory. It has already read past the input
    /// that needed it, so it can't go on.
    OutOfMemory,
}

impl<R: Read> Bzip2Decoder<R> {
    pub fn new(reader: R) -> Self {
        Self {
            reader: BufReader::new(reader),
            decoder: Decompress::new(false),
            state: State::Decoding,
        }
    }
}

impl<R> Bzip2Decoder<R> {
    pub fn get_ref(&self) -> &R {
        self.reader.get_ref()
    }

    pub fn get_mut(&mut self) -> &mut R {
        self.reader.get_mut()
    }

    pub fn into_inner(self) -> R {
        self.reader.into_inner()
    }
}

impl<R: Read> Read for Bzip2Decoder<R> {
    fn read(&mut self, buf: &mut [u8]) -> io::Result<usize> {
        loop {
            match self.state {
                State::Decoding => {}
                State::Ended => return Ok(0),
                State::OutOfMemory => {
                    return Err(Error::new(
                        ErrorKind::OutOfMemory,
                        "bzip2: not enough memory to decode a block",
                    ));
                }
            }

            let input = self.reader.fill_buf()?;
            let input_ended = input.is_empty();
            let (total_in, total_out) = (self.decoder.total_in(), self.decoder.total_out());
            let status = self.decoder.decompress(input, buf);
            // Never more than were given.
            let consumed = usize::try_from(self.decoder.total_in() - total_in).unwrap_or(0);
            let read = usize::try_from(self.decoder.total_out() - total_out).unwrap_or(0);
            self.reader.consume(consumed);

            match status.map_err(|error| Error::new(ErrorKind::InvalidInput, error))? {
                Status::StreamEnd => self.state = State::Ended,
                Status::MemNeeded => self.state = State::OutOfMemory,
                _ if input_ended && read == 0 => {
                    return Err(Error::new(
                        ErrorKind::UnexpectedEof,
                        "decompression not finished but EOF reached",
                    ));
                }
                _ => {}
            }

            if read > 0 || buf.is_empty() {
                return Ok(read);
            }
        }
    }
}
