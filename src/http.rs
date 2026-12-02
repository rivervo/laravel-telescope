//! The dashboard and its JSON API: `routes/web.php`, `HomeController`, `EntryController` and its
//! subclasses, `ExceptionController`, `MailHtmlController`, `MailEmlController`,
//! `MonitoredTagController`, `RecordingController`, `EntriesController` and the `Authorize`
//! middleware.

use std::sync::Arc;

use futures_util::future::BoxFuture;
use laravel::http::{Middleware, Next, Request, Response};
use laravel::routing::{Params, Router};
use serde_json::{Map, Value, json};

use crate::config::{self, TelescopeConfig};
use crate::entry::entry_type;
use crate::storage::{EntriesRepository, EntryQueryOptions, EntryResult};

/// Decides who may open the dashboard: `Telescope::auth()`.
pub type AuthUsing = Arc<dyn Fn(&http::request::Parts) -> BoxFuture<'_, bool> + Send + Sync>;

/// The application's `auth()` callback, kept in its container so each application has its own.
#[derive(Clone)]
pub(crate) struct DashboardAuth(pub(crate) AuthUsing);

/// `Telescope::check()`: the `auth()` callback, or only in the `local` environment.
pub async fn check(request: &http::request::Parts) -> bool {
    match laravel::resolve::<DashboardAuth>().await {
        Ok(auth) => (auth.0)(request).await,
        Err(_) => laravel::config().app.env.is_local(),
    }
}

/// `Telescope::cspNonce()`: sets the Content Security Policy nonce that the dashboard's `<style>`,
/// `<script>` and stylesheet `<link>` tags carry, for the current request.
///
/// It sets the request's [`laravel::view::use_csp_nonce`], which the dashboard reads, so an
/// application whose CSP middleware already calls that (such as laravel-csp's) doesn't need it.
/// Without a nonce, the tags have no `nonce` attribute. An empty string clears the nonce.
///
/// # Panics
///
/// Panics outside of the application.
#[track_caller]
pub fn csp_nonce(nonce: impl Into<String>) {
    laravel::view::use_csp_nonce(nonce);
}

/// ` nonce="..."` with the request's CSP nonce, or nothing: `Telescope::$nonceAttribute`.
fn nonce_attribute() -> String {
    laravel::view::csp_nonce()
        .map(|nonce| format!(" nonce=\"{}\"", escape(&nonce)))
        .unwrap_or_default()
}

/// `Authorize`: a `403` unless [`check`] allows the request.
#[derive(Debug, Clone, Copy, Default)]
pub struct Authorize;

impl Middleware for Authorize {
    async fn handle(&self, request: Request, next: Next) -> laravel::Result<Response> {
        let (parts, body) = request.into_http().into_parts();
        if !check(&parts).await {
            return Err(laravel::abort(403));
        }
        Ok(next
            .run(Request::from_http(http::Request::from_parts(parts, body)))
            .await)
    }
}

const PAUSE_KEY: &str = "telescope:pause-recording";

/// Whether recording is paused: `cache('telescope:pause-recording')`.
pub(crate) async fn paused() -> bool {
    laravel::cache::get::<bool>(PAUSE_KEY)
        .await
        .ok()
        .flatten()
        .unwrap_or(false)
}

/// Pauses recording for 30 days, as `RecordingController` and `telescope:pause` do.
pub(crate) async fn pause() -> laravel::Result<()> {
    laravel::cache::put(PAUSE_KEY, true, laravel::time::SignedDuration::from_hours(30 * 24)).await?;
    Ok(())
}

/// Resumes recording.
pub(crate) async fn resume() -> laravel::Result<()> {
    laravel::cache::forget(PAUSE_KEY).await?;
    Ok(())
}

