//! `DatabaseEntriesRepository`: entries in `telescope_entries`, their tags and the monitored tags.

use laravel::db::{self, Builder, Values, col};
use laravel::time::civil::DateTime;
use laravel::time::tz::Offset;
use serde::Serialize;
use serde_json::{Map, Value};

use crate::config;
use crate::entry::{IncomingEntry, entry_type};

fn table(name: &str) -> laravel::Result<Builder> {
    Ok(match config::current().connection {
        Some(connection) => db::connection(&connection)?.table(name),
        None => db::table(name),
    })
}

/// A UTC date and time to the second, as Telescope stores `created_at`. It binds as a date and
/// time, so PostgreSQL accepts it in its `timestamp` column, and as `Y-m-d H:i:s` text on SQLite.
fn date_time(timestamp: laravel::time::Timestamp) -> DateTime {
    let seconds = laravel::time::Timestamp::from_second(timestamp.as_second()).unwrap_or(timestamp);
    Offset::UTC.to_datetime(seconds)
}

/// An entry as the dashboard reads it: `EntryResult`.
#[derive(Debug, Clone, PartialEq, Serialize)]
pub struct EntryResult {
    /// The entry's uuid.
    pub id: String,
    /// Its sequence, `null` in a single entry.
    pub sequence: Option<i64>,
    /// `batch_id`.
    pub batch_id: String,
    /// `type`.
    #[serde(rename = "type")]
    pub entry_type: String,
    /// `content`.
    pub content: Value,
    /// `tags`.
    pub tags: Vec<String>,
    /// `family_hash`.
    pub family_hash: Option<String>,
    /// `created_at`, as `Y-m-d H:i:s`.
    pub created_at: String,
}

/// The filters of the dashboard's lists: `EntryQueryOptions`.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct EntryQueryOptions {
    /// `batch_id`.
    pub batch_id: Option<String>,
    /// `tag`, comma separated.
    pub tag: Option<String>,
    /// `family_hash`.
    pub family_hash: Option<String>,
    /// `before`: entries before this sequence.
    pub before_sequence: Option<i64>,
    /// `uuids`.
    pub uuids: Option<Vec<String>>,
    /// `take`, 50 by default, `-1` for all.
    pub limit: i64,
}

/// One row of `telescope_entries`. `created_at` decodes as a date and time, which MySQL's and
/// PostgreSQL's date and time columns need (they don't decode as text), and SQLite's text parses as.
type Row = (i64, String, String, Option<String>, String, String, Option<DateTime>);

fn result(row: Row, tags: Vec<String>, with_sequence: bool) -> Option<EntryResult> {
    let (sequence, uuid, batch_id, family_hash, kind, content, created_at) = row;
    let content: Value = serde_json::from_str(&content).ok()?;
    if !content.is_object() {
        return None;
    }
    Some(EntryResult {
        id: uuid,
        sequence: with_sequence.then_some(sequence),
        batch_id,
        entry_type: kind,
        content,
        tags,
        family_hash,
        created_at: created_at
            .map(|created_at| created_at.strftime("%Y-%m-%d %H:%M:%S").to_string())
            .unwrap_or_default(),
    })
}

fn select(builder: Builder) -> Builder {
    builder.select([
        col("sequence"),
        col("uuid"),
        col("batch_id"),
        col("family_hash"),
        col("type"),
        col("content"),
        col("created_at"),
    ])
}

/// The entries store: `DatabaseEntriesRepository`.
#[derive(Debug, Clone, Copy, Default)]
pub struct EntriesRepository;

impl EntriesRepository {
    /// The entry with a uuid, or a uuid prefix: `find()`.
    ///
    /// # Errors
    ///
    /// Fails with a `404` when there's no such entry.
    pub async fn find(&self, id: &str) -> laravel::Result<EntryResult> {
        let short = id.len() < 36 && id.chars().all(|character| character.is_ascii_hexdigit());
        let query = if short {
            table("telescope_entries")?
                .filter(col("uuid").like(format!("{id}%")))
                .order_by(col("sequence").desc())
        } else {
            table("telescope_entries")?.filter(col("uuid").eq(id.to_owned()))
        };
        let rows: Vec<Row> = select(query).limit(1).get().await?;
        let row = rows.into_iter().next().ok_or_else(|| laravel::abort(404))?;
        let tags: Vec<String> = table("telescope_entries_tags")?
            .filter(col("entry_uuid").eq(row.1.clone()))
            .pluck("tag")
            .await?;
        result(row, tags, false).ok_or_else(|| laravel::abort(404))
    }

