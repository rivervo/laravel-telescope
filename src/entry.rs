//! `IncomingEntry`, `EntryType` and the recorder that batches entries per request, job or command.

use std::collections::HashMap;
use std::sync::{Mutex, OnceLock, PoisonError};

use serde_json::{Map, Value};

/// The types of entries: `EntryType`.
pub mod entry_type {
    /// `batch`.
    pub const BATCH: &str = "batch";
    /// `cache`.
    pub const CACHE: &str = "cache";
    /// `command`.
    pub const COMMAND: &str = "command";
    /// `dump`.
    pub const DUMP: &str = "dump";
    /// `event`.
    pub const EVENT: &str = "event";
    /// `exception`.
    pub const EXCEPTION: &str = "exception";
    /// `job`.
    pub const JOB: &str = "job";
    /// `log`.
    pub const LOG: &str = "log";
    /// `mail`.
    pub const MAIL: &str = "mail";
    /// `model`.
    pub const MODEL: &str = "model";
    /// `notification`.
    pub const NOTIFICATION: &str = "notification";
    /// `query`.
    pub const QUERY: &str = "query";
    /// `redis`.
    pub const REDIS: &str = "redis";
    /// `request`.
    pub const REQUEST: &str = "request";
    /// `schedule`.
    pub const SCHEDULED_TASK: &str = "schedule";
    /// `gate`.
    pub const GATE: &str = "gate";
    /// `view`.
    pub const VIEW: &str = "view";
    /// `client_request`.
    pub const CLIENT_REQUEST: &str = "client_request";
}

/// An entry to store: `IncomingEntry`.
#[derive(Debug, Clone, PartialEq)]
pub struct IncomingEntry {
    /// `uuid`, ordered by time.
    pub uuid: String,
    /// `batch_id`: the request, job or command it belongs to.
    pub batch_id: String,
    /// `type`.
    pub entry_type: String,
    /// `family_hash`, which groups entries such as the same exception.
    pub family_hash: Option<String>,
    /// `content`, with `hostname`.
    pub content: Map<String, Value>,
    /// `tags`.
    pub tags: Vec<String>,
    /// When it was recorded.
    pub recorded_at: laravel::time::Timestamp,
}

fn hostname() -> String {
    std::fs::read_to_string("/etc/hostname")
        .map(|name| name.trim().to_owned())
        .or_else(|_| std::env::var("HOSTNAME"))
        .unwrap_or_else(|_| "localhost".to_owned())
}

impl IncomingEntry {
    /// An entry of `entry_type` with `content`: `IncomingEntry::make($content)->type(..)`.
    #[must_use]
    pub fn make(entry_type: &str, mut content: Map<String, Value>) -> Self {
        content.insert("hostname".to_owned(), Value::String(hostname()));
        Self {
            uuid: uuid::Uuid::now_v7().to_string(),
            batch_id: String::new(),
            entry_type: entry_type.to_owned(),
            family_hash: None,
            content,
            tags: Vec::new(),
            recorded_at: laravel::now().timestamp(),
        }
    }

    /// `tags()`: adds tags once each.
    #[must_use]
    pub fn tags<S: Into<String>>(mut self, tags: impl IntoIterator<Item = S>) -> Self {
        for tag in tags {
            let tag = tag.into();
            if !self.tags.contains(&tag) {
                self.tags.push(tag);
            }
        }
        self
    }

    /// `withFamilyHash()`.
    #[must_use]
    pub fn with_family_hash(mut self, hash: Option<String>) -> Self {
        self.family_hash = hash;
        self
    }
}

/// The entries of each open batch, with when the batch started.
type Buffers = Mutex<HashMap<String, (laravel::time::Timestamp, Vec<IncomingEntry>)>>;

static BUFFERS: OnceLock<Buffers> = OnceLock::new();
const BATCH_KEY: &str = "laravel_telescope.batch";

tokio::task_local! {
    static STORING: ();
}

