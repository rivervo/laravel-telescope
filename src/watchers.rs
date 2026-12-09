//! The watchers: `RequestWatcher`, `QueryWatcher`, `ExceptionWatcher`, `LogWatcher`,
//! `JobWatcher` and `ModelWatcher`, on Laravel Rust's hooks.

use std::fmt::Write as _;

use laravel::db::{Binding, QueryInfo};
use laravel::http::{Middleware, Next, Request, Response};
use laravel::model::{Created, Deleted, Model, Updated};
use serde_json::{Map, Value, json};
use tracing::field::{Field, Visit};
use tracing_subscriber::layer::Context as LayerContext;

use crate::config;
use crate::entry::{IncomingEntry, entry_type, record};

fn object(value: Value) -> Map<String, Value> {
    match value {
        Value::Object(map) => map,
        _ => Map::new(),
    }
}

/// Whether a path matches a pattern with `*` wildcards: `Str::is()`.
pub(crate) fn path_is(pattern: &str, path: &str) -> bool {
    let parts: Vec<&str> = pattern.split('*').collect();
    if parts.len() == 1 {
        return pattern == path;
    }
    let mut rest = path;
    for (index, part) in parts.iter().enumerate() {
        if index == 0 {
            let Some(stripped) = rest.strip_prefix(part) else {
                return false;
            };
            rest = stripped;
        } else if index == parts.len() - 1 {
            return part.is_empty() || rest.ends_with(part);
        } else if let Some(found) = rest.find(part) {
            rest = &rest[found + part.len()..];
        } else {
            return false;
        }
    }
    true
}

fn hide(map: &mut Map<String, Value>, hidden: &[String]) {
    for key in hidden {
        if map.get(key).is_some_and(|value| !value.is_null() && value != "") {
            map.insert(key.clone(), Value::String("********".to_owned()));
        }
    }
}

pub(crate) const USER_KEY: &str = "laravel_telescope.user";
const SESSION_KEY: &str = "laravel_telescope.session";

/// Resolves the logged-in user of a request as `{id, name, email}`.
pub(crate) type ResolveUser = fn(&http::request::Parts) -> futures_util::future::BoxFuture<'_, Option<Value>>;

/// The request's `Auth` for `U`. laravel-rust 0.3 made `Auth::of` crate-private, so this goes
/// through its public extractor on a copy of the request's head (the extensions share the
/// request's auth cache, so the user is loaded once).
async fn auth_of<U: laravel::auth::Authenticatable>(parts: &http::request::Parts) -> Option<laravel::auth::Auth<U>> {
    use axum::extract::FromRequestParts;

    let (mut head, ()) = http::Request::new(()).into_parts();
    head.method = parts.method.clone();
    head.uri = parts.uri.clone();
    head.version = parts.version;
    head.headers = parts.headers.clone();
    head.extensions = parts.extensions.clone();
    laravel::auth::Auth::<U>::from_request_parts(&mut head, &()).await.ok()
}

/// The request's logged-in `U`, as `IncomingEntry::user()` records it.
pub(crate) fn resolve_user<U>(parts: &http::request::Parts) -> futures_util::future::BoxFuture<'_, Option<Value>>
where
    U: laravel::auth::Authenticatable + Model + serde::Serialize,
{
    Box::pin(async move {
        let auth = auth_of::<U>(parts).await?;
        let user = auth.user().await.ok()??;
        let fields = serde_json::to_value(&user).unwrap_or(Value::Null);
        Some(json!({
            "id": serde_json::to_value(user.auth_id()).unwrap_or(Value::Null),
            "name": fields.get("name").cloned().unwrap_or(Value::Null),
            "email": fields.get("email").cloned().unwrap_or(Value::Null),
        }))
    })
}

/// Remembers the request's user and session for its entries. Added to the `web` group.
#[derive(Clone, Copy)]
pub struct RememberRequestUser {
    pub(crate) resolve: Option<ResolveUser>,
}

