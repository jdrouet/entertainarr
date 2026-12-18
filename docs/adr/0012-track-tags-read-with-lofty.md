# Embedded track tags read with lofty, in the library adapter

Importing an Album names each track from the tags embedded in its file. Reading them is file I/O, so core declares a port for it (ADR-0002), and the library adapter crate implements it, because that crate already reads downloaded files from local disk. No new workspace crate is added.

The adapter reads the title, the track number and the disc number with `lofty`. lofty reads metadata only and never decodes audio; property reading is off, so it does not scan the stream. Tags are read, never written: retagging is out of scope. A file whose tags cannot be parsed reads as having none, and the import falls back to the file name. A file that cannot be opened is an import error.

lofty is pure Rust, licensed MIT or Apache-2.0, and reads FLAC, MP3, MP4, Ogg Vorbis and Opus tags through one API. It and its dependencies enter the library crate only, so core stays free of them.

Considered options:

- `symphonia`: rejected. It is a demuxing and decoding framework: metadata is a by-product of opening a stream, and it pulls codec crates a tag reader does not need.
- `id3` plus `metaflac`: rejected. They cover only MP3 and FLAC, through two APIs, and leave MP4, Ogg and Opus unread.
- TagLib bindings: rejected because building them needs the C++ library and a C++ toolchain.
- Hand-written parsers: rejected because of the format edge cases (ID3 versions, unsynchronisation, MP4 atom layouts).
- Track names from file names only: rejected because track names must come from the embedded tags.
