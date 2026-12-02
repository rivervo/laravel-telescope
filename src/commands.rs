//! The `telescope:*` commands: `prune`, `clear`, `pause`, `resume`, `list` and `show`, with
//! `FormatsOutput`.

use indexmap::IndexMap;

use laravel::console::{Console, command, escape_markup};
use serde_json::{Map, Value};

use crate::entry::entry_type;
use crate::storage::{EntriesRepository, EntryQueryOptions, EntryResult};

/// Prune stale entries from the Telescope database
#[command("telescope:prune")]
pub async fn prune(
    /// The number of hours to retain Telescope data
    #[arg(long, default_value_t = 24)]
    hours: i64,
    /// Retain exception data
    #[arg(long = "keep-exceptions")]
    keep_exceptions: bool,
    console: &mut Console,
) -> laravel::Result<()> {
    let before = laravel::now()
        .timestamp()
        .checked_sub(laravel::time::SignedDuration::from_hours(hours))
        .map_err(|error| laravel::Error::msg(error.to_string()))?;
    let pruned = EntriesRepository.prune(before, keep_exceptions).await?;
    console.info(format!("{pruned} entries pruned."));
    Ok(())
}

/// Delete all Telescope data from storage
#[command("telescope:clear")]
pub async fn clear(console: &mut Console) -> laravel::Result<()> {
    EntriesRepository.clear().await?;
    console.info("Telescope entries cleared!");
    Ok(())
}

/// Pause all Telescope watchers
#[command("telescope:pause")]
pub async fn pause(console: &mut Console) -> laravel::Result<()> {
    if !crate::http::paused().await {
        crate::http::pause().await?;
    }
    console.info("Telescope watchers paused successfully.");
    Ok(())
}

/// Unpause all Telescope watchers
#[command("telescope:resume")]
pub async fn resume(console: &mut Console) -> laravel::Result<()> {
    if crate::http::paused().await {
        crate::http::resume().await?;
    }
    console.info("Telescope watchers resumed successfully.");
    Ok(())
}

/// `EntryType::all()`.
const ALL_TYPES: [&str; 18] = [
    entry_type::BATCH,
    entry_type::CACHE,
    entry_type::CLIENT_REQUEST,
    entry_type::COMMAND,
    entry_type::DUMP,
    entry_type::EVENT,
    entry_type::EXCEPTION,
    entry_type::GATE,
    entry_type::JOB,
    entry_type::LOG,
    entry_type::MAIL,
    entry_type::MODEL,
    entry_type::NOTIFICATION,
    entry_type::QUERY,
    entry_type::REDIS,
    entry_type::REQUEST,
    entry_type::SCHEDULED_TASK,
    entry_type::VIEW,
];

fn ensure_valid_entry_types(console: &mut Console, types: &[String]) -> bool {
    let invalid: Vec<&str> = types
        .iter()
        .map(String::as_str)
        .filter(|kind| !ALL_TYPES.contains(kind))
        .collect();
    if invalid.is_empty() {
        return true;
    }
    console.error(format!("Invalid entry type: {}", invalid.join(", ")));
    console.line(format!("Valid types: {}", ALL_TYPES.join(", ")));
    false
}

/// `Str::limit()`: the first `limit` characters and `...`.
pub(crate) fn str_limit(value: &str, limit: usize) -> String {
    if value.chars().count() <= limit {
        return value.to_owned();
    }
    let cut: String = value.chars().take(limit).collect();
    format!("{}...", cut.trim_end())
}

fn text(content: &Value, key: &str) -> String {
    match content.get(key) {
        None | Some(Value::Null) => String::new(),
        Some(Value::String(text)) => text.clone(),
        Some(other) => other.to_string(),
    }
}

fn unit(content: &Value, key: &str, unit: &str) -> String {
    let value = text(content, key);
    if value.is_empty() {
        value
    } else {
        format!("{value}{unit}")
    }
}

fn short_uuid(uuid: &str) -> String {
    uuid.chars().take(8).collect()
}

fn class_basename(class: &str) -> String {
    class.rsplit(['\\', ':']).next().unwrap_or(class).to_owned()
}

/// Carbon's `diffForHumans()`.
pub(crate) fn human_time(created_at: &str) -> String {
    let Ok(time) = format!("{}Z", created_at.replace(' ', "T")).parse::<laravel::time::Timestamp>() else {
        return created_at.to_owned();
    };
    let seconds = laravel::now().timestamp().as_second() - time.as_second();
    let (future, seconds) = (seconds < 0, seconds.abs());
    let (count, unit) = match seconds {
        0..60 => (seconds.max(1), "second"),
        60..3600 => (seconds / 60, "minute"),
        3600..86_400 => (seconds / 3600, "hour"),
        86_400..604_800 => (seconds / 86_400, "day"),
        604_800..2_629_746 => (seconds / 604_800, "week"),
        2_629_746..31_556_952 => (seconds / 2_629_746, "month"),
        _ => (seconds / 31_556_952, "year"),
    };
    let plural = if count == 1 { "" } else { "s" };
    if future {
        format!("{count} {unit}{plural} from now")
    } else {
        format!("{count} {unit}{plural} ago")
    }
}

