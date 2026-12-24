# CLAUDE.md

This file provides guidance to Claude Code (claude.ai/code) when working with code in this repository.

## Overview

A Cargo workspace with two crates:

- **`core/`**: the `inno` library, published to crates.io. It is a read-only parser for Inno Setup installer `.exe` files and supports Inno Setup versions up to 7.1.x (`MAX_SUPPORTED_VERSION` in `core/src/lib.rs`). `#![forbid(unsafe_code)]`.
- **root package (`cli/src/main.rs`)**: `innex`, a ratatui TUI and extractor built on `inno`. It serves as the reference consumer of the library. It is not published.

Both crates share their version and edition (2024) through `[workspace.package]`. `inno`'s MSRV is the workspace's (1.93). innex declares its own, 1.100, because it uses `std::mem::DropGuard`; it is not published, so this does not affect library users. Do not use newer-than-1.93 APIs in `core/`. The project's reference implementations are innoextract and the Inno Setup source (`jrsoftware/issrc`). Code comments often link to specific `issrc` tags, and fixes are often described as matching innoextract's behavior.

## Commands

```sh
cargo build                                   # builds innex + inno
cargo run -- path/to/setup.exe                # TUI viewer
cargo run -- path/to/setup.exe --debug        # dump {:#?} of the whole parsed structure
cargo run -- setup.exe -e outdir [-f REGEX]   # extract files (regex matched against destination)

cargo test --workspace --all-features         # unit + doc tests (fast, offline)
cargo test -p inno <name>                     # single test by name filter
cargo test -p inno --all-features -- --ignored              # integration tests (download real installers)
cargo test -p inno --test inno_versions -- --ignored        # one integration test file

cargo clippy                                  # CI runs with RUSTFLAGS=-D warnings
cargo +nightly fmt                            # rustfmt.toml uses unstable options; stable fmt ignores them
```

CI (`.github/workflows/ci.yml`) also runs:
- `cargo hack check --feature-powerset --optional-deps` and `cargo hack test --workspace --feature-powerset --optional-deps`. Code must compile under every combination of the `chrono`, `jiff`, `decrypt`, and `extract` features.
- `cargo hack --workspace msrv verify`, `cargo minimal-versions check --workspace`, and `cargo-machete`, which checks for unused dependencies.
- `cargo publish --package inno --dry-run`

Pushing a `v*` tag publishes `inno` to crates.io, then creates a GitHub release from that version's `CHANGELOG.md` section (`release.yml`).

### Integration tests
Everything in `core/tests/` is `#[ignore]`d because these tests download official Inno Setup installers at runtime (`tests/common/mod.rs::download_inno_version`, which builds GitHub or jrsoftware.org URLs from a semver string). `inno_versions.rs` is an `rstest` matrix over every supported release. Add each new Inno Setup release to that list. Test files that need `extract` start with `#![cfg(feature = "extract")]` so the feature powerset still compiles.

## Architecture (core)

### Parse pipeline: `Inno::new` in `core/src/lib.rs`
1. **`loader::SetupLoader`**: walks the PE (`pe/`: DOS, COFF, and optional headers, section table, resource directory) to find the setup loader resource. That resource gives the header and data offsets.
2. **`InnoVersion::read`**: reads the 64-byte version string (`"Inno Setup Setup Data (x.y.z) (u)"`) and derives the variant flags (`UNICODE`, `ISX`, `BITS_16`).
3. **Version ambiguity retry**: some Inno releases changed the on-disk format without bumping the version string. `InnoVersion::ambiguous_candidates()` lists alternative versions. `Inno::new` rewinds the reader and re-parses with each candidate until one succeeds.
4. **`InnoInner::read_stream`**: for 6.5 and later, reads an `EncryptionHeader` first. It then opens an `InnoStreamReader` (`read/stream.rs`), which checks the CRC'd stream header, picks LZMA1, zlib, or stored compression, and reads through `read/block.rs` (4 KiB CRC32-checked blocks) and `read/decoder.rs`. The **primary** header stream holds `Header`, then languages, then every entry list in a fixed order (messages, permissions, types, components, tasks, dirs, ISSigKeys, files, icons, ini, registry, install/uninstall delete, install/uninstall run), then `Wizard`. Before 4.0 the wizard comes before messages. `reader.reset()` then opens the **secondary** stream of `FileLocation`s. Both streams must end exactly (`check_end_of_stream`). Leftover bytes almost always mean a field was read at the wrong version.
5. **Text decoding**: Unicode installers use UTF-16LE. ANSI installers use a codepage taken from the language entries, with Windows-1252 as the fallback. `Header::decode(codepage)` runs after the languages are read.

### Version-gated field reading (the core pattern)
Every entry type in `core/src/entry/` and the header in `core/src/header/` has a `read(reader, codepage, version)` that mirrors the Inno Setup struct for that version. Fields are added, removed, or widened according to version comparisons. `InnoVersion` implements `PartialOrd` against `u8` and tuples, so all of these work:

```rust
if version >= (4, 0, 1) { ... }          // tuple
if version >= (6, 7) { ... }             // (major, minor)
if version >= 4 || (version.is_isx() && version >= (1, 3, 24)) { ... }
```

Flag sets are packed bitfields whose membership depends on the version. Use the `read_flags!` macro (`header/flag_reader.rs`) and list flags in the exact order Inno Setup declares them, with `if version >= ... => FLAG` for conditional ones. Order matters because each flag occupies the next bit. 3-byte bitfields are padded to 4 bytes.

