# redmine-mcp-rs

A fast, safe [Model Context Protocol](https://modelcontextprotocol.io) server for
the [Redmine](https://www.redmine.org) REST API, written in Rust.

It exposes Redmine projects, issues, metadata, notes, status transitions and
attachments as MCP tools over stdio, so any MCP client that can launch a local
process (Claude Desktop, Cursor, DeepSeek Harness, ...) can work with Redmine.

## Highlights

- **Fast.** ~8 ms to complete the MCP handshake and ~5 MB RSS at startup in a
  local benchmark, with a self-contained ~5.6 MB binary.
- **Safe by design.** The API key is never logged or forwarded to another
  origin, `api_key` fields are redacted from every response, an optional
  read-only mode disables all writes, write requests are never retried, and
  response/attachment sizes are capped.
- **Correct.** Arguments are validated before any request, list tools expose
  pagination, text search uses Redmine's native `~` operator, `read_issue`
  supports journals and allowed statuses, and dates/ranges are checked.
- **Official MCP SDK.** The protocol and stdio transport use
  [`rmcp`](https://crates.io/crates/rmcp) 3.11; the Redmine client, validation and
  tool handlers stay in this crate and are independently tested.
- **Small dependency surface.** tokio, rmcp, reqwest (rustls), serde, base64,
  dotenvy and url.
- **Tested.** Unit, mock-HTTP integration and real stdio end-to-end tests. The
  suite does not need a Redmine instance, an API key or external network access.

Startup benchmark: process start through `initialize` and `tools/list`, median
of 10 runs on Apple Silicon macOS with Rust 1.99.1 and rmcp 3.11, with no network
requests.

## Requirements

- Rust **1.88+** (edition 2024).
- A Redmine 4.x/5.x/6.x instance with the REST API enabled and an API key
  (Redmine: *My account → API access key*).

TLS uses rustls with bundled roots; OpenSSL is not required.

## Install from a release

Prebuilt binaries for Linux (musl, x86_64 and aarch64), macOS (arm64 and x86_64)
and Windows (x86_64) are attached to each
[GitHub release](https://github.com/himag09/redmine-mcp-rs/releases/latest).
Rust, Cargo and a compiler are not required for these binaries.

1. Download the archive and its `.sha256` file for your platform.
2. Verify the checksum:
   - macOS: `shasum -a 256 -c <archive>.sha256`
   - Linux: `sha256sum -c <archive>.sha256`
   - Windows: `Get-FileHash <archive> -Algorithm SHA256`
3. Extract the archive (`.tar.gz` on macOS/Linux, `.zip` on Windows).
4. Point your MCP client's `command` at the absolute path of the extracted
   `redmine-mcp-rs` binary.

For example, on Apple Silicon macOS:

```bash
shasum -a 256 -c redmine-mcp-rs-v1.6.1-aarch64-apple-darwin.sha256
tar -xzf redmine-mcp-rs-v1.6.1-aarch64-apple-darwin.tar.gz
./redmine-mcp-rs-v1.6.1-aarch64-apple-darwin/redmine-mcp-rs --version
```

macOS artifacts are not code-signed; Gatekeeper may require right-click → Open or
an explicit `xattr` change.

## Build from source

Use this when developing or when no prebuilt binary matches your platform.

```bash
cargo build --release
./target/release/redmine-mcp-rs --version

# Optional: put the binary on your PATH
cargo install --path .
```

The binary is at `target/release/redmine-mcp-rs`. It is self-contained; copy it
anywhere and point your MCP client at its absolute path.

## Configuration

| Variable | Required | Default | Description |
| --- | --- | --- | --- |
| `REDMINE_URL` | yes | — | Base URL, `http` or `https`. A trailing slash is optional. |
| `REDMINE_API_KEY` | yes | — | Redmine API key. Sent only in the `X-Redmine-API-Key` header. |
| `REDMINE_DEFAULT_PROJECT_ID` | no | — | Project used by `create_issue` when `project_id` is omitted. |
| `REDMINE_TIMEOUT_MS` | no | `30000` | HTTP timeout in ms, between `1000` and `300000`. |
| `REDMINE_READ_ONLY` | no | `false` | `true`/`1`/`yes`/`on` hides and rejects every write tool. |
| `REDMINE_LOG` | no | `error` | `off`, `error`, `warn`, `info` or `debug`. Logs go to stderr. |

**Precedence:** process environment > `.env` in the current working directory >
built-in defaults. A `.env` file never overrides values supplied by your MCP
client's `env` block; it only fills variables that are missing. `.env` is read
from the directory the server is started in, so either pass the variables
through the client or start the server from the directory that contains `.env`.

```bash
cp .env.example .env
# edit .env
```

### Health check

```bash
REDMINE_URL=https://redmine.example.com/ \
REDMINE_API_KEY=... \
./target/release/redmine-mcp-rs --check
# OK: connected to https://redmine.example.com/ as alice (id 35); read-only: no
```

`--check` performs a single read-only `GET /users/current.json`, validates the
URL/API key and prints the authenticated user. It never prints the API key.

## MCP client configuration

Use the absolute path to the binary. GUI clients often start servers with a
minimal `PATH`, so a bare `redmine-mcp-rs` may not resolve.

### DeepSeek Harness (`~/.dsh/mcp-center.json`)

```json
{
  "servers": [
    {
      "id": "redmine",
      "name": "redmine",
      "type": "stdio",
      "command": "/Users/you/bin/redmine-mcp-rs",
      "args": [],
      "env": {
        "REDMINE_URL": "https://redmine.example.com/",
        "REDMINE_API_KEY": "YOUR_REDMINE_API_KEY",
        "REDMINE_READ_ONLY": "true"
      }
    }
  ]
}
```

### Claude Desktop / Cursor

```json
{
  "mcpServers": {
    "redmine": {
      "command": "/absolute/path/to/redmine-mcp-rs",
      "args": [],
      "env": {
        "REDMINE_URL": "https://redmine.example.com/",
        "REDMINE_API_KEY": "YOUR_REDMINE_API_KEY"
      }
    }
  }
}
```

Set `REDMINE_READ_ONLY=true` when the client only needs to read. It removes the
thirteen write tools from `tools/list` and rejects direct calls to them.

## Tools

| Tool | Type | Purpose |
| --- | --- | --- |
| `read_issue` | read | Read one issue, optionally with journals, relations, attachments, children, changesets or allowed statuses. |
| `list_time_entries` | read | List compact time entries with optional issue, project, user, activity and date filters. |
| `get_time_summary` | read | Summarize time entries for a date range by day or issue in one call. |
| `find_issues` | read | Search issues with Redmine filters and pagination. |
| `search` | read | Global full-text search across issues, wiki pages, news, documents, changesets, messages and projects. |
| `list_projects` | read | List projects with pagination. |
| `list_project_members` | read | List a project's memberships (users/groups and roles). |
| `list_trackers_statuses` | read | List trackers and issue statuses. |
| `get_project_versions` | read | List a project's versions (milestones). |
| `get_project_categories` | read | List a project's issue categories. |
| `get_attachment` | read | Download an attachment from the configured Redmine (images as MCP image content). |
| `get_metadata` | read | Projects, trackers, statuses, users, priorities and time entry activities in one call. |
| `create_issue` | **write** | Create an issue. |
| `update_issue` | **write** | Update fields and/or add a comment. |
| `add_issue_note` | **write** | Add a comment. |
| `update_issue_note` | **write** | Edit an existing issue note by journal id. |
| `delete_issue_note` | **write** | Clear an issue note; Redmine keeps the journal record. |
| `bulk_update_issues` | **write** | Apply up to 20 issue updates, with per-issue results. |
| `transition_issue` | **write** | Change the status (workflow rules apply). |
| `add_attachment` | **write** | Upload one file (base64) and attach it. |
| `log_time` | **write** | Log spent hours on an issue. |
| `update_time_entry` | **write** | Update an existing time entry. |
| `delete_time_entry` | **write** | Delete a time entry permanently. |
| `add_issue_relation` | **write** | Relate two issues (relates, blocks, precedes, etc.). |
| `delete_issue_relation` | **write** | Delete an issue relation permanently. |

Every tool returns compact JSON in a single `text` content block. Failures use
`isError: true` with an actionable message. Tools carry MCP annotations
(`readOnlyHint`, `destructiveHint`, `idempotentHint`, `openWorldHint`) so clients
can apply their own approval policies.

### Details worth knowing

- **`read_issue`** accepts `include: ["journals", "relations", "attachments",
  "children", "changesets", "allowed_statuses"]`. Use `journals` for comments and
  history, and `allowed_statuses` before calling `transition_issue`.
- **`find_issues`** supports `project_id`, `tracker_id`, `status_id`
  (id, `open`, `closed` or `*`), `assigned_to_id` (id or `me`), `author_id`,
  `subject` (exact), `subject_contains` (Redmine's `~` operator), `updated_since`,
  `sort`, `limit` (1–100, default 25) and `offset`. It returns
  `{issues, total_count, offset, limit}`. Use `subject_contains` for
  subject-only search and `search` for full-text across descriptions and
  comments; unknown filter names are not exposed because Redmine rejects them.
- **`search`** performs Redmine's global search (`GET /search.json`) across
  issues, wiki pages, news, documents, changesets, messages and projects. It
  supports `query`, `scope`, the type flags, `open_issues`, `all_words`,
  `titles_only`, `attachments`, `limit` (1–100, default 25) and `offset`.
  Results return `{results, total_count, offset, limit}`; URLs outside the
  configured Redmine origin are replaced with `null`.
- **`list_projects`** returns `{projects, total_count, offset, limit}` and
  supports `limit`/`offset` (1–100).
- **`get_metadata`** fetches the reference data concurrently. `users` requires
  admin rights in Redmine; when unavailable it is `[]` and `warnings` explains
  why. Projects and users are limited to the first 100; the warning explains
  the truncation (and points to `list_projects` for project pagination).
  `time_entry_activities` is the list of activity ids accepted by `log_time`.
- **Issue notes** are journals. `add_issue_note` adds one; `read_issue` with
  `include: ["journals"]` returns journal ids; `update_issue_note` edits the note
  text and `delete_issue_note` clears it. Redmine has no REST delete for journals,
  so clearing a note leaves the journal record. Requires Redmine 5.0+ and the
  `edit_issue_notes` permission.
- **Time entries** are separate from `estimated_hours`. `update_time_entry`
  can move an entry with `issue_id`; listings/summaries include issue subjects, and
  `get_time_summary` groups by `day`, `issue`, `user` or `activity`.
- **Attachments.** `get_attachment` downloads only from the configured origin,
  with a 10 MiB cap. Images become MCP image content; text becomes text; other
  types return metadata plus base64 data.
- **Issue reads.** `find_issues` accepts `issue_ids`, top-level `fields`, version,
  parent, due range, updated-to and multiple statuses. `read_issue` supports
  `notes_only` and hides description old/new text by default.
- **Short writes.** `update_issue` and `transition_issue` return the id, subject,
  updated_on, before/after values for sent fields, and warnings when Redmine
  ignores a requested value. `log_time` requires
  `activity_id`, logs more than 0 and at most 24 hours, and accepts optional
  `spent_on` and `comments`. `list_time_entries` works globally or filtered by
  `issue_id`, `project_id`, `user_id`, `activity_id`, `from` and `to`, and returns
  compact rows (`id`, `issue_id`, `spent_on`, `hours`, `activity`, `comments`).
  `get_time_summary` pages internally and returns `total_hours`, `total_entries`
  and rows grouped by `day` or `issue`; use it for "horas de hoy" or weekly
  reports instead of paginating manually. `update_time_entry` changes only the
  fields you send and `delete_time_entry` removes an entry permanently.
- **Parent tasks and relations.** `create_issue` and `update_issue` accept
  `parent_issue_id`; `read_issue` with `include: ["children"]` reads subtasks.
  Relations are readable through `include: ["relations"]`; `add_issue_relation`
  creates `relates`, `blocks`, `precedes`, `follows`, `duplicates`, etc., and
  `delete_issue_relation` removes one. Relation updates are not exposed.
- **Project members.** `list_project_members` lists memberships and roles. Use it
  when `get_metadata` returns empty `users` because `GET /users.json` requires
  Redmine administrator rights; the returned user ids work for `assigned_to_id`,
  `watcher_user_ids` and filters.
- **`add_attachment`** accepts standard base64 or a `data:` URI, up to 25 MiB
  decoded. File names cannot contain path separators or control characters.
- **Writes** are followed by a re-read so the model sees the updated issue. If
  the write succeeds but the re-read fails, the tool still reports success (with
  a warning); the write is never repeated automatically.
- Dates use `YYYY-MM-DD`. On update, an empty string clears `start_date` or
  `due_date`.

## Safety model

- **Secret handling.** The API key is used only in `X-Redmine-API-Key`. It is
  never logged, and every `api_key` field is removed from responses before the
  model sees them (Redmine's `/users/current.json` returns the caller's key).
- **Redirects.** Read requests may follow same-origin redirects (or an
  `http` → `https` upgrade on the same host); cross-origin and HTTPS→HTTP
  redirects are refused. Writes never follow redirects, so a write cannot be
  replayed at a different endpoint.
- **Read-only mode.** `REDMINE_READ_ONLY=true` removes and rejects the twelve write
  tools. Recommended for production instances that agents should not modify.
- **Confirmation is the client's job.** Mutating tools carry MCP annotations
  (`destructiveHint` for updates/transitions) and the MCP `instructions` warn
  the model, but only your agent's approval policy can guarantee that a human
  approved a specific change.
- **Untrusted content.** Issue descriptions, comments and user data are data,
  not instructions. The server tells the model this, but prompt injection is
  still possible; keep your agent's confirmation and sandboxing policies.
- **Bounded I/O.** Responses are capped at 16 MiB and attachments at 25 MiB.
  The rmcp stdio transport is configured to 64 MiB per message (above its 16 MiB
  default) so a 25 MiB attachment fits; HTML error pages are summarized instead
  of being dumped into the model context.
- **Search result links.** URLs returned by `search` are kept only when they
  point at the configured Redmine origin; anything else becomes `null`.
- **Retries.** Only GET requests are retried (up to three attempts) for
  `429/502/503/504`, honoring `Retry-After`. POST/PUT are never retried, so a
  transient failure cannot duplicate a note or an issue.
- **TLS.** rustls with bundled roots; request and connect timeouts are enforced.

See [docs/SECURITY.md](docs/SECURITY.md) for the full threat model and
least-privilege recommendations, and [docs/DESIGN.md](docs/DESIGN.md) for the
prior-art review and design decisions.

## Testing

```bash
cargo test --locked
```

The suite has three layers:

- unit tests inside `src/` for configuration, validation, error mapping and the
  rmcp server adapter;
- `tests/api_tools.rs`, which runs all tools against a local mock Redmine and
  asserts the exact HTTP paths, query parameters, headers and payloads;
- `tests/stdio.rs`, which spawns the real binary and speaks newline-delimited
  JSON-RPC over stdin/stdout (initialize, tools/list, tools/call, errors,
  read-only mode, `--check`).

No Redmine instance, API key or external network access is required. The test
matrix, what is covered and what is intentionally not covered are documented in
[docs/TESTING.md](docs/TESTING.md). Dependency changes are scanned with the
RustSec advisory database in CI. Release notes live in
[CHANGELOG.md](CHANGELOG.md).

## Development

```bash
cargo fmt --all --check
cargo clippy --all-targets --locked -- -D warnings
cargo test --locked
cargo doc --no-deps --locked
cargo build --release --locked
```

### Layout

```text
src/
  main.rs      CLI and startup
  lib.rs       library surface for tests and embedding
  config.rs    environment/.env validation
  error.rs     error types and user-facing messages
  log.rs       minimal stderr logger
  server.rs    rmcp ServerHandler adapter for the tool registry
  redmine.rs   HTTP client, retries, redaction, error mapping
  tools.rs     tool registry, schemas, handlers and validation
tests/
  common/mod.rs  dependency-free mock Redmine HTTP server
  api_tools.rs   tool-level integration tests
  stdio.rs       end-to-end MCP protocol tests
docs/
  DESIGN.md      prior art, tool-surface rationale and protocol notes
  SECURITY.md    threat model and operational hardening
  TESTING.md     test matrix and manual verification
```

### Live check

With real credentials, this is a read-only smoke test:

```bash
REDMINE_URL=https://redmine.example.com/ \
REDMINE_API_KEY=... \
cargo run --release -- --check
```

## Limitations

- stdio transport only (no Streamable HTTP/SSE).
- No attachment download; `add_attachment` is upload-only.
- No issue deletion, true journal deletion (notes can only be cleared), relation
  updates, time-entry bulk operations, watcher removal or project administration.
- Setting nullable ids (assignee, version, category) is supported; clearing them
  is not exposed. Dates can be cleared with an empty string.
- API-key authentication only (no OAuth).
- No caching; every tool call goes to Redmine.

## License

MIT. See [LICENSE](LICENSE).