fn summarize_entry(entry: &EntryResult) -> String {
    let content = &entry.content;
    match entry.entry_type.as_str() {
        entry_type::REQUEST => format!(
            "{} {} -> {} ({}ms)",
            text(content, "method"),
            text(content, "uri"),
            text(content, "response_status"),
            text(content, "duration")
        ),
        entry_type::EXCEPTION => str_limit(&format!("{}: {}", text(content, "class"), text(content, "message")), 80),
        entry_type::QUERY => format!("{} ({}ms)", str_limit(&text(content, "sql"), 60), text(content, "time")),
        entry_type::JOB => format!(
            "{} [{}]",
            class_basename(&text(content, "name")),
            text(content, "status")
        ),
        entry_type::CACHE => format!("{} {}", text(content, "type"), text(content, "key")),
        entry_type::LOG => format!(
            "[{}] {}",
            text(content, "level"),
            str_limit(&text(content, "message"), 60)
        ),
        entry_type::MAIL => {
            let subject = text(content, "subject");
            str_limit(
                &if subject.is_empty() {
                    text(content, "mailable")
                } else {
                    subject
                },
                80,
            )
        }
        entry_type::EVENT => format!(
            "{}{}",
            text(content, "name"),
            content
                .get("listeners")
                .and_then(Value::as_array)
                .map(|listeners| format!(" ({} listeners)", listeners.len()))
                .unwrap_or_default()
        ),
        entry_type::MODEL => format!("{}: {}", text(content, "model"), text(content, "action")),
        entry_type::GATE => format!("{}: {}", text(content, "ability"), text(content, "result")),
        entry_type::VIEW => text(content, "name"),
        entry_type::NOTIFICATION => format!(
            "{} via {}",
            class_basename(&text(content, "notification")),
            text(content, "channel")
        ),
        entry_type::REDIS => str_limit(&text(content, "command"), 60),
        entry_type::CLIENT_REQUEST => {
            let status = text(content, "response_status");
            format!(
                "{} {} -> {}",
                text(content, "method"),
                str_limit(&text(content, "uri"), 40),
                if status.is_empty() { "N/A".to_owned() } else { status }
            )
        }
        entry_type::COMMAND => text(content, "command"),
        entry_type::SCHEDULED_TASK => format!("{} [{}]", text(content, "command"), text(content, "expression")),
        _ => str_limit(&content.to_string(), 80),
    }
}

fn json_block(value: &impl serde::Serialize) -> String {
    serde_json::to_string_pretty(value).unwrap_or_default()
}