impl Middleware for RememberRequestUser {
    async fn handle(&self, request: Request, next: Next) -> laravel::Result<Response> {
        let request = match self.resolve {
            Some(resolve) if crate::entry::is_recording() => {
                let (parts, body) = request.into_http().into_parts();
                if let Some(user) = resolve(&parts).await {
                    laravel::context::add_hidden(USER_KEY, user);
                }
                Request::from_http(http::Request::from_parts(parts, body))
            }
            _ => request,
        };
        let session = request.extension::<laravel::session::Session>().cloned();
        let response = next.run(request).await;
        if let Some(session) = session {
            laravel::context::add_hidden(SESSION_KEY, Value::Object(session.all()));
        }
        Ok(response)
    }
}

/// Records each request and stores the request's entries afterwards: `RequestWatcher` and
/// `Telescope::store()` on `terminating`. Added as global middleware.
#[derive(Clone, Copy, Default)]
pub struct RecordRequests;

impl Middleware for RecordRequests {
    async fn handle(&self, mut request: Request, next: Next) -> laravel::Result<Response> {
        let config = config::current();
        let path = request.path().trim_start_matches('/').to_owned();
        let telescope_path = config.path.trim_matches('/').to_owned();
        let ignored = path == telescope_path
            || path.starts_with(&format!("{telescope_path}/"))
            || (!config.only_paths.is_empty() && !config.only_paths.iter().any(|pattern| path_is(pattern, &path)))
            || config.ignore_paths.iter().any(|pattern| path_is(pattern, &path));
        crate::entry::set_paused(crate::http::paused().await);
        if ignored || !crate::entry::is_recording() {
            return Ok(next.run(request).await);
        }

        let batch = crate::entry::start_batch();
        let started = std::time::Instant::now();
        let method = request.method().to_string();
        let uri = match request.uri().query() {
            Some(query) => format!("{}?{query}", request.path()),
            None => request.path().to_owned(),
        };
        let ip = request.ip().to_string();
        let mut headers = Map::new();
        for (name, value) in request.headers() {
            headers.insert(
                name.as_str().to_owned(),
                Value::String(String::from_utf8_lossy(value.as_bytes()).into_owned()),
            );
        }
        hide(&mut headers, &config.hidden_request_headers);
        let _ = request.load_input().await;
        // `$request->input()`: the query string, with the body on top.
        let mut payload: Map<String, Value> = crate::query_input::input(&request).unwrap_or_default();
        hide(&mut payload, &config.hidden_request_parameters);

        let response = next.run(request).await;
        let status = response.status().as_u16();
        let ignore_method = config
            .ignore_http_methods
            .iter()
            .any(|ignored| ignored.eq_ignore_ascii_case(&method));
        if config.request_watcher && !ignore_method && !config.ignore_status_codes.contains(&status) {
            let (response, response_headers, body) = read_response(response, &config).await;
            let content = object(json!({
                "ip_address": ip,
                "uri": if uri.is_empty() { "/".to_owned() } else { uri },
                "method": method,
                "controller_action": null,
                "middleware": [],
                "headers": headers,
                "payload": payload,
                "session": laravel::context::get_hidden::<Value>(SESSION_KEY).unwrap_or_else(|| json!([])),
                "response_headers": response_headers,
                "response_status": status,
                "response": body,
                "duration": started.elapsed().as_millis() as u64,
                "memory": 0,
            }));
            record(IncomingEntry::make(entry_type::REQUEST, content));
            crate::storage::flush(&batch).await;
            return Ok(response);
        }
        crate::storage::flush(&batch).await;
        Ok(response)
    }
}