/// `Telescope::css()`, `Telescope::js()` and `scriptVariables()` on the `layout` view.
async fn layout(config: &TelescopeConfig) -> String {
    let styles = if config.dark_theme {
        include_str!("../resources/dist/styles-dark.css")
    } else {
        include_str!("../resources/dist/styles.css")
    };
    let nonce = nonce_attribute();
    let css = format!(
        "<style{nonce}>{}</style>\n    <style{nonce}>{styles}</style>",
        include_str!("../resources/dist/app.css")
    );
    let variables = json!({
        "path": config.path,
        "timezone": "UTC",
        "recording": !paused().await,
    });
    let js = format!(
        "<script type=\"module\"{nonce}>\n    window.Telescope = {};\n    {}\n</script>",
        serde_json::to_string(&variables)
            .unwrap_or_default()
            .replace("</", "<\\/"),
        include_str!("../resources/dist/app.js")
            .replace("\r\n", "\n")
            .replace('\r', "\n"),
    );
    let name = &laravel::config().app.name;
    let app_name = if name.is_empty() {
        String::new()
    } else {
        format!(" - {}", escape(name))
    };
    include_str!("../resources/layout.html")
        .replace("__TELESCOPE_NONCE__", &nonce)
        .replace(
            "__TELESCOPE_CSRF__",
            &escape(&laravel::session::csrf_token().unwrap_or_default()),
        )
        .replace("__TELESCOPE_APP_NAME__", &app_name)
        .replace("__TELESCOPE_CSS__", &css)
        .replace("__TELESCOPE_JS__", &js)
}

fn escape(text: &str) -> String {
    text.replace('&', "&amp;")
        .replace('<', "&lt;")
        .replace('>', "&gt;")
        .replace('"', "&quot;")
        .replace('\'', "&#039;")
}

/// `GET /telescope/{view?}`: `HomeController::index()`.
async fn home() -> laravel::Result<Response> {
    let html = layout(&config::current()).await;
    let mut response = Response::new(html);
    response.headers_mut().insert(
        http::header::CONTENT_TYPE,
        http::HeaderValue::from_static("text/html; charset=UTF-8"),
    );
    Ok(response)
}

fn json_response(value: &Value) -> Response {
    let mut response = Response::new(value.to_string());
    response.headers_mut().insert(
        http::header::CONTENT_TYPE,
        http::HeaderValue::from_static("application/json"),
    );
    response
}

fn empty_response() -> Response {
    Response::new(String::new())
}

fn string(params: &Map<String, Value>, key: &str) -> Option<String> {
    match params.get(key)? {
        Value::String(text) if !text.is_empty() => Some(text.clone()),
        Value::Number(number) => Some(number.to_string()),
        _ => None,
    }
}

/// `EntryQueryOptions::fromRequest()`.
pub(crate) fn options_from(params: &Map<String, Value>) -> EntryQueryOptions {
    EntryQueryOptions {
        batch_id: string(params, "batch_id"),
        tag: string(params, "tag"),
        family_hash: string(params, "family_hash"),
        before_sequence: string(params, "before").and_then(|before| before.parse().ok()),
        uuids: params.get("uuids").and_then(Value::as_array).map(|uuids| {
            uuids
                .iter()
                .filter_map(|uuid| uuid.as_str().map(str::to_owned))
                .collect()
        }),
        limit: string(params, "take").and_then(|take| take.parse().ok()).unwrap_or(50),
    }
}

/// `EntryController::status()`.
async fn status(kind: &str) -> &'static str {
    let config = config::current();
    if !config.enabled {
        return "disabled";
    }
    if paused().await {
        return "paused";
    }
    match config.watcher_enabled(kind) {
        Some(true) => "enabled",
        _ => "off",
    }
}

/// `EntryResult::generateAvatar()`: a Gravatar for the entry's user's email.
fn with_avatar(entry: &EntryResult) -> Value {
    let mut value = serde_json::to_value(entry).unwrap_or(Value::Null);
    let email = entry
        .content
        .get("user")
        .and_then(|user| user.get("email"))
        .and_then(Value::as_str)
        .filter(|email| !email.is_empty());
    if let Some(email) = email
        && let Some(user) = value
            .get_mut("content")
            .and_then(|content| content.get_mut("user"))
            .and_then(Value::as_object_mut)
    {
        let avatar = format!(
            "https://www.gravatar.com/avatar/{:x}?s=200",
            md5::compute(email.to_lowercase().as_bytes())
        );
        user.insert("avatar".to_owned(), Value::String(avatar));
    }
    value
}

async fn index(kind: &'static str, request: Request) -> laravel::Result<Response> {
    let params: Map<String, Value> = crate::query_input::input(&request).unwrap_or_default();
    let entries = EntriesRepository.get(Some(kind), &options_from(&params)).await?;
    Ok(json_response(
        &json!({ "entries": entries, "status": status(kind).await }),
    ))
}

