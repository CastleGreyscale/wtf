//! thumbd: WTF's thumbnail service. It runs on the file server and does
//! every full-file read there, next to the disks, so browsing a share over
//! the network moves a few KB per item instead of whole EXRs. It reuses
//! wtf-core's decoders, sRGB view, metadata readers, grouping and cache, so
//! what it makes matches what WTF would make itself.
//!
//! Read-only toward the files: it reads under `roots` only, and writes
//! nothing but its own cache.

pub mod config;
pub mod scan;
pub mod serve;

pub use config::Config;
pub use serve::Server;
