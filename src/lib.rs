#![doc = include_str!("../README.md")]
#![allow(clippy::module_name_repetitions)]

mod commands;
mod config;
mod entry;
mod http;
mod provider;
mod query_input;
mod storage;
mod watchers;

pub use config::TelescopeConfig;
pub use entry::{IncomingEntry, entry_type, is_recording, record};
pub use http::{AuthUsing, Authorize, check, csp_nonce};
pub use provider::TelescopeServiceProvider;
pub use storage::{EntriesRepository, EntryQueryOptions, EntryResult};
pub use watchers::{LogWatcher, RecordRequests, RememberRequestUser};