    /// The entries of a type (or every type) that match the options: `get()`.
    ///
    /// # Errors
    ///
    /// Fails when the query fails.
    pub async fn get(&self, kind: Option<&str>, options: &EntryQueryOptions) -> laravel::Result<Vec<EntryResult>> {
        let mut query = table("telescope_entries")?;
        if let Some(kind) = kind {
            query = query.filter(col("type").eq(kind.to_owned()));
        }
        if let Some(batch) = &options.batch_id {
            query = query.filter(col("batch_id").eq(batch.clone()));
        }
        if let Some(tag) = options.tag.as_deref().filter(|tag| !tag.is_empty()) {
            let tags: Vec<String> = tag.split(',').map(|tag| tag.trim().to_owned()).collect();
            let tagged = table("telescope_entries_tags")?
                .filter(col("tag").is_in(tags))
                .select([col("entry_uuid")]);
            query = query.filter(col("uuid").is_in(tagged));
        }
        if let Some(hash) = &options.family_hash {
            query = query.filter(col("family_hash").eq(hash.clone()));
        }
        if let Some(before) = options.before_sequence {
            query = query.filter(col("sequence").lt(before));
        }
        if let Some(uuids) = &options.uuids {
            query = query.filter(col("uuid").is_in(uuids.clone()));
        }
        if options.family_hash.is_none() && options.tag.is_none() && options.batch_id.is_none() {
            query = query.filter(col("should_display_on_index").eq(true));
        }
        let mut query = select(query).order_by(col("sequence").desc());
        if options.limit >= 0 {
            query = query.limit(u64::try_from(options.limit).unwrap_or(50));
        }
        let rows: Vec<Row> = query.get().await?;
        Ok(rows
            .into_iter()
            .filter_map(|row| result(row, Vec::new(), true))
            .collect())
    }

    /// Stores entries: `store()`. An exception counts its earlier occurrences and hides them
    /// from the index.
    ///
    /// # Errors
    ///
    /// Fails when the query fails.
    pub async fn store(&self, entries: Vec<IncomingEntry>) -> laravel::Result<()> {
        if entries.is_empty() {
            return Ok(());
        }
        crate::entry::without_recording(async {
            let chunk = config::current().chunk.max(1);
            let mut rows = Vec::new();
            let mut tags = Vec::new();
            for mut entry in entries {
                if entry.entry_type == entry_type::EXCEPTION {
                    let hash = entry.family_hash.clone();
                    let occurrences = table("telescope_entries")?
                        .filter(col("type").eq(entry_type::EXCEPTION))
                        .filter(col("family_hash").eq(hash.clone()))
                        .count()
                        .await?;
                    table("telescope_entries")?
                        .filter(col("type").eq(entry_type::EXCEPTION))
                        .filter(col("family_hash").eq(hash))
                        .filter(col("should_display_on_index").eq(true))
                        .update(Values::new().set("should_display_on_index", false))
                        .await?;
                    entry
                        .content
                        .insert("occurrences".to_owned(), Value::from(occurrences + 1));
                }
                for tag in &entry.tags {
                    tags.push(
                        Values::new()
                            .set("entry_uuid", entry.uuid.clone())
                            .set("tag", tag.clone()),
                    );
                }
                rows.push(
                    Values::new()
                        .set("uuid", entry.uuid.clone())
                        .set("batch_id", entry.batch_id.clone())
                        .set("family_hash", entry.family_hash.clone())
                        .set("type", entry.entry_type.clone())
                        .set("content", Value::Object(entry.content.clone()).to_string())
                        .set("created_at", date_time(entry.recorded_at)),
                );
            }
            for rows in rows.chunks(chunk) {
                table("telescope_entries")?.insert(rows.to_vec()).await?;
            }
            for tags in tags.chunks(chunk) {
                let _ = table("telescope_entries_tags")?.insert_or_ignore(tags.to_vec()).await;
            }
            Ok(())
        })
        .await
    }

