mod section_header;

use std::{io, slice, vec};

pub use section_header::SectionHeader;
use zerocopy::{FromZeros, IntoBytes};

use super::CoffHeader;

#[derive(Clone, Debug, Eq, PartialEq)]
#[repr(transparent)]
pub struct SectionTable(Vec<SectionHeader>);

impl SectionTable {
    #[inline]
    fn inner(&self) -> &[SectionHeader] {
        &self.0
    }

    pub fn read_from<R>(mut src: R, coff_header: CoffHeader) -> io::Result<Self>
    where
        R: io::Read,
    {
        let mut sections =
            vec![SectionHeader::new_zeroed(); coff_header.number_of_sections().into()];

        for section in &mut sections {
            src.read_exact(section.as_mut_bytes())?;
        }

        Ok(Self(sections))
    }

    /// Converts a virtual address (RVA) to a file offset.
    ///
    /// # Errors
    ///
    /// Returns an error if the address was not found in any section, or if its file offset does not
    /// fit in a `u32`.
    pub fn to_file_offset(&self, address: u32) -> io::Result<u32> {
        for section in self {
            let start = section.virtual_address();
            let end = start.saturating_add(section.virtual_size());

            if (start..end).contains(&address) {
                return (address - start)
                    .checked_add(section.pointer_to_raw_data())
                    .ok_or_else(|| {
                        io::Error::new(
                            io::ErrorKind::InvalidData,
                            format!(
                                "Address {address:#X} has a file offset past {:#X}",
                                u32::MAX
                            ),
                        )
                    });
            }
        }

        Err(io::Error::new(
            io::ErrorKind::InvalidInput,
            format!("Address {address:#X} not found in any section"),
        ))
    }
}

impl<'table> IntoIterator for &'table SectionTable {
    type Item = &'table SectionHeader;

    type IntoIter = slice::Iter<'table, SectionHeader>;

    #[inline]
    fn into_iter(self) -> Self::IntoIter {
        self.0.iter()
    }
}

#[cfg(test)]
mod tests {
    use std::io::ErrorKind;

    use zerocopy::{FromZeros, IntoBytes};

    use super::{SectionHeader, SectionTable};

    /// A table with one section, 0x1000 bytes long in memory.
    fn table(virtual_address: u32, pointer_to_raw_data: u32) -> SectionTable {
        let mut section = SectionHeader::new_zeroed();
        let bytes = section.as_mut_bytes();
        bytes[8..12].copy_from_slice(&0x1000_u32.to_le_bytes()); // virtual size
        bytes[12..16].copy_from_slice(&virtual_address.to_le_bytes());
        bytes[20..24].copy_from_slice(&pointer_to_raw_data.to_le_bytes());
        SectionTable(vec![section])
    }

    #[test]
    fn a_file_offset_past_u32_max_is_an_error() {
        let error = table(0x1000, u32::MAX).to_file_offset(0x1001).unwrap_err();
        assert_eq!(error.kind(), ErrorKind::InvalidData);
    }

    #[test]
    fn an_address_and_raw_pointer_may_add_up_to_more_than_u32_max() {
        // Only the distance into the section is added to the raw pointer.
        let offset = table(0x8000_0000, 0x8000_0000).to_file_offset(0x8000_0010);
        assert_eq!(offset.unwrap(), 0x8000_0010);
    }
}
