# Changelog

All notable changes to this package are documented here. The format follows [Keep a Changelog](https://keepachangelog.com/en/1.1.0/), and versions follow [Semantic Versioning](https://semver.org/).

## Unreleased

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