    /// Merges changes into an entry's content and changes its tags: `update()`.
    ///
    /// # Errors
    ///
    /// Fails when the query fails.
    pub async fn update(
        &self,
        uuid: &str,
        kind: &str,
        changes: Map<String, Value>,
        added: &[String],
        removed: &[String],
    ) -> laravel::Result<bool> {
        crate::entry::without_recording(async {
            let content: Option<String> = table("telescope_entries")?
                .filter(col("uuid").eq(uuid.to_owned()))
                .filter(col("type").eq(kind.to_owned()))
                .value("content")
                .await?;
            let Some(content) = content else { return Ok(false) };
            let mut content: Map<String, Value> = serde_json::from_str(&content).unwrap_or_default();
            content.extend(changes);
            table("telescope_entries")?
                .filter(col("uuid").eq(uuid.to_owned()))
                .filter(col("type").eq(kind.to_owned()))
                .update(Values::new().set("content", Value::Object(content).to_string()))
                .await?;
            for tag in added {
                let _ = table("telescope_entries_tags")?
                    .insert_or_ignore(Values::new().set("entry_uuid", uuid.to_owned()).set("tag", tag.clone()))
                    .await;
            }
            for tag in removed {
                table("telescope_entries_tags")?
                    .filter(col("entry_uuid").eq(uuid.to_owned()))
                    .filter(col("tag").eq(tag.clone()))
                    .delete()
                    .await?;
            }
            Ok(true)
        })
        .await
    }

    /// The monitored tags: `monitoring()`.
    ///
    /// # Errors
    ///
    /// Fails when the query fails.
    pub async fn monitoring(&self) -> laravel::Result<Vec<String>> {
        table("telescope_monitoring")?.pluck("tag").await
    }

    /// Starts monitoring tags: `monitor()`.
    ///
    /// # Errors
    ///
    /// Fails when the query fails.
    pub async fn monitor(&self, tags: &[String]) -> laravel::Result<()> {
        let existing = self.monitoring().await?;
        let rows: Vec<Values> = tags
            .iter()
            .filter(|tag| !existing.contains(tag))
            .map(|tag| Values::new().set("tag", tag.clone()))
            .collect();
        if !rows.is_empty() {
            table("telescope_monitoring")?.insert(rows).await?;
        }
        Ok(())
    }

    /// Stops monitoring tags: `stopMonitoring()`.
    ///
    /// # Errors
    ///
    /// Fails when the query fails.
    pub async fn stop_monitoring(&self, tags: &[String]) -> laravel::Result<()> {
        table("telescope_monitoring")?
            .filter(col("tag").is_in(tags.to_vec()))
            .delete()
            .await?;
        Ok(())
    }

    /// Deletes entries recorded before a time, keeping exceptions if asked: `prune()`.
    ///
    /// # Errors
    ///
    /// Fails when the query fails.
    pub async fn prune(&self, before: laravel::time::Timestamp, keep_exceptions: bool) -> laravel::Result<u64> {
        let mut query = table("telescope_entries")?.filter(col("created_at").lt(date_time(before)));
        if keep_exceptions {
            query = query.filter(col("type").ne("exception"));
        }
        let uuids: Vec<String> = query.pluck("uuid").await?;
        if uuids.is_empty() {
            return Ok(0);
        }
        table("telescope_entries_tags")?
            .filter(col("entry_uuid").is_in(uuids.clone()))
            .delete()
            .await?;
        table("telescope_entries")?
            .filter(col("uuid").is_in(uuids))
            .delete()
            .await
    }

    /// Deletes every entry and monitored tag: `clear()`.
    ///
    /// # Errors
    ///
    /// Fails when the query fails.
    pub async fn clear(&self) -> laravel::Result<()> {
        table("telescope_entries_tags")?.delete().await?;
        table("telescope_entries")?.delete().await?;
        table("telescope_monitoring")?.delete().await?;
        Ok(())
    }
}

/// Stores the entries of a batch.
pub(crate) async fn flush(batch: &str) {
    let entries = crate::entry::take_batch(batch);
    if let Err(error) = EntriesRepository.store(entries).await {
        laravel::report(error);
    }
}
