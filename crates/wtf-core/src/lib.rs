//! WTF core: listing, sequence grouping, metadata, thumbnails and the
//! background work behind them, independent of any GUI toolkit so it can
//! later be shared with FUK or a CLI.

pub mod ai;
pub mod color;
pub mod config;
pub mod engine;
pub mod fuk;
pub mod group;
pub mod item;
pub mod launch;
pub mod meta;
pub mod nuke;
pub mod ops;
pub mod paths;
pub mod places;
pub mod play;
pub mod project;
pub mod pull;
pub mod seq;
pub mod service;
pub mod storage;
pub mod tasks;
pub mod thumbs;
pub mod tools;
pub mod view;
pub mod watch;

pub use config::Config;
pub use engine::{Core, Event, Events, Opened, RequestId, Settings, ThumbJob};
pub use group::{EntryFlags, Grouper, ListingStats};
pub use item::{Item, ItemKind, MediaClass, Sequence, compare_items};
pub use meta::{Format, Meta};
pub use ops::{Ops, Outcome, Target};
pub use places::{Place, PlaceKind};
pub use seq::PatternStyle;
pub use storage::Storage;
pub use thumbs::ThumbSize;