/// List Telescope entries
#[command("telescope:list")]
#[allow(clippy::too_many_arguments)]
pub async fn list(
    /// Entry type (omit or pass an invalid type to list the valid ones)
    r#type: Option<String>,
    /// Filter by tag
    #[arg(long)]
    tag: Option<String>,
    /// Filter by batch ID
    #[arg(long)]
    batch: Option<String>,
    /// Filter by family hash
    #[arg(long)]
    family: Option<String>,
    /// Max entries to show
    #[arg(long, default_value = "20")]
    limit: String,
    /// Pagination cursor (sequence ID)
    #[arg(long)]
    before: Option<i64>,
    /// Output entries as JSON
    #[arg(long)]
    json: bool,
    console: &mut Console,
) -> laravel::Result<u8> {
    if let Some(kind) = &r#type
        && !ensure_valid_entry_types(console, std::slice::from_ref(kind))
    {
        return Ok(1);
    }
    let limit = match limit.parse::<i64>() {
        Ok(limit) if limit >= 1 && limit.to_string() == limit.to_string() => limit,
        _ => {
            console.error("The --limit option must be a positive integer.");
            return Ok(1);
        }
    };
    let options = EntryQueryOptions {
        batch_id: batch,
        tag,
        family_hash: family,
        before_sequence: before,
        uuids: None,
        limit,
    };
    let entries = EntriesRepository.get(r#type.as_deref(), &options).await?;
    if json {
        console.line(json_block(&entries));
        return Ok(0);
    }
    if entries.is_empty() {
        console.warn("No entries found.");
        return Ok(0);
    }
    let rows = |columns: fn(&EntryResult) -> Vec<String>| entries.iter().map(columns).collect::<Vec<_>>();
    match r#type.as_deref() {
        Some(entry_type::REQUEST) => table6(
            console,
            ["UUID", "Method", "URI", "Status", "Duration", "Created"],
            rows(|entry| {
                let content = &entry.content;
                vec![
                    short_uuid(&entry.id),
                    text(content, "method"),
                    str_limit(&text(content, "uri"), 40),
                    text(content, "response_status"),
                    unit(content, "duration", "ms"),
                    human_time(&entry.created_at),
                ]
            }),
        ),
        Some(entry_type::QUERY) => table6(
            console,
            ["UUID", "SQL", "Time", "Slow", "Connection", "Created"],
            rows(|entry| {
                let content = &entry.content;
                vec![
                    short_uuid(&entry.id),
                    str_limit(&text(content, "sql"), 60),
                    unit(content, "time", "ms"),
                    if content.get("slow").and_then(Value::as_bool).unwrap_or(false) {
                        "Yes"
                    } else {
                        "No"
                    }
                    .to_owned(),
                    text(content, "connection"),
                    human_time(&entry.created_at),
                ]
            }),
        ),
        Some(entry_type::EXCEPTION) => table5(
            console,
            ["UUID", "Class", "Message", "Occurrences", "Created"],
            rows(|entry| {
                let content = &entry.content;
                let occurrences = text(content, "occurrences");
                vec![
                    short_uuid(&entry.id),
                    class_basename(&text(content, "class")),
                    str_limit(&text(content, "message"), 50),
                    if occurrences.is_empty() {
                        "1".to_owned()
                    } else {
                        occurrences
                    },
                    human_time(&entry.created_at),
                ]
            }),
        ),
        Some(entry_type::JOB) => table5(
            console,
            ["UUID", "Name", "Queue", "Status", "Created"],
            rows(|entry| {
                let content = &entry.content;
                vec![
                    short_uuid(&entry.id),
                    class_basename(&text(content, "name")),
                    text(content, "queue"),
                    text(content, "status"),
                    human_time(&entry.created_at),
                ]
            }),
        ),
        Some(entry_type::CACHE) => table4(
            console,
            ["UUID", "Action", "Key", "Created"],
            rows(|entry| {
                let content = &entry.content;
                vec![
                    short_uuid(&entry.id),
                    cache_action(&text(content, "type")),
                    str_limit(&text(content, "key"), 50),
                    human_time(&entry.created_at),
                ]
            }),
        ),
        Some(entry_type::LOG) => table4(
            console,
            ["UUID", "Level", "Message", "Created"],
            rows(|entry| {
                let content = &entry.content;
                vec![
                    short_uuid(&entry.id),
                    text(content, "level"),
                    str_limit(&text(content, "message"), 60),
                    human_time(&entry.created_at),
                ]
            }),
        ),
        Some(entry_type::MAIL) => table5(
            console,
            ["UUID", "Mailable", "Subject", "To", "Created"],
            rows(|entry| {
                let content = &entry.content;
                let to: Vec<String> = content
                    .get("to")
                    .and_then(Value::as_object)
                    .map(|to| to.keys().cloned().collect())
                    .unwrap_or_default();
                vec![
                    short_uuid(&entry.id),
                    class_basename(&text(content, "mailable")),
                    str_limit(&text(content, "subject"), 40),
                    str_limit(&to.join(", "), 30),
                    human_time(&entry.created_at),
                ]
            }),
        ),
        Some(entry_type::COMMAND) => table4(
            console,
            ["UUID", "Command", "Exit Code", "Created"],
            rows(|entry| {
                let content = &entry.content;
                vec![
                    short_uuid(&entry.id),
                    str_limit(&text(content, "command"), 50),
                    text(content, "exit_code"),
                    human_time(&entry.created_at),
                ]
            }),
        ),
        Some(entry_type::CLIENT_REQUEST) => table6(
            console,
            ["UUID", "Method", "URI", "Status", "Duration", "Created"],
            rows(|entry| {
                let content = &entry.content;
                let status = text(content, "response_status");
                vec![
                    short_uuid(&entry.id),
                    text(content, "method"),
                    str_limit(&text(content, "uri"), 40),
                    if status.is_empty() { "N/A".to_owned() } else { status },
                    unit(content, "duration", "ms"),
                    human_time(&entry.created_at),
                ]
            }),
        ),
        _ => table4(
            console,
            ["UUID", "Type", "Summary", "Created"],
            rows(|entry| {
                vec![
                    short_uuid(&entry.id),
                    entry.entry_type.clone(),
                    summarize_entry(entry),
                    human_time(&entry.created_at),
                ]
            }),
        ),
    }
    let count = entries.len();
    let next_page = match entries.last().and_then(|entry| entry.sequence) {
        Some(sequence) if i64::try_from(count).unwrap_or(0) >= limit => {
            format!("Use --before={sequence} for next page")
        }
        _ => "No more entries".to_owned(),
    };
    console.info(format!(
        "Showing {count} {} - {next_page}",
        if count == 1 { "entry" } else { "entries" }
    ));
    Ok(0)
}

fn cache_action(kind: &str) -> String {
    match kind {
        "hit" => "HIT".to_owned(),
        "missed" => "MISS".to_owned(),
        "set" => "SET".to_owned(),
        "forget" => "FORGET".to_owned(),
        other => other.to_owned(),
    }
}

