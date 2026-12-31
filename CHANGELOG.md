# Changelog

All notable changes to this project will be documented in this file.

The format is based on [Keep a Changelog](https://keepachangelog.com/en/1.1.0/),
and this project adheres to [Semantic Versioning](https://semver.org/spec/v2.0.0.html).

## [Unreleased]

### Added

- `inno::path` module with `InnoPath`, a parsed Inno Setup path template such as
  `{app}\bin\foo.dll`. `InnoPath::to_relative_path` resolves constants through a `ResolveConstant`
  (`ByName`, or a closure via `path::from_fn`). It returns a `RelativePath` that is safe to join onto
  a directory, and rejects `..`, absolute paths, invalid characters and reserved names such as `CON`
  with a `PathError`. ([#223])
- With the `extract` feature, BZip2-compressed file data can be extracted. This covers both
  installers whose header specifies BZip2 and the per-file `BZIPPED` flag used before 4.0.1.
  Decoding uses the `bzip2` crate's pure-Rust libbzip2 port, so it does not need a C toolchain.
  ([#226])
- `Wizard::seven_zip_dll`, the 7-Zip library that installers from Inno Setup 6.5 bundle when the
  script sets `ArchiveExtraction`. ([#251])
- A `decrypt` feature for password-protected installers. `Inno::with_password`,
  `Inno::open_with_password` and `Inno::set_password` take the password, and check it whenever the
  installer records a way to, failing with `InnoError::IncorrectPassword` if it is wrong. With
  `extract`, encrypted files are decrypted as they are read: ARC4 with an MD5 or SHA-1 key from
  Inno Setup 4.2.2 to 6.3, and XChaCha20 with a PBKDF2-SHA256 key from 6.4. Installers from 6.5
  built with `Encryption=full` encrypt their setup data too, and can be read only with the password.
  An installer that asks for more than `MAX_KDF_ITERATIONS` (10,000,000) PBKDF2 iterations fails
  with `InnoError::TooManyKdfIterations` rather than tying up the CPU. ([#249])
- `Header::password_hash` and `Header::password_salt`, which installers before 6.4 check a password
  against. ([#249])
- `RegistryValueType` is now exported from `inno::entry`, so the type that `RegistryEntry::type`
  returns can be named. ([#217])
- `innex --password`, for installers that encrypt their setup data or files. The password can also
  come from the `INNEX_PASSWORD` environment variable, which keeps it out of process listings. A
  password from there is used only for installers that need one. If it is not valid Unicode, or
  is wrong for an installer that can be read without it, innex warns and carries on. ([#249])

### Changed

- **Breaking:** These getters now return `InnoPath` instead of `&str`: `File::destination`,
  `File::source`, `Directory::name`, `Icon::name`, `Icon::filename`, `Icon::working_directory`,
  `Icon::file`, `Ini::file_path`, `DeleteEntry::name`, `RunEntry::name`,
  `RunEntry::working_directory`, `Header::default_dir_name` and `Header::uninstall_files_dir`.
  ([#223], [#242])
- **Breaking:** `Compression` now defaults to `Stored`. Headers from 4.1.5 to 4.2.5 with an
  unrecognised compression byte now fail with `InvalidData`, as 4.2.6 and later already did.
  ([#226])
- **Breaking:** `InnoError` is now `#[non_exhaustive]`, so a `match` on it needs a wildcard arm.
  Some of its variants exist only with certain features, so without this, enabling a feature
  anywhere in a dependency graph could break a crate with an exhaustive `match`. ([#249])
- **Breaking:** `InnoError` has new variants: `PasswordRequired`, returned by `Inno::new` for an
  installer that encrypts its setup data, and, with `decrypt`, `IncorrectPassword` and
  `TooManyKdfIterations`.
  `InnoError::Encrypted` now means that an encrypted file was read without a password, or without
  the `decrypt` feature. ([#249])

- **Breaking:** `PascalString::as_str` now returns `Option<&str>`, which is `None` for a string that
  has not been decoded. `PascalString::into_string` now decodes such a string as Windows-1252, as its
  `Display` and `Debug` already did. ([#217])
- `Language::data`, `Permission::as_str`, `Directory::permissions` and `RegistryEntry::permissions`,
  which are binary data, now have a character from U+0000 to U+00FF for each byte. Previously, they
  were empty unless the data happened to be valid UTF-8. innex shows permissions and binary registry
  values as hex. ([#217])

### Removed

- **Breaking:** `File::normalized_destination`. Use `File::destination()` and then
  `InnoPath::to_relative_path`. ([#223])
- **Breaking:** `InnoError::UnsupportedCompression`, `Compression::Unknown`, and
  `From<u8> for Compression`. Every compression method can now be decoded. ([#226])
- **Breaking:** `PartialEq` and `PartialOrd` between `InnoVersion` and `f32`. Compare against
  `(major, minor)` tuples instead, for example `version >= (6, 5)`. The `f32` impls decoded the
  minor version lossily and supported only single-digit minors. ([#227])

### Fixed

- `Language::language_name` is now decoded as UTF-16 for ANSI installers from 4.2.2. Previously, it
  was decoded with the language's codepage, which gave `E\0n\0g\0l\0i\0s\0h\0` for `English`.
  ([#217])
- A string with a sequence that is malformed in its codepage is no longer returned as empty. Each
  such sequence is now replaced with U+FFFD, and the rest of the string is kept. As this can give
  two files the same path, innex numbers the second, such as `foo (2).txt`, and warns. ([#217])
- `Language::license_text`, `Language::info_before` and `Language::info_after` are now decoded
  according to their byte order mark, which is removed, or with the language's codepage if they have
  none and are not valid UTF-8. Previously, they were empty unless they were valid UTF-8. ([#217])
- When an installer does not say which codepage a language uses, it is now the one that Windows uses
  for the language's ID. This applies to installers before 4.2.2, to languages whose
  `LanguageCodePage` is 0, and to license and info texts in Unicode installers. Previously, such text
  was decoded as Windows-1252, which gave `Èeština` for `Čeština`. ([#268])
- `RegistryEntry::value` is now decoded. Previously, a value from a Unicode installer had a NUL after
  each ASCII character, or was empty if it held most other characters, and a value from an ANSI
  installer was empty unless it happened to be valid UTF-8. A binary value is a character from U+0000
  to U+00FF for each byte. ([#217])
- Headers from 4.1.5 to 4.2.4 that use LZMA compression are now read as `Compression::LZMA1`.
  Previously, these were read as `Compression::Unknown`. ([#240])
- `.bin` slices written by Inno Setup 6.5.2 and later, which begin `idskb32` and record a 64-bit
  size, are now read. Previously, extracting from them failed with "does not begin like a slice of
  an installer". ([#248])
- Installers from Inno Setup 6.5 and later that set `ArchiveExtraction` to `enhanced`,
  `enhanced/nopassword` or `full` can now be read. Previously, they failed with "Unexpected data at
  end of primary Inno header stream", because the 7-Zip library bundled at its end was not read.
  ([#251])
- `files`, `filtered_files` and `streaming_files` carry on after a file fails. Previously, once a
  chunk failed to open (for an encrypted file, a missing `.bin` slice, a bad chunk magic or a
  corrupt LZMA1 stream header), the next file panicked. After a read failed part way through a
  solid chunk, the files after it in that chunk were reported as damaged; the chunk is now opened
  again for them. Where that can't help, the files after the point of failure fail at once for the
  rest of that iteration, rather than each decoding the chunk up to it: for corrupt data that fails
  in the same place twice, and for a `.bin` slice that is missing or cut short. The error names the
  slice. ([#253], [#254])
- A checksum mismatch in the 6.5 encryption header was reported as Adler-32 rather than CRC-32.
  ([#249])
- innex now finds the `.bin` slices beside an installer that keeps its data outside the executable.
  ([#249])
- `EncryptionHeader::encryption_use` now returns `Files` for an Inno Setup 6.4 installer that
  encrypts its files. Previously, it returned `None` for every 6.4 installer, since 6.4 records this
  with a header flag instead. ([#249])
- docs.rs now shows the APIs behind the `extract`, `chrono` and `jiff` features, each marked with
  the feature it needs. It used to build without features and leave them out. ([#260])

### Security

- A corrupt or malicious installer can no longer abort the process by declaring a string or wizard
  data length of up to 4 GiB. These buffers now grow in 10 KiB chunks as bytes arrive, as
  innoextract does, and reading fails with `UnexpectedEof` if the input ends early.
- A crafted installer can no longer make `files`, `filtered_files` or `streaming_files` panic. A
  setup loader table that gives a negative header or data offset is now refused, so `Inno::new`
  fails with `NotInnoFile`; a negative header offset used to be read as its absolute value. A
  chunk offset that overflows when added to the data offset is now an `InvalidData` error. ([#252])
- A crafted installer can no longer make `Inno::new` panic while it looks for the setup loader table.
  A resource entry that holds data where a directory is expected, and section or resource offsets
  that add up to more than a `u32` can hold, now make it fail with `NotInnoFile`. The offsets used to
  panic in debug builds and wrap in release builds. ([#213])
- A crafted installer can no longer abort the process through `files` or `filtered_files` by
  claiming a file size that its data does not back. These iterators set aside memory for a file's
  whole claimed size before reading any of it, and an allocation that fails aborts the process.
  They now set aside at most 16 MiB before any of a file has arrived. After that they grow the
  buffer as the data arrives, to no more than twice what has come, and stop at the claimed size
  unless the data goes past it. A file of the size it claims still fits exactly, though growing its
  buffer can briefly need about one and a half times its size. If the buffer cannot grow, reading
  that file fails with an `OutOfMemory` error. Both still hold each whole file in memory, so a file
  that really is that large can still exhaust it; `streaming_files` does not hold whole files.
  ([#255])

[Unreleased]: https://github.com/russellbanks/inno/compare/v0.7.6...HEAD
[#213]: https://github.com/russellbanks/inno/issues/213
[#217]: https://github.com/russellbanks/inno/issues/217
[#223]: https://github.com/russellbanks/inno/pull/223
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
[#268]: https://github.com/russellbanks/inno/pull/268
