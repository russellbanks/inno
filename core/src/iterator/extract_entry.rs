use crate::entry::{File, FileLocation};

/// A file to extract, pairing the logical file entry with its location metadata.
///
/// Borrows both from the [`Inno`] it came from, so building one per entry
/// copies nothing, and the entries a predicate rejects cost nothing to make.
///
/// [`Inno`]: crate::Inno
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct ExtractEntry<'a> {
    index: usize,
    file: &'a File,
    location: &'a FileLocation,
}

impl<'a> ExtractEntry<'a> {
    /// Creates a new [`ExtractEntry`] from a [`File`] and a
    /// [`FileLocation`].
    #[must_use]
    #[inline]
    pub(crate) const fn new(index: usize, file: &'a File, location: &'a FileLocation) -> Self {
        Self {
            index,
            file,
            location,
        }
    }

    /// Returns this entry's index in the installer's file entries.
    ///
    /// The one key that joins a yielded entry back to anything else derived
    /// from that list. A location index will not do: an installer can store
    /// one payload once and install it under several names, so several entries
    /// name one location.
    #[must_use]
    #[inline]
    pub const fn index(&self) -> usize {
        self.index
    }

    /// Returns the file's location index into the data entry list.
    #[must_use]
    #[inline]
    pub const fn location_index(&self) -> u32 {
        self.file.location()
    }

    /// Returns the [`File`] reference.
    #[must_use]
    #[inline]
    pub const fn file(&self) -> &'a File {
        self.file
    }

    /// Returns the [`FileLocation`] reference.
    #[must_use]
    #[inline]
    pub const fn file_location(&self) -> &'a FileLocation {
        self.location
    }
}