fn fixed<const N: usize>(row: Vec<String>) -> [String; N] {
    let mut cells: [String; N] = std::array::from_fn(|_| String::new());
    for (cell, value) in cells.iter_mut().zip(row) {
        *cell = value;
    }
    cells
}

fn table4(console: &mut Console, headers: [&str; 4], rows: Vec<Vec<String>>) {
    console.table(headers, rows.into_iter().map(fixed::<4>));
}

fn table5(console: &mut Console, headers: [&str; 5], rows: Vec<Vec<String>>) {
    console.table(headers, rows.into_iter().map(fixed::<5>));
}

fn table6(console: &mut Console, headers: [&str; 6], rows: Vec<Vec<String>>) {
    console.table(headers, rows.into_iter().map(fixed::<6>));
}

/// The output of `telescope:show`, with `--full`.
struct Show<'a> {
    console: &'a mut Console,
    full: bool,
}

impl Show<'_> {
    fn limit(&self, value: &str, limit: usize) -> String {
        if self.full {
            value.to_owned()
        } else {
            str_limit(value, limit)
        }
    }

    fn details(&mut self, entry: &EntryResult, fields: Vec<(&str, String)>) {
        let mut rows = vec![
            [
                "Time".to_owned(),
                format!("{}  ({})", human_time(&entry.created_at), entry.created_at),
            ],
            ["Hostname".to_owned(), text(&entry.content, "hostname")],
        ];
        rows.extend(fields.into_iter().map(|(label, value)| [label.to_owned(), value]));
        rows.retain(|[_, value]| !value.is_empty());
        self.console.table(["", ""], rows);
    }

    fn listing(&mut self, title: &str, items: Vec<String>) {
        self.console.info(title);
        self.console.table([""], items.into_iter().map(|item| [item]));
    }

    fn block(&mut self, label: &str, value: Option<&Value>, limit: usize) {
        let Some(value) = value else { return };
        let empty = match value {
            Value::Null => true,
            Value::Bool(flag) => !flag,
            Value::String(text) => text.is_empty() || text == "0",
            Value::Array(items) => items.is_empty(),
            Value::Object(map) => map.is_empty(),
            Value::Number(number) => number.as_f64() == Some(0.0),
        };
        if empty {
            return;
        }
        self.console.info(label);
        let body = match value {
            Value::String(text) => text.clone(),
            other => json_block(other),
        };
        let limited = self.limit(&body, limit);
        self.console.line(limited);
    }

    fn more(&mut self, count: usize, limit: usize, label: &str) {
        if count > limit {
            self.console.line(format!("... and {} more {label}", count - limit));
        }
    }

    fn trace(&mut self, trace: Option<&Value>, limit: usize) {
        let frames = trace.and_then(Value::as_array).cloned().unwrap_or_default();
        if frames.is_empty() {
            return;
        }
        let items = frames
            .iter()
            .take(limit)
            .map(|frame| {
                let file = text(frame, "file");
                let line = text(frame, "line");
                format!(
                    "{}:{}",
                    if file.is_empty() { "?" } else { &file },
                    if line.is_empty() { "?" } else { &line }
                )
            })
            .collect();
        self.listing("Stack Trace", items);
        self.more(frames.len(), limit, "frames");
    }

    fn render_entry(&mut self, entry: &EntryResult) {
        let content = &entry.content;
        match entry.entry_type.as_str() {
            entry_type::REQUEST => {
                self.console.info(format!(
                    "Request: {} {} -> {}",
                    text(content, "method"),
                    text(content, "uri"),
                    text(content, "response_status")
                ));
                let controller = text(content, "controller_action");
                let middleware: Vec<String> = content
                    .get("middleware")
                    .and_then(Value::as_array)
                    .map(|items| {
                        items
                            .iter()
                            .map(|item| item.as_str().map_or_else(|| item.to_string(), str::to_owned))
                            .collect()
                    })
                    .unwrap_or_default();
                let user = content.get("user").cloned().unwrap_or(Value::Null);
                self.details(
                    entry,
                    vec![
                        (
                            "Controller",
                            if controller.is_empty() {
                                "Closure".to_owned()
                            } else {
                                controller
                            },
                        ),
                        ("Duration", unit(content, "duration", "ms")),
                        ("Memory", unit(content, "memory", "MB")),
                        ("IP", text(content, "ip_address")),
                        ("Middleware", middleware.join(", ")),
                        ("User", format_user(&user)),
                    ],
                );
                self.block("Payload", content.get("payload"), 500);
                self.block("Response", content.get("response"), 1000);
            }
            entry_type::EXCEPTION => {
                self.console
                    .info(format!("Exception: {}", class_basename(&text(content, "class"))));
                let occurrences = text(content, "occurrences");
                let resolved = text(content, "resolved_at");
                self.details(
                    entry,
                    vec![
                        ("Class", text(content, "class")),
                        ("File", format!("{}:{}", text(content, "file"), text(content, "line"))),
                        (
                            "Occurrences",
                            if occurrences.is_empty() {
                                "1".to_owned()
                            } else {
                                occurrences
                            },
                        ),
                        ("Resolved", if resolved.is_empty() { "No".to_owned() } else { resolved }),
                    ],
                );
                self.console.error(text(content, "message"));
                if let Some(preview) = content
                    .get("line_preview")
                    .and_then(Value::as_object)
                    .filter(|preview| !preview.is_empty())
                {
                    self.console.info("Code Context");
                    let line = text(content, "line");
                    let mut rows: Vec<(u64, [String; 2])> = preview
                        .iter()
                        .map(|(number, code)| {
                            let marker = if *number == line {
                                format!("{number} >")
                            } else {
                                number.clone()
                            };
                            (
                                number.parse().unwrap_or(0),
                                [marker, code.as_str().unwrap_or_default().to_owned()],
                            )
                        })
                        .collect();
                    rows.sort_by_key(|(number, _)| *number);
                    self.console.table(["", ""], rows.into_iter().map(|(_, row)| row));
                }
                self.trace(content.get("trace"), 15);
            }
            entry_type::JOB => {
                let status = text(content, "status");
                let status = if status.is_empty() {
                    "pending".to_owned()
                } else {
                    status
                };
                self.console
                    .info(format!("Job: {} [{status}]", class_basename(&text(content, "name"))));
                self.details(
                    entry,
                    vec![
                        ("Status", status),
                        ("Queue", text(content, "queue")),
                        ("Connection", text(content, "connection")),
                        ("Tries", text(content, "tries")),
                        ("Timeout", unit(content, "timeout", "s")),
                    ],
                );
                self.block("Data", content.get("data"), 500);
                if let Some(exception) = content.get("exception").filter(|exception| exception.is_object()) {
                    self.console.error(text(exception, "message"));
                    self.trace(exception.get("trace"), 10);
                }
            }
            _ => self.render_generic_entry(entry),
        }
    }

    fn render_generic_entry(&mut self, entry: &EntryResult) {
        let content = &entry.content;
        let (label, subtitle, fields, list, blocks) = entry_field_config(&entry.entry_type, content);
        self.console.info(if subtitle.is_empty() {
            label
        } else {
            format!("{label}: {subtitle}")
        });
        self.details(entry, fields);
        if let Some((title, items)) = list {
            self.listing(title, items);
        }
        for (label, key) in blocks {
            match key {
                Some(key) => self.block(label, content.get(key), 500),
                None => self.block(label, Some(content), 1000),
            }
        }
    }

    fn render_batch_context(
        &mut self,
        batch_id: &str,
        by_type: &IndexMap<String, Vec<EntryResult>>,
        requested: &[String],
    ) {
        if by_type.is_empty() {
            if !requested.is_empty() {
                self.console
                    .line(format!("No batch entries of type {}.", requested.join(", ")));
            }
            return;
        }
        self.console
            .info(format!("Related Entries - batch {}", short_uuid(batch_id)));
        let empty = Vec::new();
        self.render_queries(by_type.get(entry_type::QUERY).unwrap_or(&empty));
        self.render_exceptions(by_type.get(entry_type::EXCEPTION).unwrap_or(&empty));
        self.render_cache(by_type.get(entry_type::CACHE).unwrap_or(&empty));
        self.render_logs(by_type.get(entry_type::LOG).unwrap_or(&empty));
        let detailed = [
            entry_type::QUERY,
            entry_type::EXCEPTION,
            entry_type::CACHE,
            entry_type::LOG,
        ];
        for (kind, entries) in by_type.iter().filter(|(kind, _)| !detailed.contains(&kind.as_str())) {
            let label = plural_headline(kind);
            self.listing(
                &format!("{label} ({})", entries.len()),
                entries.iter().take(5).map(summarize_entry).collect(),
            );
            self.more(entries.len(), 5, &label);
        }
    }

    fn render_queries(&mut self, queries: &[EntryResult]) {
        if queries.is_empty() {
            return;
        }
        let time = |query: &EntryResult| text(&query.content, "time").parse::<f64>().unwrap_or(0.0);
        let total = (queries.iter().map(time).sum::<f64>() * 100.0).round() / 100.0;
        let slow = queries
            .iter()
            .filter(|query| query.content.get("slow").and_then(Value::as_bool).unwrap_or(false))
            .count();
        let key = |query: &EntryResult| {
            let hash = text(&query.content, "hash");
            if hash.is_empty() {
                text(&query.content, "sql")
            } else {
                hash
            }
        };
        let mut groups: IndexMap<String, usize> = IndexMap::new();
        for query in queries {
            *groups.entry(key(query)).or_default() += 1;
        }
        let duplicates: Vec<&String> = groups
            .iter()
            .filter(|(_, count)| **count > 1)
            .map(|(key, _)| key)
            .collect();
        let mut summary = format!("Queries - {} total, {}ms", queries.len(), format_number(total));
        if slow > 0 {
            summary.push_str(&format!(", {slow} slow"));
        }
        if !duplicates.is_empty() {
            summary.push_str(&format!(
                ", {} duplicate {}",
                duplicates.len(),
                if duplicates.len() == 1 { "group" } else { "groups" }
            ));
        }
        self.console.info(summary);
        let rows: Vec<[String; 6]> = queries
            .iter()
            .take(20)
            .enumerate()
            .map(|(index, query)| {
                let content = &query.content;
                let file = text(content, "file");
                let source = if file.is_empty() {
                    String::new()
                } else {
                    format!("{}:{}", file.rsplit('/').next().unwrap_or(&file), text(content, "line"))
                };
                let mut flags = Vec::new();
                if content.get("slow").and_then(Value::as_bool).unwrap_or(false) {
                    flags.push("SLOW");
                }
                if duplicates.contains(&&key(query)) {
                    flags.push("DUP");
                }
                [
                    (index + 1).to_string(),
                    short_uuid(&query.id),
                    format!("{}ms", format_number((time(query) * 100.0).round() / 100.0)),
                    self.limit(&text(content, "sql"), 60),
                    source,
                    flags.join(" "),
                ]
            })
            .collect();
        self.console
            .table(["#", "UUID", "Time", "SQL", "Source", "Flags"], rows);
        self.more(queries.len(), 20, "queries");
    }

    fn render_exceptions(&mut self, exceptions: &[EntryResult]) {
        if exceptions.is_empty() {
            return;
        }
        self.console.info(format!("Exceptions - {}", exceptions.len()));
        let rows: Vec<[String; 3]> = exceptions
            .iter()
            .take(10)
            .map(|exception| {
                let content = &exception.content;
                [
                    short_uuid(&exception.id),
                    format!(
                        "{}: {}",
                        text(content, "class"),
                        self.limit(&text(content, "message"), 80)
                    ),
                    format!("{}:{}", text(content, "file"), text(content, "line")),
                ]
            })
            .collect();
        self.console.table(["UUID", "Exception", "Location"], rows);
        self.more(exceptions.len(), 10, "exceptions");
    }

    fn render_cache(&mut self, entries: &[EntryResult]) {
        if entries.is_empty() {
            return;
        }
        let hits = entries
            .iter()
            .filter(|entry| text(&entry.content, "type") == "hit")
            .count();
        let misses = entries
            .iter()
            .filter(|entry| text(&entry.content, "type") == "missed")
            .count();
        let lookups = hits + misses;
        let mut summary = format!("Cache - {hits} hits, {misses} misses");
        if lookups > 0 {
            #[allow(clippy::cast_precision_loss)]
            let rate = (hits as f64 / lookups as f64 * 1000.0).round() / 10.0;
            summary.push_str(&format!(" - {}% hit rate", format_number(rate)));
        }
        self.console.info(summary);
        let rows: Vec<[String; 2]> = entries
            .iter()
            .take(10)
            .map(|entry| {
                [
                    cache_action(&text(&entry.content, "type")),
                    self.limit(&text(&entry.content, "key"), 60),
                ]
            })
            .collect();
        self.console.table(["Action", "Key"], rows);
        self.more(entries.len(), 10, "cache entries");
    }

    fn render_logs(&mut self, logs: &[EntryResult]) {
        if logs.is_empty() {
            return;
        }
        self.console.info(format!("Logs - {}", logs.len()));
        let rows: Vec<[String; 2]> = logs
            .iter()
            .take(10)
            .map(|log| {
                [
                    text(&log.content, "level"),
                    self.limit(&text(&log.content, "message"), 80),
                ]
            })
            .collect();
        self.console.table(["Level", "Message"], rows);
        self.more(logs.len(), 10, "logs");
    }
}