async fn show_entry(id: &str) -> laravel::Result<Response> {
    let entry = EntriesRepository.find(id).await?;
    let batch = EntriesRepository
        .get(
            None,
            &EntryQueryOptions {
                batch_id: Some(entry.batch_id.clone()),
                limit: -1,
                ..EntryQueryOptions::default()
            },
        )
        .await?;
    Ok(json_response(&json!({ "entry": with_avatar(&entry), "batch": batch })))
}

async fn show(Params(id): Params<String>) -> laravel::Result<Response> {
    show_entry(&id).await
}

macro_rules! index_for {
    ($($name:ident => $kind:expr),* $(,)?) => {
        $(
            async fn $name(request: Request) -> laravel::Result<Response> {
                index($kind, request).await
            }
        )*
    };
}

index_for! {
    mail_index => entry_type::MAIL,
    exceptions_index => entry_type::EXCEPTION,
    logs_index => entry_type::LOG,
    notifications_index => entry_type::NOTIFICATION,
    jobs_index => entry_type::JOB,
    batches_index => entry_type::BATCH,
    events_index => entry_type::EVENT,
    gates_index => entry_type::GATE,
    cache_index => entry_type::CACHE,
    queries_index => entry_type::QUERY,
    models_index => entry_type::MODEL,
    requests_index => entry_type::REQUEST,
    views_index => entry_type::VIEW,
    commands_index => entry_type::COMMAND,
    schedule_index => entry_type::SCHEDULED_TASK,
    redis_index => entry_type::REDIS,
    client_requests_index => entry_type::CLIENT_REQUEST,
}

/// `DumpController::index()`: also sets the dump watcher's 4-second cache key.
async fn dumps(request: Request) -> laravel::Result<Response> {
    let _ = laravel::cache::put(
        "telescope:dump-watcher",
        true,
        laravel::time::SignedDuration::from_secs(4),
    )
    .await;
    let params: Map<String, Value> = crate::query_input::input(&request).unwrap_or_default();
    let entries = EntriesRepository
        .get(Some(entry_type::DUMP), &options_from(&params))
        .await?;
    Ok(json_response(
        &json!({ "dump": "", "entries": entries, "status": status(entry_type::DUMP).await }),
    ))
}

/// `PUT /telescope-api/exceptions/{id}`: `ExceptionController::update()`, `resolved_at=now`.
async fn update_exception(Params(id): Params<String>, request: Request) -> laravel::Result<Response> {
    let params: Map<String, Value> = crate::query_input::input(&request).unwrap_or_default();
    let entry = EntriesRepository.find(&id).await?;
    if params.get("resolved_at").and_then(Value::as_str) == Some("now") {
        let now = laravel::now().timestamp().strftime("%Y-%m-%d %H:%M:%S").to_string();
        let mut changes = Map::new();
        changes.insert("resolved_at".to_owned(), Value::String(now));
        EntriesRepository
            .update(&entry.id, &entry.entry_type, changes, &[], &[])
            .await?;
    }
    show_entry(&id).await
}

/// `MailHtmlController::show()`.
async fn mail_preview(Params(id): Params<String>) -> laravel::Result<Response> {
    let entry = EntriesRepository.find(&id).await?;
    let html = entry
        .content
        .get("html")
        .and_then(Value::as_str)
        .unwrap_or_default()
        .to_owned();
    let mut response = Response::new(html);
    let headers = response.headers_mut();
    headers.insert(
        http::header::CONTENT_TYPE,
        http::HeaderValue::from_static("text/html; charset=UTF-8"),
    );
    headers.insert(
        http::header::CONTENT_SECURITY_POLICY,
        http::HeaderValue::from_static("sandbox allow-popups allow-popups-to-escape-sandbox"),
    );
    headers.insert(
        http::header::X_CONTENT_TYPE_OPTIONS,
        http::HeaderValue::from_static("nosniff"),
    );
    Ok(response)
}

/// `MailEmlController::show()`.
async fn mail_download(Params(id): Params<String>) -> laravel::Result<Response> {
    let entry = EntriesRepository.find(&id).await?;
    let raw = entry
        .content
        .get("raw")
        .and_then(Value::as_str)
        .unwrap_or_default()
        .to_owned();
    let mut response = Response::new(raw);
    let headers = response.headers_mut();
    headers.insert(
        http::header::CONTENT_TYPE,
        http::HeaderValue::from_static("message/rfc822"),
    );
    if let Ok(value) = http::HeaderValue::from_str(&format!("attachment; filename=\"mail-{id}.eml\"")) {
        headers.insert(http::header::CONTENT_DISPOSITION, value);
    }
    Ok(response)
}