Primitive reads go through `read::ReadBytesExt` (`read_u32::<LE>()`, `read_t::<T: FromBytes>()`, `read_decoded_pascal_string(codepage)`). Many fixed-layout structs derive `zerocopy` traits.

Adding support for a new Inno Setup version usually means: bump `MAX_SUPPORTED_VERSION`, compare the `issrc` struct definitions against the previous tag, add version-gated fields or flags to the affected `read` functions, and add the release to `tests/inno_versions.rs`.

### Extraction (`extract` feature)
`Inno::files()`, `filtered_files(pred)`, and `streaming_files(pred)` (in `core/src/iterator/`) read file data from the executable (`read::Embedded`) or from `.bin` slices next to it (`slice::Slices`; use `Inno::open(path)` or `.located_at(path)` so they can be found). `read/data_chunk.rs` and `read/chunk/` handle per-chunk compression (zlib, LZMA1, LZMA2), encryption (`encryption/`), and the CALL/JMP instruction filters (`entry/location/compression_filter.rs`). Checksums (CRC32, Adler32, MD5, SHA-1, SHA-256 in `entry/checksum/`) are verified as data is read. Many files can share one `FileLocation`, so iterators must not de-duplicate entries by location.

### Decryption (`decrypt` feature)
`encryption/key.rs` turns a password into a `DecryptionKey`: before 6.4 the encoded password itself (each ARC4 chunk is keyed with SHA-1 or MD5 of its 8-byte salt plus the password, then 1000 keystream bytes are discarded), and from 6.4 a PBKDF2-SHA256 key over the UTF-16LE password plus the base nonce. Each XChaCha20 stream's nonce is the base nonce XORed with its start offset and first slice. XChaCha20 is built as Inno Setup builds it, HChaCha20 then `ChaCha20Legacy` with its 64-bit counter, because `chacha20::XChaCha20` has a 32-bit counter and panics past 256 GiB. Before 6.4, an ANSI installer's password hash used the compiling machine's codepage, which is not recorded, so `derive` tries the installer's, its languages' and the other Windows ANSI codepages until the hash matches. Streams without a chunk use reserved slices (`!0` for the password test, `!1` and `!2` for the primary and secondary header streams of a 6.5+ `Encryption=full` installer). Header decryption happens in `InnoBlockReader` after each block's CRC check, with one keystream across blocks. Chunk decryption wraps the source in `encryption::Decrypt` after the magic (and ARC4 salt), before decompression. Without the feature, `Cipher` and `DecryptionKey` are empty enums so the plumbing still compiles.

### Path templates (`core/src/path/`)
Fields that hold an Inno Setup path, such as `File::destination`, `Icon::filename`, or `Ini::file_path`, return `InnoPath<'_>` rather than `&str`. An `InnoPath` is a template mixing literal text with `{constants}`. `InnoPath::to_relative_path(resolver)` is the only way to turn one into a path that is safe to join onto a directory: it always rejects `..`, absolute paths, invalid characters, and reserved names such as `CON`. A `ResolveConstant` (`ByName`, or a closure via `path::from_fn`) decides what each constant expands to. Never join a raw destination string onto a directory. New getters for path fields should return `InnoPath` too.

`Inno` methods are thin delegates to `InnoInner`. When adding an accessor, add it to both.

## Architecture (cli)
`cli/src/main.rs` only dispatches on the `args::Command` that `args.rs` parses: `View` runs the TUI (`tui/`), `Dump` prints the parsed structure, and `Extract` runs `extract.rs`. `extract.rs` streams each file through `Inno::streaming_files` into a `.part` file, which is renamed into place once the checksum has passed.

The TUI (`cli/src/tui/`):
- `pages/` has one module per entry type. Each one only returns an `EntryTable` built from a list of `Column`s: a header, a cell function, and a sizing (`Column::new` sizes to the widest cell, `.fixed()` stops it shrinking, `.fill()` takes leftover width). `pages::all` builds the tabs in order and drops empty tables. To add a page, write a module with a `table` function and add it to `pages::all`. The title passed to `EntryTable::new` is used for both the tab and the frame.
- `table/` holds the table machinery. `ScrollModel` is the view offset and the selection, with no drawing. `TableView` draws the frame, header, highlight, hover, and scrollbar, and records the geometry it drew. All mouse hit-testing (`row_at`, `scrollbar_hit`, `press`, `drag`) uses that recorded geometry, so it always matches the screen. `EntryTable` measures column widths once with the same cell functions it draws with, and builds only the rows in view. Rows must be one line tall.
- `input.rs` turns crossterm events into `Action`s. `App::update(Action)` (`app.rs`) applies them to the `TabBar` (`tabs.rs`) or to the current page's `TableView`, so behaviour can be tested without a terminal. `terminal::init` returns a `std::mem::DropGuard` around the terminal that restores it, including mouse capture, when dropped, which also happens during a panic. A chained panic hook turns mouse capture off if a panic aborts instead of unwinding.

## Style
- `rustfmt.toml`: `imports_granularity = "Crate"`, `group_imports = "StdExternalCrate"` (std / external / crate groups). Requires nightly rustfmt.
- Public getters are usually `#[must_use] #[inline] pub const fn` returning `Option<&str>` or slices. Doc comments use `#[doc(alias = "...")]` to give the original Inno Setup (Pascal) field name.