/// PHP's number output: no trailing `.0`.
fn format_number(value: f64) -> String {
    let text = format!("{value}");
    text.strip_suffix(".0").map_or(text.clone(), str::to_owned)
}

/// `Str::plural(Str::headline($type))`.
fn plural_headline(kind: &str) -> String {
    let headline: Vec<String> = kind
        .split('_')
        .map(|word| {
            let mut chars = word.chars();
            chars
                .next()
                .map(|first| first.to_uppercase().collect::<String>() + chars.as_str())
                .unwrap_or_default()
        })
        .collect();
    let headline = headline.join(" ");
    if headline.ends_with('h') || headline.ends_with('s') {
        format!("{headline}es")
    } else {
        format!("{headline}s")
    }
}

fn format_user(user: &Value) -> String {
    let mut parts = Vec::new();
    let name = text(user, "name");
    if !name.is_empty() {
        parts.push(name);
    }
    let email = text(user, "email");
    if !email.is_empty() {
        parts.push(format!("({email})"));
    }
    let id = text(user, "id");
    if !id.is_empty() {
        parts.push(format!("#{id}"));
    }
    parts.join(" ")
}

fn format_addresses(addresses: &Value) -> String {
    match addresses {
        Value::Object(map) => map
            .iter()
            .map(|(address, name)| match name.as_str().filter(|name| !name.is_empty()) {
                Some(name) => format!("{name} <{address}>"),
                None => address.clone(),
            })
            .collect::<Vec<_>>()
            .join(", "),
        Value::Array(items) => items
            .iter()
            .map(|item| item.as_str().map_or_else(|| item.to_string(), str::to_owned))
            .collect::<Vec<_>>()
            .join(", "),
        _ => String::new(),
    }
}

