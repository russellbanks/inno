use inno::entry::Permission;

use super::hex;
use crate::tui::table::{Column, EntryTable};

pub fn table(permissions: &[Permission]) -> EntryTable<'_, Permission> {
    EntryTable::new(
        "Permissions",
        permissions,
        vec![Column::new("Permissions", |permission| {
            hex(permission.as_str()).into()
        })],
    )
}
