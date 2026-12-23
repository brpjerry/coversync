//! Stands in for the `paste` crate, which is no longer maintained
//! (RUSTSEC-2024-0436). lofty builds its tag accessors with its one macro;
//! the root Cargo.toml's `[patch.crates-io]` puts this in its place, which
//! passes everything on to `pastey`, the maintained successor. It can go
//! once lofty stops using `paste`.

pub use pastey::paste;
