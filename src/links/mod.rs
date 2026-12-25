//! 网址精灵 domain module.
//!
//! - [`model`]: pure data model, validation, ordering, recycle bin, taxonomy rules and search.
//! - [`store`]: atomic JSON persistence and the v1 → v2 migration.
//! - [`icons`]: asynchronous favicon fetching with an on-disk cache.
//! - [`exchange`]: import/export in the 网址精灵 `data.json` interchange format.

pub mod exchange;
mod icons;
mod model;
mod store;

pub use icons::{IconService, clear_cache as clear_icon_cache, favicon_key};
pub use model::{
    CardDraft, INBOX_CATEGORY_ID, INBOX_GROUP_ID, LinkBook, LinkCard, display_url, domain_of,
    normalize_url, now_unix,
};
pub use store::{config_dir, config_path, is_portable, load, save};
