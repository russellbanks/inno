# Changelog

All notable changes to this project will be documented in this file.

The format is based on [Keep a Changelog](https://keepachangelog.com/en/1.1.0/),
and this project adheres to [Semantic Versioning](https://semver.org/spec/v2.0.0.html).

## [Unreleased]

## [0.8.0] - 2027-01-01

### Added

- `inno::path` module with `InnoPath`, a parsed path template such as `{app}\bin\foo.dll`. `InnoPath::to_relative_path` expands its constants and returns a path that is safe to join onto a directory. ([#223])
- `decrypt` feature for password-protected installers, including those that encrypt their setup data. Pass the password with `Inno::with_password`, `Inno::open_with_password` or `Inno::set_password`. ([#249])
- `InnoError::PasswordRequired`, which `Inno::new` returns if the setup data is encrypted, and `IncorrectPassword` and `TooManyKdfIterations` for the new password methods. ([#249])
- `Header::password_hash` and `Header::password_salt`, for installers before 6.4. ([#249])
- Extraction of BZip2-compressed files, without needing a C toolchain. ([#226])
- `Wizard::seven_zip_dll`, the 7-Zip library that some installers from Inno Setup 6.5 and later bundle. ([#251])
- `RegistryValueType` is now exported from `inno::entry`. ([#266])
- innex: `--password` and the `INNEX_PASSWORD` environment variable, for password-protected installers. ([#249])
- innex: Mouse support, and the Page Up, Page Down, Home and End keys. ([#220], [#221])
- innex: `--version`. ([#224])

### Changed

- **Breaking:** These getters now return `InnoPath` instead of `&str`: `File::destination`, `File::source`, `Directory::name`, `Icon::name`, `Icon::filename`, `Icon::working_directory`, `Icon::file`, `Ini::file_path`, `DeleteEntry::name`, `RunEntry::name`, `RunEntry::working_directory`, `Header::default_dir_name` and `Header::uninstall_files_dir`. ([#223], [#242])
- **Breaking:** `InnoError` is now `#[non_exhaustive]`, so a `match` on it needs a wildcard arm. ([#249])
- **Breaking:** `PascalString::as_str` now returns `Option<&str>`, which is `None` if the string has not been decoded. `PascalString::into_string` reads such a string as Windows-1252 instead of UTF-8. ([#266])
- **Breaking:** `Compression` now defaults to `Stored` instead of `Unknown`. ([#226])
- **Breaking:** Headers from 4.1.5 to 4.2.5 with an unrecognised compression byte now fail with `InvalidData`, as later versions already did. ([#226])
- `Language::data`, `Permission::as_str`, `Directory::permissions` and `RegistryEntry::permissions` now have one character from U+0000 to U+00FF for each byte. This binary data used to be lost unless it was valid UTF-8. ([#266])
- innex: Each constant now gets its own directory when extracting, such as `app/` or `sys/`, so files with the same name no longer overwrite each other. ([#223])
- innex: `--filter` now matches the extracted path, such as `app/bin/foo.dll`, and requires `--extract`. ([#223], [#224])
- innex: Files are now streamed to disk instead of being held in memory. ([#224])
- innex: Permissions and binary registry values are now shown as hex. ([#266])
- innex: zlib data now decompresses faster. ([#262])

### Removed

- **Breaking:** `File::normalized_destination`. Use `File::destination` and `InnoPath::to_relative_path` instead. ([#223])
- **Breaking:** `InnoError::UnsupportedCompression`, `Compression::Unknown` and `From<u8> for Compression`, as every compression method can now be decoded. ([#226])
- **Breaking:** Comparisons between `InnoVersion` and `f32`. Compare with a `(major, minor)` tuple instead, such as `version >= (6, 5)`. ([#227])

### Fixed

- Strings with a malformed sequence are no longer returned as empty. Only the malformed part is replaced, with U+FFFD. ([#266])
- `RegistryEntry::value` is now decoded, so values are no longer empty or full of NULs. ([#266])
- `Language::language_name` is no longer garbled in ANSI installers from 4.2.2. ([#266])
- `Language::license_text`, `Language::info_before` and `Language::info_after` are no longer empty if the text is not valid UTF-8. ([#266])
- When an installer does not record a language's codepage, its text is now decoded with the one Windows uses for that language instead of Windows-1252. `Čeština`, for example, was read as `Èeština`. ([#268])
- Headers from 4.1.5 to 4.2.4 that use LZMA are now read as `Compression::LZMA1` instead of `Compression::Unknown`. ([#240])
- `.bin` slices from Inno Setup 6.5.2 and later can now be read. ([#248])
- Installers from Inno Setup 6.5 and later that bundle a 7-Zip library no longer fail with "Unexpected data at end of primary Inno header stream". ([#251])
- `files`, `filtered_files` and `streaming_files` no longer panic after a chunk fails to open, or report intact files as damaged after a failed read in a solid chunk. ([#253], [#254])
- `EncryptionHeader::encryption_use` now returns `Files` instead of `None` for 6.4 installers that encrypt their files. ([#249])
- A checksum mismatch in the 6.5 encryption header is now reported as CRC-32 instead of Adler-32. ([#249])
- docs.rs now shows the APIs behind optional features. ([#260])
- innex: `.bin` slices beside the installer are now found. ([#249])
- innex: Files with a malformed sequence in their path are now extracted instead of skipped. ([#266])
- innex: The Summary page now shows the right values for "Slices per disk" and "Privileges required overrides", and the Types page's Size column is no longer blank. ([#218], [#224])

### Security

- Strings and wizard data that claim to be up to 4 GiB long can no longer abort the process. Memory is now allocated as the data arrives. ([00dcc77])
- `Inno::new` now fails with `NotInnoFile` on malformed PE resources instead of panicking. ([#263])
- `files`, `filtered_files` and `streaming_files` no longer panic if a crafted installer has a negative or overflowing data offset. ([#252])
- `files` and `filtered_files` no longer abort the process if a crafted installer claims a huge file size. They still hold each whole file in memory, so use `streaming_files` for installers you do not trust. ([#255])
- innex: A crafted installer can no longer write files outside the output directory. Files with an unsafe path are skipped with a warning. ([#223], [#267])

[00dcc77]: https://github.com/russellbanks/inno/commit/00dcc77
[#218]: https://github.com/russellbanks/inno/pull/218
[#220]: https://github.com/russellbanks/inno/pull/220
[#221]: https://github.com/russellbanks/inno/pull/221
[#223]: https://github.com/russellbanks/inno/pull/223
[#224]: https://github.com/russellbanks/inno/pull/224
[#226]: https://github.com/russellbanks/inno/pull/226
[#227]: https://github.com/russellbanks/inno/pull/227
[#240]: https://github.com/russellbanks/inno/pull/240
[#242]: https://github.com/russellbanks/inno/pull/242
[#248]: https://github.com/russellbanks/inno/pull/248
[#249]: https://github.com/russellbanks/inno/pull/249
[#251]: https://github.com/russellbanks/inno/pull/251
[#252]: https://github.com/russellbanks/inno/pull/252
[#253]: https://github.com/russellbanks/inno/pull/253
[#254]: https://github.com/russellbanks/inno/pull/254
[#255]: https://github.com/russellbanks/inno/pull/255
[#260]: https://github.com/russellbanks/inno/pull/260
[#262]: https://github.com/russellbanks/inno/pull/262
[#263]: https://github.com/russellbanks/inno/pull/263
[#266]: https://github.com/russellbanks/inno/pull/266
[#267]: https://github.com/russellbanks/inno/pull/267
[#268]: https://github.com/russellbanks/inno/pull/268

[Unreleased]: https://github.com/russellbanks/inno/compare/v0.8.0...HEAD
[0.8.0]: https://github.com/russellbanks/inno/compare/v0.7.6...v0.8.0
