//! REMOVED — this module is no longer part of Zalo-Rust.
//!
//! The `config.json` HMAC-SHA256 integrity signing / tamper checking was
//! deliberately removed. The configuration is now a plain JSON file.
//!
//! The file is intentionally left on disk (Zalo-Rust never deletes files) but is
//! not declared in `main.rs`, so it is not compiled.
