use zeroize::Zeroize;

/// The ARC4 stream cipher, which Inno Setup used to encrypt file data before
/// 6.4.
///
/// <https://github.com/jrsoftware/issrc/blob/is-5_6_1/Projects/ArcFour.pas>
pub struct Arc4 {
    state: [u8; 256],
    i: u8,
    j: u8,
}

impl Arc4 {
    /// Creates a cipher keyed with `key`.
    ///
    /// # Panics
    ///
    /// Panics if `key` is empty.
    #[must_use]
    pub fn new(key: &[u8]) -> Self {
        assert!(!key.is_empty(), "an ARC4 key cannot be empty");

        let mut state = [0; 256];
        for (index, byte) in state.iter_mut().enumerate() {
            *byte = index as u8;
        }

        let mut j = 0_u8;
        for i in 0..state.len() {
            j = j.wrapping_add(state[i]).wrapping_add(key[i % key.len()]);
            state.swap(i, usize::from(j));
        }

        Self { state, i: 0, j: 0 }
    }

    fn next_byte(&mut self) -> u8 {
        self.i = self.i.wrapping_add(1);
        self.j = self.j.wrapping_add(self.state[usize::from(self.i)]);
        self.state.swap(usize::from(self.i), usize::from(self.j));
        let index = self.state[usize::from(self.i)].wrapping_add(self.state[usize::from(self.j)]);
        self.state[usize::from(index)]
    }

    /// Advances the keystream by `count` bytes without using them.
    pub fn discard(&mut self, count: usize) {
        for _ in 0..count {
            self.next_byte();
        }
    }

    /// Encrypts or decrypts `buffer` in place.
    pub fn apply_keystream(&mut self, buffer: &mut [u8]) {
        for byte in buffer {
            *byte ^= self.next_byte();
        }
    }
}

impl Drop for Arc4 {
    fn drop(&mut self) {
        self.state.zeroize();
        self.i.zeroize();
        self.j.zeroize();
    }
}

#[cfg(test)]
mod tests {
    use super::Arc4;

    /// Returns the keystream at `offset`, from the vectors in RFC 6229.
    fn keystream(key: &[u8], offset: usize) -> [u8; 16] {
        let mut arc4 = Arc4::new(key);
        arc4.discard(offset);
        let mut stream = [0; 16];
        arc4.apply_keystream(&mut stream);
        stream
    }

    /// <https://datatracker.ietf.org/doc/html/rfc6229#section-2>
    #[test]
    fn rfc_6229_40_bit_key() {
        let key = [0x01, 0x02, 0x03, 0x04, 0x05];
        assert_eq!(
            keystream(&key, 0),
            [
                0xb2, 0x39, 0x63, 0x05, 0xf0, 0x3d, 0xc0, 0x27, 0xcc, 0xc3, 0x52, 0x4a, 0x0a, 0x11,
                0x18, 0xa8
            ]
        );
        assert_eq!(
            keystream(&key, 1008),
            [
                0x45, 0x12, 0x90, 0x48, 0xe6, 0xa0, 0xed, 0x0b, 0x56, 0xb4, 0x90, 0x33, 0x8f, 0x07,
                0x8d, 0xa5
            ]
        );
    }

    /// <https://datatracker.ietf.org/doc/html/rfc6229#section-2>
    #[test]
    fn rfc_6229_128_bit_key() {
        let key = [
            0x01, 0x02, 0x03, 0x04, 0x05, 0x06, 0x07, 0x08, 0x09, 0x0a, 0x0b, 0x0c, 0x0d, 0x0e,
            0x0f, 0x10,
        ];
        assert_eq!(
            keystream(&key, 0),
            [
                0x9a, 0xc7, 0xcc, 0x9a, 0x60, 0x9d, 0x1e, 0xf7, 0xb2, 0x93, 0x28, 0x99, 0xcd, 0xe4,
                0x1b, 0x97
            ]
        );
        assert_eq!(
            keystream(&key, 4096),
            [
                0xa3, 0x6a, 0x4c, 0x30, 0x1a, 0xe8, 0xac, 0x13, 0x61, 0x0c, 0xcb, 0xc1, 0x22, 0x56,
                0xca, 0xcc
            ]
        );
    }

    #[test]
    fn decrypting_reverses_encrypting() {
        let plaintext = b"Inno Setup encrypted chunk".to_vec();
        let mut buffer = plaintext.clone();
        Arc4::new(b"key").apply_keystream(&mut buffer);
        assert_ne!(buffer, plaintext);
        Arc4::new(b"key").apply_keystream(&mut buffer);
        assert_eq!(buffer, plaintext);
    }
}