/// `RequestWatcher::response()`: the response's headers and a summary of its body.
async fn read_response(response: Response, config: &config::TelescopeConfig) -> (Response, Map<String, Value>, Value) {
    let mut headers = Map::new();
    for (name, value) in response.headers() {
        headers.insert(
            name.as_str().to_owned(),
            Value::String(String::from_utf8_lossy(value.as_bytes()).into_owned()),
        );
    }
    if response.status().is_redirection() {
        let location = response
            .headers()
            .get("location")
            .and_then(|value| value.to_str().ok())
            .unwrap_or_default()
            .to_owned();
        return (response, headers, Value::String(format!("Redirected to {location}")));
    }
    let content_type = headers
        .get("content-type")
        .and_then(Value::as_str)
        .unwrap_or_default()
        .to_lowercase();
    let (parts, body) = response.into_http().into_parts();
    let Ok(bytes) = axum::body::to_bytes(body, usize::MAX).await else {
        return (
            Response::from_http(http::Response::from_parts(parts, axum::body::Body::empty())),
            headers,
            Value::String("HTML Response".to_owned()),
        );
    };
    let text = String::from_utf8_lossy(&bytes).into_owned();
    let within = text.chars().count() / 1000 <= config.response_size_limit;
    let summary = if let Ok(Value::Object(mut map)) = serde_json::from_str::<Value>(&text) {
        if within {
            hide(&mut map, &config.hidden_response_parameters);
            Value::Object(map)
        } else {
            Value::String("Purged By Telescope".to_owned())
        }
    } else if let Ok(Value::Array(items)) = serde_json::from_str::<Value>(&text) {
        if within {
            Value::Array(items)
        } else {
            Value::String("Purged By Telescope".to_owned())
        }
    } else if content_type.starts_with("text/plain") {
        Value::String(if within { text } else { "Purged By Telescope".to_owned() })
    } else if bytes.is_empty() {
        Value::String("Empty Response".to_owned())
    } else {
        Value::String("HTML Response".to_owned())
    };
    (
        Response::from_http(http::Response::from_parts(parts, axum::body::Body::from(bytes))),
        headers,
        summary,
    )
}

/// `QueryWatcher::replaceBindings()`: the SQL with its values in place of the placeholders.
/// Laravel Rust shows a listener a bound value only when the query bound it with `bind_visible`,
/// so other placeholders stay as they are.
fn replace_bindings(sql: &str, bindings: &[Binding]) -> String {
    let mut values = bindings.iter().map(|binding| {
        binding.value.as_ref().map(|value| {
            if let Some(text) = value.strip_prefix('"').and_then(|value| value.strip_suffix('"')) {
                format!("'{}'", text.replace("\\\"", "\"").replace('\'', "\\'"))
            } else if value == "true" || value == "false" {
                if value == "true" { "1" } else { "0" }.to_owned()
            } else if value == "None" {
                "null".to_owned()
            } else {
                value
                    .strip_prefix("Some(")
                    .and_then(|value| value.strip_suffix(')'))
                    .unwrap_or(value)
                    .to_owned()
            }
        })
    });
    let mut out = String::with_capacity(sql.len());
    let mut in_quote = false;
    let mut chars = sql.chars().peekable();
    while let Some(character) = chars.next() {
        match character {
            '\'' => {
                in_quote = !in_quote;
                out.push(character);
            }
            '?' if !in_quote => match values.next().flatten() {
                Some(value) => out.push_str(&value),
                None => out.push('?'),
            },
            '$' if !in_quote && chars.peek().is_some_and(char::is_ascii_digit) => {
                let mut placeholder = String::from("$");
                while let Some(digit) = chars.next_if(char::is_ascii_digit) {
                    placeholder.push(digit);
                }
                match values.next().flatten() {
                    Some(value) => out.push_str(&value),
                    None => out.push_str(&placeholder),
                }
            }
            _ => out.push(character),
        }
    }
    out
}

/// The path of a source file, from the application's directory.
pub(crate) fn source_path(file: &str) -> String {
    let base = laravel::config().app.base_path.to_string_lossy().into_owned();
    file.strip_prefix(&format!("{}/", base.trim_end_matches('/')))
        .unwrap_or(file)
        .to_owned()
}

/// `QueryWatcher::recordQuery()`.
pub(crate) fn record_query(query: &QueryInfo) {
    if !crate::entry::is_recording() || query.sql.contains("telescope_") {
        return;
    }
    let config = config::current();
    let time = query.elapsed.as_secs_f64() * 1000.0;
    let slow = time >= config.slow_query_ms;
    let content = object(json!({
        "connection": query.connection,
        "driver": format!("{:?}", query.driver).to_lowercase(),
        "bindings": [],
        "sql": replace_bindings(&query.sql, &query.bindings),
        "time": format!("{time:.2}"),
        "slow": slow,
        "file": source_path(query.location.file()),
        "line": query.location.line(),
        "hash": format!("{:x}", md5::compute(query.sql.as_bytes())),
    }));
    let entry = IncomingEntry::make(entry_type::QUERY, content)
        .with_family_hash(Some(format!("{:x}", md5::compute(query.sql.as_bytes()))))
        .tags(if slow { vec!["slow"] } else { Vec::new() });
    record(entry);
}