/// `MonitoredTagController::index()`.
async fn monitored_tags() -> laravel::Result<Response> {
    Ok(json_response(&json!({ "tags": EntriesRepository.monitoring().await? })))
}

/// `MonitoredTagController::store()`.
async fn monitor_tag(request: Request) -> laravel::Result<Response> {
    let params: Map<String, Value> = crate::query_input::input(&request).unwrap_or_default();
    if let Some(tag) = string(&params, "tag") {
        EntriesRepository.monitor(&[tag]).await?;
    }
    Ok(empty_response())
}

/// `MonitoredTagController::destroy()`.
async fn stop_monitoring_tag(request: Request) -> laravel::Result<Response> {
    let params: Map<String, Value> = crate::query_input::input(&request).unwrap_or_default();
    if let Some(tag) = string(&params, "tag") {
        EntriesRepository.stop_monitoring(&[tag]).await?;
    }
    Ok(empty_response())
}

/// `RecordingController::toggle()`.
async fn toggle_recording() -> laravel::Result<Response> {
    if paused().await {
        resume().await?;
    } else {
        pause().await?;
    }
    Ok(empty_response())
}

/// `EntriesController::destroy()`.
async fn clear_entries() -> laravel::Result<Response> {
    EntriesRepository.clear().await?;
    Ok(empty_response())
}

/// Registers the dashboard and its API under the configured path, behind the `web` group's
/// middleware and [`Authorize`], as `TelescopeServiceProvider::registerRoutes()` does.
pub fn routes(router: &mut Router, config: &TelescopeConfig) {
    let prefix = format!("/{}", config.path.trim_matches('/'));
    router.prefix(&prefix).middleware(Authorize).group(|route| {
        route.post("/telescope-api/mail", mail_index);
        route.get("/telescope-api/mail/{id}", show);
        route.get("/telescope-api/mail/{id}/preview", mail_preview);
        route.get("/telescope-api/mail/{id}/download", mail_download);

        route.post("/telescope-api/exceptions", exceptions_index);
        route.get("/telescope-api/exceptions/{id}", show);
        route.put("/telescope-api/exceptions/{id}", update_exception);

        route.post("/telescope-api/dumps", dumps);

        route.post("/telescope-api/logs", logs_index);
        route.get("/telescope-api/logs/{id}", show);

        route.post("/telescope-api/notifications", notifications_index);
        route.get("/telescope-api/notifications/{id}", show);

        route.post("/telescope-api/jobs", jobs_index);
        route.get("/telescope-api/jobs/{id}", show);

        route.post("/telescope-api/batches", batches_index);
        route.get("/telescope-api/batches/{id}", show);

        route.post("/telescope-api/events", events_index);
        route.get("/telescope-api/events/{id}", show);

        route.post("/telescope-api/gates", gates_index);
        route.get("/telescope-api/gates/{id}", show);

        route.post("/telescope-api/cache", cache_index);
        route.get("/telescope-api/cache/{id}", show);

        route.post("/telescope-api/queries", queries_index);
        route.get("/telescope-api/queries/{id}", show);

        route.post("/telescope-api/models", models_index);
        route.get("/telescope-api/models/{id}", show);

        route.post("/telescope-api/requests", requests_index);
        route.get("/telescope-api/requests/{id}", show);

        route.post("/telescope-api/views", views_index);
        route.get("/telescope-api/views/{id}", show);

        route.post("/telescope-api/commands", commands_index);
        route.get("/telescope-api/commands/{id}", show);

        route.post("/telescope-api/schedule", schedule_index);
        route.get("/telescope-api/schedule/{id}", show);

        route.post("/telescope-api/redis", redis_index);
        route.get("/telescope-api/redis/{id}", show);

        route.post("/telescope-api/client-requests", client_requests_index);
        route.get("/telescope-api/client-requests/{id}", show);

        route.get("/telescope-api/monitored-tags", monitored_tags);
        route.post("/telescope-api/monitored-tags", monitor_tag);
        route.post("/telescope-api/monitored-tags/delete", stop_monitoring_tag);

        route.post("/telescope-api/toggle-recording", toggle_recording);

        route.delete("/telescope-api/entries", clear_entries);

        route.get("/", home);
        route.get("/{*view}", home);
    });
}
