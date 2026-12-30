# Changelog

All notable changes to this package are documented here. The format follows [Keep a Changelog](https://keepachangelog.com/en/1.1.0/), and versions follow [Semantic Versioning](https://semver.org/).

## Unreleased

## 0.6.0 — 2026-12-30

- Requires laravel-rust 0.7 (`laravel-rust = "0.7"`). There is no release of this crate for laravel-rust 0.6; it moves straight from laravel-rust 0.5 to 0.7. Telescope uses none of the APIs that 0.6 and 0.7 changed, so its code doesn't change: its tables are named in its own queries and migrations, and the request watcher keeps the client's IP inside the entry's JSON content, not in an `ip_address` column, so 0.6's PostgreSQL `inet` change doesn't affect it. Thanks @aphofstede (#5). Applications follow the [laravel-rust upgrade guide](https://github.com/laravel/rust-framework/blob/v0.7.0/docs/upgrade.md).
- Dependencies: tokio 1.55.1 (lockfile).

## 0.5.0 — 2026-12-24

- Requires laravel-rust 0.5 (`laravel-rust = "0.5"`). Telescope uses none of the APIs 0.5 changed (job dispatch returning `Option`, the removed `retry_on_lost_connection`, the new `locale` fields on `config::app::App`), so its code doesn't change. laravel-rust 0.5 retries a query once after a lost connection; Telescope stores entries inside a transaction, which is never retried, and `uuid` is unique, so an entry can't be stored twice. Applications follow the [laravel-rust upgrade guide](https://github.com/laravel/rust-framework/blob/v0.5.0/docs/upgrade.md).
- Dependencies: tokio 1.55.0 (#4), libc 0.2.192, thiserror 2.0.24, uuid 1.30.0 (lockfile).

## 0.4.0 — 2026-12-17

- Requires laravel-rust 0.4 (`laravel-rust = "0.4"`). Telescope uses none of the APIs 0.4 changed, so its code doesn't change; entries keep their UUID v7 identifiers, which the ULID change doesn't touch. Thanks @MElkmeshi (#3). Applications follow the [laravel-rust upgrade guide](https://github.com/laravel/rust-framework/blob/v0.4.0/docs/upgrade.md).
- For applications whose users have ULID keys: laravel-rust 0.4 writes ULIDs in lowercase, so the user recorded on new entries (`user.id` and the `Auth:{id}` tag) is lowercase while entries recorded before the upgrade keep the uppercase form. Searching by the `Auth:{id}` tag finds only one of the two forms; the crate does not rewrite stored entries. Applications that need older entries searchable can lowercase the `Auth:` tags in `telescope_entries_tags` and `user.id` in `telescope_entries.content` themselves.
- Dependencies: tokio 1.54.2, indexmap 2.15, rand 0.10.5 (lockfile).

## 0.3.0 — 2026-12-09

- Requires laravel-rust 0.3 (`laravel-rust = "0.3"`; unified database API without sqlx, CSRF mismatches answered with 403). The migration and the tests use `laravel::db::Transaction` instead of the removed `AnyTransaction`.
- The user of an entry (`IncomingEntry::user()`) is read through `Auth`'s public `FromRequestParts` extractor, since laravel-rust 0.3 made `Auth::of` crate-private; the README's `auth` example does the same.
- `LogWatcher` skips the database's own lines by laravel-rust 0.3's `laravel::db` target instead of `sqlx`'s.

## 0.2.0 — 2026-12-04

- Requires laravel-rust 0.2. Its `laravel::db::migrations!` macro is now declared at module level (`laravel::db::migrations!(fn migrations = "...");`), so applications on laravel-rust 0.1 stay on the previous release.

## 0.1.4 — 2026-12-02

- The dashboard works under a Content Security Policy with nonces: when the request has a CSP nonce (`laravel::view::csp_nonce()`, which laravel-csp sets), its `<style>` and `<script>` tags carry `nonce="..."`, as PHP's `$nonceAttribute`, and so does the Bunny Fonts stylesheet `<link>`, as Laravel's Vite helper does for stylesheets. Without a nonce, the page is unchanged.
- Added `laravel_telescope::csp_nonce(nonce)`, PHP's `Telescope::cspNonce()`: it sets the nonce for the current request.
- The `auth(..)` callback is kept in the application's container instead of a process-wide `OnceLock`, so a second application in the same process (such as parallel tests) uses its own callback, not the first one's.

## 0.1.3 — 2026-12-02

- Fixed: the request watcher recorded only the body input as the payload, so a `GET` request's query parameters were missing. It now records `$request->input()` as PHP does: the query string with the body on top, with `hidden_request_parameters` hidden in both.
- Fixed: the API's list endpoints (`take`, `before`, `tag`, ...), `PUT /telescope-api/exceptions/{id}` and the monitored-tags endpoints read their parameters from the body only. They now also read them from the query string.

## 0.1.2 — 2026-12-02

- The dashboard's lists work on MySQL: `telescope_entries.created_at` is a `datetime` column, which MySQL doesn't read as text, so every list and entry request failed with a `500` ("mismatched types ... SQL type `DATETIME`"). `created_at` now reads and writes as a date and time (still shown as `Y-m-d H:i:s`).
- The tests run on MySQL too: set `DATABASE_URL` and enable the `mysql` feature.

## 0.1.1 — 2026-12-02

- Fixed the README's settings table: an unescaped `|` in a cell broke the docs build.

## 0.1.0 — 2026-12-02

First release.