/// `ExceptionContext::get()`: up to 20 lines around the error's line, by line number.
fn line_preview(file: &str, line: u32) -> Map<String, Value> {
    let Ok(source) = std::fs::read_to_string(file) else {
        return Map::new();
    };
    let start = line.saturating_sub(10) as usize;
    source
        .lines()
        .enumerate()
        .skip(start)
        .take(20)
        .map(|(index, text)| ((index + 1).to_string(), Value::String(text.to_owned())))
        .collect()
}

/// `ExceptionWatcher::recordException()`: called for each reported error.
pub(crate) fn record_exception(error: &laravel::Error) {
    if !crate::entry::is_recording() {
        return;
    }
    let (file, line) = error.location().map_or((String::new(), 0), |location| {
        (location.file().to_owned(), location.line())
    });
    let class = error.type_name().to_owned();
    let message = error.to_string();
    let trace: Vec<Value> = error
        .chain()
        .skip(1)
        .map(|cause| json!({ "file": "", "line": 0, "cause": cause.to_string() }))
        .collect();
    let content = object(json!({
        "class": class,
        "file": source_path(&file),
        "line": line,
        "message": message,
        "context": null,
        "trace": trace,
        "line_preview": line_preview(&file, line),
    }));
    let hash = format!("{:x}", md5::compute(format!("{file}{line}").as_bytes()));
    record(IncomingEntry::make(entry_type::EXCEPTION, content).with_family_hash(Some(hash)));
}

/// Collects a log event's message and fields.
#[derive(Default)]
struct Fields {
    message: String,
    context: Map<String, Value>,
}

impl Visit for Fields {
    fn record_debug(&mut self, field: &Field, value: &dyn std::fmt::Debug) {
        if field.name() == "message" {
            let _ = write!(self.message, "{value:?}");
        } else {
            self.context
                .insert(field.name().to_owned(), Value::String(format!("{value:?}")));
        }
    }

    fn record_str(&mut self, field: &Field, value: &str) {
        if field.name() == "message" {
            self.message.push_str(value);
        } else {
            self.context
                .insert(field.name().to_owned(), Value::String(value.to_owned()));
        }
    }

    fn record_i64(&mut self, field: &Field, value: i64) {
        self.context.insert(field.name().to_owned(), Value::from(value));
    }

    fn record_u64(&mut self, field: &Field, value: u64) {
        self.context.insert(field.name().to_owned(), Value::from(value));
    }

    fn record_bool(&mut self, field: &Field, value: bool) {
        self.context.insert(field.name().to_owned(), Value::from(value));
    }
}

fn priority(level: &str) -> u16 {
    match level {
        "debug" => 100,
        "info" => 200,
        "notice" => 250,
        "warning" => 300,
        "error" => 400,
        "critical" => 500,
        "alert" => 550,
        "emergency" => 600,
        _ => 100,
    }
}

/// `LogWatcher`: a `tracing` layer that records log events at or above the configured level.
#[derive(Debug, Clone, Copy, Default)]
pub struct LogWatcher;

impl<S: tracing::Subscriber> tracing_subscriber::Layer<S> for LogWatcher {
    fn on_event(&self, event: &tracing::Event<'_>, _context: LayerContext<'_, S>) {
        let metadata = event.metadata();
        let target = metadata.target();
        // Errors are recorded by the exception watcher, and Telescope's and the database's own
        // lines would record themselves.
        if target.starts_with("laravel::errors")
            || target.starts_with("laravel_telescope")
            || target.starts_with("laravel::db")
        {
            return;
        }
        if laravel::context::Context::current().is_none() || !crate::entry::is_recording() {
            return;
        }
        let level = match *metadata.level() {
            tracing::Level::ERROR => "error",
            tracing::Level::WARN => "warning",
            tracing::Level::INFO => "info",
            _ => "debug",
        };
        if priority(level) < priority(&config::current().log_level) {
            return;
        }
        let mut fields = Fields::default();
        event.record(&mut fields);
        let content = object(json!({ "level": level, "message": fields.message, "context": fields.context }));
        record(IncomingEntry::make(entry_type::LOG, content));
    }
}