type FieldConfig = (
    String,
    String,
    Vec<(&'static str, String)>,
    Option<(&'static str, Vec<String>)>,
    Vec<(&'static str, Option<&'static str>)>,
);

/// `ShowCommand::entryFieldConfig()`.
fn entry_field_config(kind: &str, content: &Value) -> FieldConfig {
    let flag = |key: &str| {
        if content
            .get(key)
            .is_some_and(|value| !matches!(value, Value::Null | Value::Bool(false)))
        {
            "Yes".to_owned()
        } else {
            String::new()
        }
    };
    let source = || {
        let file = text(content, "file");
        if file.is_empty() {
            String::new()
        } else {
            format!("{file}:{}", text(content, "line"))
        }
    };
    match kind {
        entry_type::QUERY => (
            "Query".to_owned(),
            String::new(),
            vec![
                ("Connection", text(content, "connection")),
                (
                    "Duration",
                    unit(content, "time", "ms") + if flag("slow").is_empty() { "" } else { "  SLOW" },
                ),
                ("Source", source()),
                ("SQL", text(content, "sql")),
            ],
            None,
            vec![("Bindings", Some("bindings"))],
        ),
        entry_type::CACHE => (
            "Cache".to_owned(),
            text(content, "type"),
            vec![
                ("Key", text(content, "key")),
                ("Expiration", unit(content, "expiration", "s")),
            ],
            None,
            vec![("Value", Some("value"))],
        ),
        entry_type::LOG => (
            "Log".to_owned(),
            text(content, "level"),
            vec![("Message", text(content, "message"))],
            None,
            vec![("Context", Some("context"))],
        ),
        entry_type::MAIL => (
            "Mail".to_owned(),
            text(content, "subject"),
            vec![
                ("Mailable", text(content, "mailable")),
                ("Subject", text(content, "subject")),
                ("Queued", flag("queued")),
                ("To", format_addresses(content.get("to").unwrap_or(&Value::Null))),
                ("From", format_addresses(content.get("from").unwrap_or(&Value::Null))),
            ],
            None,
            Vec::new(),
        ),
        entry_type::EVENT => (
            "Event".to_owned(),
            text(content, "name"),
            vec![("Broadcast", flag("broadcast"))],
            content
                .get("listeners")
                .and_then(Value::as_array)
                .filter(|listeners| !listeners.is_empty())
                .map(|listeners| {
                    (
                        "Listeners",
                        listeners
                            .iter()
                            .map(|listener| {
                                let queued = listener
                                    .get("queued")
                                    .is_some_and(|queued| !matches!(queued, Value::Null | Value::Bool(false)));
                                format!("{}{}", text(listener, "name"), if queued { " (queued)" } else { "" })
                            })
                            .collect(),
                    )
                }),
            vec![("Payload", Some("payload"))],
        ),
        entry_type::COMMAND => (
            "Command".to_owned(),
            text(content, "command"),
            vec![("Exit Code", text(content, "exit_code"))],
            None,
            vec![("Arguments", Some("arguments")), ("Options", Some("options"))],
        ),
        entry_type::SCHEDULED_TASK => (
            "Scheduled Task".to_owned(),
            text(content, "command"),
            vec![
                ("Expression", text(content, "expression")),
                ("Timezone", text(content, "timezone")),
                ("Description", text(content, "description")),
            ],
            None,
            vec![("Output", Some("output"))],
        ),
        entry_type::CLIENT_REQUEST => {
            let status = text(content, "response_status");
            (
                "Client Request".to_owned(),
                format!("{} {}", text(content, "method"), text(content, "uri")),
                vec![
                    ("Status", if status.is_empty() { "N/A".to_owned() } else { status }),
                    ("Duration", unit(content, "duration", "ms")),
                ],
                None,
                vec![("Payload", Some("payload")), ("Response", Some("response"))],
            )
        }
        entry_type::GATE => (
            "Gate".to_owned(),
            format!("{}: {}", text(content, "ability"), text(content, "result")),
            vec![("Source", source())],
            None,
            vec![("Arguments", Some("arguments"))],
        ),
        entry_type::MODEL => (
            "Model".to_owned(),
            format!("{}: {}", text(content, "model"), text(content, "action")),
            vec![("Count", text(content, "count"))],
            None,
            vec![("Changes", Some("changes"))],
        ),
        entry_type::NOTIFICATION => (
            "Notification".to_owned(),
            class_basename(&text(content, "notification")),
            vec![
                ("Channel", text(content, "channel")),
                ("Notifiable", text(content, "notifiable")),
                ("Queued", flag("queued")),
            ],
            None,
            Vec::new(),
        ),
        entry_type::VIEW => (
            "View".to_owned(),
            text(content, "name"),
            vec![("Path", text(content, "path"))],
            content
                .get("composers")
                .and_then(Value::as_array)
                .filter(|composers| !composers.is_empty())
                .map(|composers| {
                    (
                        "Composers",
                        composers
                            .iter()
                            .map(|composer| {
                                let kind = text(composer, "type");
                                format!(
                                    "{}{}",
                                    text(composer, "name"),
                                    if kind.is_empty() {
                                        String::new()
                                    } else {
                                        format!(" ({kind})")
                                    }
                                )
                            })
                            .collect(),
                    )
                }),
            vec![("Data", Some("data"))],
        ),
        entry_type::REDIS => (
            "Redis".to_owned(),
            String::new(),
            vec![
                ("Connection", text(content, "connection")),
                ("Duration", unit(content, "time", "ms")),
                ("Command", text(content, "command")),
            ],
            None,
            Vec::new(),
        ),
        other => {
            let mut chars = other.chars();
            let label = chars
                .next()
                .map(|first| first.to_uppercase().collect::<String>() + chars.as_str())
                .unwrap_or_default();
            (label, String::new(), Vec::new(), None, vec![("Content", None)])
        }
    }
}

/// Show a Telescope entry with full batch context
#[command("telescope:show")]
pub async fn show(
    /// Entry UUID, "latest", or "latest:{type}" (e.g. latest:exception)
    id: String,
    /// Filter batch entries to specific type(s), comma-separated
    #[arg(long = "type")]
    r#type: Option<String>,
    /// Do not truncate SQL, messages, or payloads
    #[arg(long)]
    full: bool,
    /// Output the entry and its batch as JSON
    #[arg(long)]
    json: bool,
    console: &mut Console,
) -> laravel::Result<u8> {
    let entry = if id == "latest" || id.starts_with("latest:") {
        let kind = id.strip_prefix("latest:").map(str::to_owned);
        if let Some(kind) = &kind
            && !ensure_valid_entry_types(console, std::slice::from_ref(kind))
        {
            return Ok(1);
        }
        let entry = EntriesRepository
            .get(
                kind.as_deref(),
                &EntryQueryOptions {
                    limit: 1,
                    ..EntryQueryOptions::default()
                },
            )
            .await?
            .into_iter()
            .next();
        if entry.is_none() {
            console.error(format!(
                "No {}entries found.",
                kind.map(|kind| format!("{kind} ")).unwrap_or_default()
            ));
        }
        entry
    } else {
        match EntriesRepository.find(&id).await {
            Ok(entry) => Some(entry),
            Err(_) => {
                console.error(format!("Entry not found: {}", escape_markup(&id)));
                None
            }
        }
    };
    let Some(entry) = entry else { return Ok(1) };

    let batch_id = entry
        .content
        .get("updated_batch_id")
        .and_then(Value::as_str)
        .map_or_else(|| entry.batch_id.clone(), str::to_owned);
    let types: Vec<String> = r#type
        .unwrap_or_default()
        .split(',')
        .map(|kind| kind.trim().to_owned())
        .filter(|kind| !kind.is_empty())
        .collect();
    if !ensure_valid_entry_types(console, &types) {
        return Ok(1);
    }
    let mut batch = if batch_id.is_empty() {
        Vec::new()
    } else {
        EntriesRepository
            .get(
                None,
                &EntryQueryOptions {
                    batch_id: Some(batch_id.clone()),
                    limit: -1,
                    ..EntryQueryOptions::default()
                },
            )
            .await?
    };
    batch.reverse();
    batch.retain(|other| other.id != entry.id && (types.is_empty() || types.contains(&other.entry_type)));

    if json {
        let mut output = Map::new();
        output.insert("entry".to_owned(), serde_json::to_value(&entry).unwrap_or(Value::Null));
        output.insert("batch".to_owned(), serde_json::to_value(&batch).unwrap_or(Value::Null));
        console.line(json_block(&output));
        return Ok(0);
    }

    let mut by_type: IndexMap<String, Vec<EntryResult>> = IndexMap::new();
    for other in batch {
        by_type.entry(other.entry_type.clone()).or_default().push(other);
    }
    let mut show = Show { console, full };
    show.render_entry(&entry);
    show.render_batch_context(&batch_id, &by_type, &types);
    Ok(0)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn limits_like_str_limit() {
        assert_eq!(str_limit("select * from users", 6), "select...");
        assert_eq!(str_limit("short", 10), "short");
    }

    #[test]
    fn makes_plural_headlines() {
        assert_eq!(plural_headline("client_request"), "Client Requests");
        assert_eq!(plural_headline("batch"), "Batches");
        assert_eq!(plural_headline("model"), "Models");
    }
}
