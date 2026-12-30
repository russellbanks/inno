use std::{
    io,
    io::{Read, Seek},
};

use super::{ResourceDirectoryTable, ResourceType, SectionReader};

pub struct ResourceDirectory<R: Read + Seek> {
    reader: SectionReader<R>,
    current_directory_table: ResourceDirectoryTable,
}

impl<R: Read + Seek> ResourceDirectory<R> {
    pub fn new(mut reader: SectionReader<R>) -> io::Result<Self> {
        ResourceDirectoryTable::read_from(&mut reader).map(|root_directory_table| Self {
            reader,
            current_directory_table: root_directory_table,
        })
    }

    #[inline]
    pub const fn reader_mut(&mut self) -> &mut SectionReader<R> {
        &mut self.reader
    }

    pub fn find_rc_data(&mut self) -> io::Result<&ResourceDirectoryTable> {
        self.find_directory_table_by_id(ResourceType::RCData.id())
    }

    pub fn find_directory_table_by_id(&mut self, id: u32) -> io::Result<&ResourceDirectoryTable> {
        let directory_entry = *self
            .current_directory_table
            .find_id_entry(id)
            .ok_or_else(|| {
                io::Error::new(
                    io::ErrorKind::InvalidData,
                    format!("{id} not found in current directory table"),
                )
            })?;

        self.current_directory_table = directory_entry.data(self)?.table().ok_or_else(|| {
            io::Error::new(
                io::ErrorKind::InvalidData,
                format!("the resource entry for {id} is not a directory"),
            )
        })?;
        Ok(&self.current_directory_table)
    }
}

#[cfg(test)]
mod tests {
    use std::io::{Cursor, ErrorKind};

    use super::{ResourceDirectory, ResourceType, SectionReader};

    #[test]
    fn a_data_entry_where_a_table_is_expected_is_an_error() {
        // A root table whose only entry is RT_RCDATA, with its directory bit clear.
        let mut section = vec![0_u8; 0x100];
        section[14..16].copy_from_slice(&1_u16.to_le_bytes()); // number of ID entries
        section[16..20].copy_from_slice(&ResourceType::RCData.id().to_le_bytes());
        section[20..24].copy_from_slice(&0x20_u32.to_le_bytes()); // offset to data
        let length = section.len() as u64;

        let reader = SectionReader::new(Cursor::new(section), 0, length).unwrap();
        let mut directory = ResourceDirectory::new(reader).unwrap();

        let error = directory.find_rc_data().unwrap_err();
        assert_eq!(error.kind(), ErrorKind::InvalidData);
    }
}