/// `JobWatcher`: records each processed job, stores the job's entries.
pub(crate) async fn on_job_processed(
    event: laravel::event::Event<laravel::queue::events::JobProcessed>,
) -> laravel::Result<()> {
    if crate::entry::is_recording() {
        let status = match event.outcome {
            laravel::queue::events::JobOutcome::Succeeded => "processed",
            laravel::queue::events::JobOutcome::Released => "pending",
            _ => "failed",
        };
        let content = object(json!({
            "status": status,
            "connection": event.job.connection,
            "queue": event.job.queue,
            "name": event.job.name,
            "tries": event.job.attempt,
            "timeout": null,
            "data": {},
            "exception": null,
        }));
        record(
            IncomingEntry::make(entry_type::JOB, content).tags(if status == "failed" {
                vec!["failed"]
            } else {
                Vec::new()
            }),
        );
    }
    let batch = crate::entry::batch_id();
    crate::storage::flush(&batch).await;
    Ok(())
}

/// `JobWatcher::recordFailedJob()`.
pub(crate) async fn on_job_failed(
    event: laravel::event::Event<laravel::queue::events::JobFailed>,
) -> laravel::Result<()> {
    if !crate::entry::is_recording() {
        return Ok(());
    }
    let (file, line) = event.error.location().map_or((String::new(), 0), |location| {
        (location.file().to_owned(), location.line())
    });
    let content = object(json!({
        "status": "failed",
        "connection": event.job.connection,
        "queue": event.job.queue,
        "name": event.job.name,
        "tries": event.job.attempt,
        "timeout": null,
        "data": {},
        "exception": {
            "message": event.error.to_string(),
            "trace": [],
            "line": line,
            "line_preview": line_preview(&file, line),
        },
    }));
    record(IncomingEntry::make(entry_type::JOB, content).tags(["failed"]));
    Ok(())
}

fn model_class<M: Model>(model: &M) -> String {
    format!("{}:{}", M::META.name, (M::META.key.get(model)))
}

/// `ModelWatcher`: `created`.
pub(crate) async fn on_created<M: Model>(event: laravel::event::Event<Created<M>>) -> laravel::Result<()> {
    let class = model_class(&event.model);
    record(
        IncomingEntry::make(
            entry_type::MODEL,
            object(json!({ "action": "created", "model": class })),
        )
        .tags([M::META.name]),
    );
    Ok(())
}

/// `ModelWatcher`: `updated`, with the changes.
pub(crate) async fn on_updated<M: Model>(event: laravel::event::Event<Updated<M>>) -> laravel::Result<()> {
    let class = model_class(&event.model);
    let changes: Map<String, Value> = event
        .changes
        .iter()
        .map(|change| (change.column.to_owned(), Value::String(format!("{:?}", change.new))))
        .collect();
    let mut content = object(json!({ "action": "updated", "model": class }));
    if !changes.is_empty() {
        content.insert("changes".to_owned(), Value::Object(changes));
    }
    record(IncomingEntry::make(entry_type::MODEL, content).tags([M::META.name]));
    Ok(())
}

/// `ModelWatcher`: `deleted`.
pub(crate) async fn on_deleted<M: Model>(event: laravel::event::Event<Deleted<M>>) -> laravel::Result<()> {
    let class = model_class(&event.model);
    record(
        IncomingEntry::make(
            entry_type::MODEL,
            object(json!({ "action": "deleted", "model": class })),
        )
        .tags([M::META.name]),
    );
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn matches_paths_like_str_is() {
        assert!(path_is("livewire*", "livewire/update"));
        assert!(path_is("api/*/users", "api/v1/users"));
        assert!(!path_is("pulse*", "home"));
    }
}
