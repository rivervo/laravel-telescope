//! The package's settings: `config/telescope.php`.

use laravel::config::Section;

/// The package's settings: `config/telescope.php`, with the same environment variables and
/// defaults. Each watcher has its switch and options.
#[derive(Debug, Clone, Section)]
pub struct TelescopeConfig {
    /// Turns Telescope on or off: `enabled`, `TELESCOPE_ENABLED`.
    #[env("TELESCOPE_ENABLED", default = true)]
    pub enabled: bool,

    /// The dashboard's path: `path`, `TELESCOPE_PATH`.
    #[env("TELESCOPE_PATH", default = "telescope")]
    pub path: String,

    /// The storage connection: `storage.database.connection`. `None` uses the default connection.
    pub connection: Option<String>,

    /// How many rows to insert at once: `storage.database.chunk`.
    #[section(default = 1000)]
    pub chunk: usize,

    /// Only record requests to these paths, with `*` wildcards: `only_paths`.
    #[section(default = Vec::new())]
    pub only_paths: Vec<String>,

    /// Don't record requests to these paths: `ignore_paths`.
    #[section(default = ["livewire*", "nova-api*", "pulse*", "_boost*", ".well-known*"].map(str::to_owned).to_vec())]
    pub ignore_paths: Vec<String>,

    /// `TELESCOPE_REQUEST_WATCHER`.
    #[env("TELESCOPE_REQUEST_WATCHER", default = true)]
    pub request_watcher: bool,
    /// The largest response body recorded, in kilobytes: `TELESCOPE_RESPONSE_SIZE_LIMIT`.
    #[env("TELESCOPE_RESPONSE_SIZE_LIMIT", default = 64)]
    pub response_size_limit: usize,
    /// Methods the request watcher ignores: `ignore_http_methods`.
    #[section(default = Vec::new())]
    pub ignore_http_methods: Vec<String>,
    /// Statuses the request watcher ignores: `ignore_status_codes`.
    #[section(default = Vec::new())]
    pub ignore_status_codes: Vec<u16>,

    /// `TELESCOPE_QUERY_WATCHER`.
    #[env("TELESCOPE_QUERY_WATCHER", default = true)]
    pub query_watcher: bool,
    /// Queries at least this many milliseconds long are tagged `slow`: `slow`.
    #[section(default = 100.0)]
    pub slow_query_ms: f64,

    /// `TELESCOPE_EXCEPTION_WATCHER`.
    #[env("TELESCOPE_EXCEPTION_WATCHER", default = true)]
    pub exception_watcher: bool,

    /// `TELESCOPE_LOG_WATCHER`.
    #[env("TELESCOPE_LOG_WATCHER", default = true)]
    pub log_watcher: bool,
    /// The lowest level recorded: `level`.
    #[section(default = "error".to_owned())]
    pub log_level: String,

    /// `TELESCOPE_JOB_WATCHER`.
    #[env("TELESCOPE_JOB_WATCHER", default = true)]
    pub job_watcher: bool,

    /// `TELESCOPE_MODEL_WATCHER`.
    #[env("TELESCOPE_MODEL_WATCHER", default = true)]
    pub model_watcher: bool,

    /// `TELESCOPE_EVENT_WATCHER`.
    #[env("TELESCOPE_EVENT_WATCHER", default = true)]
    pub event_watcher: bool,

    /// Request headers whose values are hidden: `Telescope::$hiddenRequestHeaders`.
    #[section(default = ["authorization", "php-auth-pw", "cookie"].map(str::to_owned).to_vec())]
    pub hidden_request_headers: Vec<String>,
    /// Request parameters whose values are hidden: `Telescope::$hiddenRequestParameters`.
    #[section(default = ["_token", "password", "password_confirmation"].map(str::to_owned).to_vec())]
    pub hidden_request_parameters: Vec<String>,
    /// Response parameters whose values are hidden: `Telescope::$hiddenResponseParameters`.
    #[section(default = Vec::new())]
    pub hidden_response_parameters: Vec<String>,

    /// Use the dark theme: `Telescope::night()`.
    #[section(default = false)]
    pub dark_theme: bool,
}

impl TelescopeConfig {
    /// Whether a watcher by `EntryType` is on: `config('telescope.watchers.*')`.
    #[must_use]
    pub fn watcher_enabled(&self, entry_type: &str) -> Option<bool> {
        Some(match entry_type {
            "request" => self.request_watcher,
            "query" => self.query_watcher,
            "exception" => self.exception_watcher,
            "log" => self.log_watcher,
            "job" => self.job_watcher,
            "model" => self.model_watcher,
            "event" => self.event_watcher,
            _ => return None,
        })
    }
}

/// The application's settings, or the defaults outside an application.
pub(crate) fn current() -> TelescopeConfig {
    if laravel::context::Context::current().is_none() {
        return TelescopeConfig::default();
    }

    laravel::config().get::<TelescopeConfig>().cloned().unwrap_or_default()
}
