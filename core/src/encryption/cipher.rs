use std::io::{self, Read};

#[cfg(feature = "decrypt")]
use chacha20::{ChaCha20Legacy, cipher::StreamCipher};

#[cfg(feature = "decrypt")]
use super::arc4::Arc4;

/// A stream cipher positioned at the start of one encrypted stream: a header
/// stream, or one chunk of file data.
///
/// Without the `decrypt` feature this has no variants, so code that would
/// decrypt still compiles but can never be reached.
pub enum Cipher {
    /// Inno Setup 4.2.2 to 6.3.
    #[cfg(feature = "decrypt")]
    Arc4(Box<Arc4>),
    /// Inno Setup 6.4 and later.
    #[cfg(feature = "decrypt")]
    /// XChaCha20, built as Inno Setup builds it: [`ChaCha20Legacy`] keyed with
    /// HChaCha20, whose 64-bit block counter does not run out at 256 GiB as
    /// the IETF counter in `chacha20::XChaCha20` does.
    XChaCha20(Box<ChaCha20Legacy>),
}

impl Cipher {
    /// Decrypts `buffer` in place, continuing from wherever the previous call
    /// left the keystream.
    #[cfg_attr(not(feature = "decrypt"), allow(unused_variables))]
    pub fn apply(&mut self, buffer: &mut [u8]) {
        match *self {
            #[cfg(feature = "decrypt")]
            Self::Arc4(ref mut arc4) => arc4.apply_keystream(buffer),
            #[cfg(feature = "decrypt")]
            Self::XChaCha20(ref mut xchacha20) => xchacha20.apply_keystream(buffer),
        }
    }
}

/// Decrypts what it reads from `R`, or passes it through unchanged when there
/// is no cipher.
pub struct Decrypt<R> {
    inner: R,
    cipher: Option<Cipher>,
}

impl<R> Decrypt<R> {
    pub const fn new(inner: R, cipher: Option<Cipher>) -> Self {
        Self { inner, cipher }
    }

    /// Gets a reference to the underlying reader.
    pub const fn get_ref(&self) -> &R {
        &self.inner
    }

    /// Consumes the reader, returning the underlying reader.
    pub fn into_inner(self) -> R {
        self.inner
    }
}

impl<R: Read> Read for Decrypt<R> {
    fn read(&mut self, buffer: &mut [u8]) -> io::Result<usize> {
        let read = self.inner.read(buffer)?;
        if let Some(cipher) = &mut self.cipher {
            cipher.apply(&mut buffer[..read]);
        }
        Ok(read)
    }
}
