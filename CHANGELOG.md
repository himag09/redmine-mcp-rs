# Changelog

All notable changes to this project are documented in this file.

## 1.6.2 - 2026-12-29

### Security

- Update `serde_json` from 1.0.154 to 1.0.157 and `url` from 2.5.8 to
  2.5.9 to address four RustSec advisories.

## 1.6.1 - 2026-12-29

### Fixed

- `find_issues`: use `|` for multiple `status_ids`, reject keyword combinations,
  shift `due_date` boundaries by one day (Redmine UTC behavior), default the
  limit to the number of `issue_ids`, and report `missing_ids`.
- `get_project_versions`: filter by `status` client-side and adjust `total_count`.
- `update_issue`/`bulk_update_issues`: compare descriptions with normalized line
  endings; description changes return only `{"changed": true}`.
- `get_attachment`: binary responses omit base64 data; text is capped at 100,000
  characters with a warning.
- `find_issues` warns about unknown `fields` names.
- Tests now cover 123 cases.

## 1.6.0 - 2026-12-29

### Added

- `find_issues`: `issue_ids`, `fields`, `fixed_version_id`, `parent_id`,
  `due_from`, `due_to`, `updated_to` and multiple `status_ids`.
- Short before/after responses for `update_issue` and `transition_issue`, with
  warnings when a requested field was not applied.
- `get_attachment` (image/text/binary) and `bulk_update_issues`.
- `update_time_entry` can move an entry with `issue_id`; time listings and
  summaries include issue subjects; summaries group by user or activity.
- `read_issue`: `notes_only` and description diffs without old/new text.
- `get_project_versions`: `status` filter.
- Tests now cover 117 cases.

## 1.5.0 - 2026-11-19

### Added

- `update_issue_note` and `delete_issue_note` for Redmine 5.0+ journals.
  `delete_issue_note` clears the note text; Redmine has no REST delete for
  journals, so the journal record remains.
- Tests now cover 112 cases across unit, mock-HTTP and stdio layers.

## 1.4.2 - 2026-11-17

### Fixed

- Filter `list_time_entries` and `get_time_summary` by exact `spent_on` values
  after fetching. Redmine's `from`/`to` date filter on this instance returned
  entries from the following day, which made "today" reports wrong.
- Tests now cover 109 cases.

## 1.4.1 - 2026-11-17

### Security

- Upgrade `rmcp` to 3.11.0 to address RUSTSEC-2026-0462, an unbounded response
  body issue in the Streamable HTTP client transports (not used by this stdio
  server, but removed to keep the RustSec audit clean).

## 1.4.0 - 2026-11-17

### Added

- `get_time_summary` for date-range time reports grouped by day or issue, with
  internal pagination and compact totals.
- `list_time_entries` now accepts optional `issue_id`, `project_id`, `user_id`,
  `activity_id`, `from` and `to`, and returns only `id`, `issue_id`, `spent_on`,
  `hours`, `activity` and `comments` per row.
- Tests now cover 108 cases across unit, mock-HTTP and stdio layers.

## 1.3.0 - 2026-11-02

### Added

- `add_issue_relation` and `delete_issue_relation` for Redmine issue relations,
  including `relates`, `blocks`, `precedes`, `follows` and other relation types.
- `list_project_members` for project memberships and roles without requiring
  Redmine administrator rights.
- Documented parent/child issues and relation reading.
- Tests now cover 102 cases across unit, mock-HTTP and stdio layers.

## 1.2.0 - 2026-11-02

### Added

- `update_time_entry` write tool for `PUT /time_entries/{id}.json`.
- `delete_time_entry` write tool for `DELETE /time_entries/{id}.json`.
- README instructions for installing prebuilt binaries from a GitHub release,
  without Rust or Cargo.
- Tests now cover 96 cases across unit, mock-HTTP and stdio layers.

## 1.1.0 - 2026-11-02

### Added

- `log_time` write tool for `POST /time_entries.json` with issue, hours,
  activity, date and comments.
- `list_time_entries` read tool for hours, comments, activity and user per issue,
  with pagination.
- `get_metadata` now returns `time_entry_activities`.
- Time-entry validation (hours 0-24, dates, positive ids), read-only enforcement,
  mock HTTP and stdio coverage (91 tests).

## 1.0.0 - 2026-10-30

### Added

- Rust MCP server for the Redmine REST API over stdio.
- 13 tools: issue read/search/create/update/note/transition/attachment,
  projects, versions, categories, trackers/statuses and metadata.
- Global full-text search (`GET /search.json`) with scope, type filters,
  attachment search and pagination.
- Argument validation, pagination, date and range checks, and clear error
  messages.
- Read-only mode (`REDMINE_READ_ONLY`), which hides and rejects every write
  tool.
- API key redaction, same-origin redirect policy, no redirects for writes, GET
  retries only for transient failures.
- Response, MCP message and attachment size caps.
- CLI with `--help`, `--version` and the read-only `--check` health check.
- Official `rmcp` 3.8 SDK for the MCP protocol and stdio transport.
- Unit, mock-HTTP integration and stdio end-to-end tests (85 tests).
- CI for formatting, clippy, tests, documentation, release build and MSRV.
- Dependabot updates and a RustSec advisory audit workflow.
- Multi-platform release workflow with SHA-256 checksums.

### Security

- The API key is sent only in `X-Redmine-API-Key`, never logged, and every
  `api_key` field in a Redmine response is removed before the model sees it.
- Search result URLs outside the configured Redmine origin are returned as
  `null`.
- Write requests are never retried or replayed through redirects.
