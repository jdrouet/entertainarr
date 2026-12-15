# Hexagonal architecture enforced by crate boundaries

The domain and its use cases live in a core crate. That crate declares ports as traits and has no I/O dependencies. Each external system (SQLite, TMDB, MusicBrainz, prowlarr, the torrent client, Spotify, the HTTP API) gets an adapter crate that implements a port. A single binary crate wires the adapters together. Because the core crate's `Cargo.toml` contains no adapter or I/O crate, the compiler enforces the layering, which review alone misses.