fn buffers() -> &'static Buffers {
    BUFFERS.get_or_init(|| Mutex::new(HashMap::new()))
}

const PAUSED_KEY: &str = "laravel_telescope.paused";

/// Whether Telescope records: `Telescope::isRecording()`. A request reads the pause from the
/// cache when it starts, as PHP's `Telescope::start()` does.
#[must_use]
pub fn is_recording() -> bool {
    if laravel::context::Context::current().is_some()
        && laravel::context::get_hidden::<bool>(PAUSED_KEY).unwrap_or(false)
    {
        return false;
    }
    crate::config::current().enabled
}

/// Remembers whether recording is paused for the current request or job.
pub(crate) fn set_paused(paused: bool) {
    if laravel::context::Context::current().is_some() {
        laravel::context::add_hidden(PAUSED_KEY, paused);
    }
}

/// The current batch: the request, job or command's id, made on first use.
pub(crate) fn batch_id() -> String {
    if laravel::context::Context::current().is_none() {
        return uuid::Uuid::now_v7().to_string();
    }
    if let Some(batch) = laravel::context::get_hidden::<String>(BATCH_KEY) {
        return batch;
    }
    let batch = uuid::Uuid::now_v7().to_string();
    laravel::context::add_hidden(BATCH_KEY, batch.clone());
    batch
}

/// Starts a new batch for the current context.
pub(crate) fn start_batch() -> String {
    let batch = uuid::Uuid::now_v7().to_string();
    if laravel::context::Context::current().is_some() {
        laravel::context::add_hidden(BATCH_KEY, batch.clone());
    }
    batch
}

/// Records an entry in the current batch: `Telescope::record()`.
pub fn record(mut entry: IncomingEntry) {
    if !is_recording() || STORING.try_with(|()| ()).is_ok() {
        return;
    }
    let config = crate::config::current();
    if config.watcher_enabled(&entry.entry_type) == Some(false) {
        return;
    }
    entry.batch_id = batch_id();
    // `IncomingEntry::user()`: the logged-in user and an `Auth:{id}` tag.
    if laravel::context::Context::current().is_some()
        && let Some(user) = laravel::context::get_hidden::<Value>(crate::watchers::USER_KEY)
    {
        if let Some(id) = user.get("id").filter(|id| !id.is_null()) {
            let tag = format!("Auth:{}", id.as_str().map_or_else(|| id.to_string(), str::to_owned));
            entry = entry.tags([tag]);
        }
        entry.content.insert("user".to_owned(), user);
    }
    let mut buffers = buffers().lock().unwrap_or_else(PoisonError::into_inner);
    buffers
        .entry(entry.batch_id.clone())
        .or_insert_with(|| (laravel::now().timestamp(), Vec::new()))
        .1
        .push(entry);
}

/// Takes the entries of a batch.
pub(crate) fn take_batch(batch: &str) -> Vec<IncomingEntry> {
    buffers()
        .lock()
        .unwrap_or_else(PoisonError::into_inner)
        .remove(batch)
        .map(|(_, entries)| entries)
        .unwrap_or_default()
}

/// Takes the entries of batches older than `seconds`.
pub(crate) fn take_stale(seconds: i64) -> Vec<IncomingEntry> {
    let now = laravel::now().timestamp().as_second();
    let mut buffers = buffers().lock().unwrap_or_else(PoisonError::into_inner);
    let stale: Vec<String> = buffers
        .iter()
        .filter(|(_, (started, _))| now - started.as_second() >= seconds)
        .map(|(batch, _)| batch.clone())
        .collect();
    stale
        .into_iter()
        .flat_map(|batch| buffers.remove(&batch).map(|(_, entries)| entries).unwrap_or_default())
        .collect()
}

/// Runs `work` without recording, as storing does.
pub(crate) async fn without_recording<F: Future>(work: F) -> F::Output {
    STORING.scope((), work).await
}
