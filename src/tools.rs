//! MCP tool definitions and their Redmine operations.
//!
//! Design notes:
//! * Arguments are validated before any HTTP request; unknown fields are
//!   rejected so a typo cannot silently change a write.
//! * Tools return compact JSON; failures become `isError` tool results.
//! * Read-only mode hides and rejects every write tool.
//! * Text search uses Redmine's native `subject=~...` operator through
//!   `subject_contains`; unknown filter names such as `query` are not exposed
//!   because Redmine answers HTTP 500 for them.

use std::collections::{BTreeMap, BTreeSet};

use base64::Engine as _;
use serde::de::DeserializeOwned;
use serde::{Deserialize, Serialize};
use serde_json::{Map, Value, json};
use url::Url;

use crate::error::{Error, Result};
use crate::redmine::RedmineClient;

/// Maximum decoded attachment size (25 MiB).
pub const MAX_ATTACHMENT_BYTES: usize = 25 * 1024 * 1024;
const DEFAULT_PAGE_SIZE: u32 = 25;
const MAX_PAGE_SIZE: u32 = 100;
const SUBJECT_MAX_CHARS: usize = 255;
const FILENAME_MAX_CHARS: usize = 255;
const SUMMARY_PAGE_SIZE: u32 = 100;
const MAX_SUMMARY_ENTRIES: usize = 10_000;
const RELATION_TYPES: [&str; 11] = [
    "relates",
    "duplicates",
    "duplicated",
    "blocks",
    "blocked",
    "precedes",
    "follows",
    "copies",
    "copied_to",
    "closes",
    "closed_by",
];

/// Shared application state.
pub struct App {
    pub client: RedmineClient,
    pub default_project_id: Option<u64>,
    pub read_only: bool,
}

impl App {
    pub fn new(config: crate::config::Config) -> Result<Self> {
        Ok(Self {
            client: RedmineClient::new(&config)?,
            default_project_id: config.default_project_id,
            read_only: config.read_only,
        })
    }
}

/// Tools that modify Redmine. Everything else is read-only.
pub fn is_write(name: &str) -> bool {
    matches!(
        name,
        "create_issue"
            | "update_issue"
            | "add_issue_note"
            | "transition_issue"
            | "add_attachment"
            | "log_time"
            | "update_time_entry"
            | "delete_time_entry"
            | "add_issue_relation"
            | "delete_issue_relation"
            | "update_issue_note"
            | "delete_issue_note"
            | "bulk_update_issues"
    )
}

pub fn is_known(name: &str) -> bool {
    matches!(
        name,
        "create_issue"
            | "update_issue"
            | "list_projects"
            | "list_trackers_statuses"
            | "read_issue"
            | "add_issue_note"
            | "transition_issue"
            | "find_issues"
            | "search"
            | "add_attachment"
            | "get_project_versions"
            | "get_project_categories"
            | "get_metadata"
            | "log_time"
            | "list_time_entries"
            | "update_time_entry"
            | "delete_time_entry"
            | "add_issue_relation"
            | "delete_issue_relation"
            | "list_project_members"
            | "get_time_summary"
            | "update_issue_note"
            | "delete_issue_note"
            | "bulk_update_issues"
            | "get_attachment"
    )
}

/// Tool descriptors for `tools/list`.
pub fn specs(read_only: bool) -> Vec<Value> {
    let mut tools = vec![
        create_issue_spec(),
        update_issue_spec(),
        list_projects_spec(),
        list_trackers_statuses_spec(),
        read_issue_spec(),
        list_time_entries_spec(),
        get_time_summary_spec(),
        add_issue_note_spec(),
        update_issue_note_spec(),
        delete_issue_note_spec(),
        bulk_update_issues_spec(),
        transition_issue_spec(),
        find_issues_spec(),
        search_spec(),
        add_attachment_spec(),
        log_time_spec(),
        update_time_entry_spec(),
        delete_time_entry_spec(),
        add_issue_relation_spec(),
        delete_issue_relation_spec(),
        get_attachment_spec(),
        get_project_versions_spec(),
        get_project_categories_spec(),
        list_project_members_spec(),
        get_metadata_spec(),
    ];
    if read_only {
        tools.retain(|tool| {
            tool.get("name")
                .and_then(Value::as_str)
                .map(|name| !is_write(name))
                .unwrap_or(false)
        });
    }
    tools
}

/// Executes a tool call. Errors become `isError` tool results in the MCP layer.
pub async fn call(app: &App, name: &str, args: Value) -> Result<Value> {
    if app.read_only && is_write(name) {
        return Err(Error::validation(format!(
            "tool {name} is disabled because REDMINE_READ_ONLY is enabled"
        )));
    }

    match name {
        "create_issue" => create_issue(app, args).await,
        "update_issue" => update_issue(app, args).await,
        "list_projects" => list_projects(app, args).await,
        "list_trackers_statuses" => list_trackers_statuses(app, args).await,
        "read_issue" => read_issue(app, args).await,
        "list_time_entries" => list_time_entries(app, args).await,
        "get_time_summary" => get_time_summary(app, args).await,
        "add_issue_note" => add_issue_note(app, args).await,
        "update_issue_note" => update_issue_note(app, args).await,
        "delete_issue_note" => delete_issue_note(app, args).await,
        "bulk_update_issues" => bulk_update_issues(app, args).await,
        "get_attachment" => get_attachment(app, args).await,
        "transition_issue" => transition_issue(app, args).await,
        "find_issues" => find_issues(app, args).await,
        "search" => search(app, args).await,
        "add_attachment" => add_attachment(app, args).await,
        "log_time" => log_time(app, args).await,
        "update_time_entry" => update_time_entry(app, args).await,
        "delete_time_entry" => delete_time_entry(app, args).await,
        "add_issue_relation" => add_issue_relation(app, args).await,
        "delete_issue_relation" => delete_issue_relation(app, args).await,
        "get_project_versions" => get_project_versions(app, args).await,
        "get_project_categories" => get_project_categories(app, args).await,
        "list_project_members" => list_project_members(app, args).await,
        "get_metadata" => get_metadata(app, args).await,
        other => Err(Error::protocol(format!("unknown tool: {other}"))),
    }
}

// --- Handlers -----------------------------------------------------------

async fn create_issue(app: &App, args: Value) -> Result<Value> {
    let args: CreateIssueArgs = parse_args("create_issue", args)?;
    let issue = build_create_issue(args, app.default_project_id)?;
    let response = app.client.create_issue(&issue).await?;
    Ok(unwrap_issue(response))
}

async fn update_issue(app: &App, args: Value) -> Result<Value> {
    let args: UpdateIssueArgs = parse_args("update_issue", args)?;
    apply_update_issue(app, args).await
}

async fn apply_update_issue(app: &App, args: UpdateIssueArgs) -> Result<Value> {
    ensure_positive("issue_id", args.issue_id)?;
    let payload = build_update_issue(&args)?;
    let fields = requested_update_fields(&args);
    let before = unwrap_issue(
        app.client
            .get_issue(args.issue_id, &["watchers".to_string()])
            .await?,
    );
    app.client.update_issue(args.issue_id, &payload).await?;
    let mut warnings = Vec::new();
    let after = match app
        .client
        .get_issue(args.issue_id, &["watchers".to_string()])
        .await
    {
        Ok(value) => Some(unwrap_issue(value)),
        Err(error) => {
            warnings.push(format!(
                "write succeeded but the issue could not be re-read: {error}"
            ));
            None
        }
    };
    Ok(short_issue_result(
        args.issue_id,
        &before,
        after.as_ref(),
        &fields,
        warnings,
    ))
}

async fn list_projects(app: &App, args: Value) -> Result<Value> {
    let args: PageArgs = parse_args("list_projects", args)?;
    let limit = validate_limit(args.limit)?;
    let offset = args.offset.unwrap_or(0);
    app.client.list_projects(limit, offset).await
}

async fn list_trackers_statuses(app: &App, args: Value) -> Result<Value> {
    let _: EmptyArgs = parse_args("list_trackers_statuses", args)?;
    let (trackers, statuses) =
        tokio::join!(app.client.get_trackers(), app.client.get_issue_statuses());
    Ok(json!({
        "trackers": array_field(trackers?, "trackers"),
        "statuses": array_field(statuses?, "issue_statuses"),
    }))
}

async fn read_issue(app: &App, args: Value) -> Result<Value> {
    let args: ReadIssueArgs = parse_args("read_issue", args)?;
    ensure_positive("issue_id", args.issue_id)?;
    let include = match args.include {
        Some(include) => validate_includes(&include)?,
        None => Vec::new(),
    };
    let response = app.client.get_issue(args.issue_id, &include).await?;
    let mut issue = unwrap_issue(response);
    sanitize_issue_journals(&mut issue, args.notes_only.unwrap_or(false));
    Ok(issue)
}

async fn list_time_entries(app: &App, args: Value) -> Result<Value> {
    let args: ListTimeEntriesArgs = parse_args("list_time_entries", args)?;
    validate_time_range(args.from.as_deref(), args.to.as_deref())?;
    let limit = validate_limit(args.limit)?;
    let offset = args.offset.unwrap_or(0);
    let mut response = if args.from.is_some() || args.to.is_some() {
        let mut query = Vec::new();
        if let Some(issue_id) = args.issue_id {
            ensure_positive("issue_id", issue_id)?;
            query.push(("issue_id".to_string(), issue_id.to_string()));
        }
        push_time_id_filters(&mut query, args.user_id, args.project_id, args.activity_id)?;
        let entries =
            fetch_all_time_entries(app, &query, args.from.as_deref(), args.to.as_deref()).await?;
        let total = entries.len();
        let page: Vec<Value> = entries
            .into_iter()
            .skip(offset as usize)
            .take(limit as usize)
            .collect();
        compact_time_entry_rows(&page, total, offset as usize, limit as usize)
    } else {
        let query = build_time_entry_query(&args)?;
        compact_time_entries(app.client.list_time_entries(&query).await?)
    };
    enrich_issue_subjects(app, &mut response).await;
    Ok(response)
}

async fn get_time_summary(app: &App, args: Value) -> Result<Value> {
    let args: TimeSummaryArgs = parse_args("get_time_summary", args)?;
    let group_by = validate_group_by(args.group_by.as_deref().unwrap_or("day"))?;
    validate_time_range(Some(&args.from), Some(&args.to))?;
    let mut query = Vec::new();
    push_time_id_filters(&mut query, args.user_id, args.project_id, args.activity_id)?;
    let entries = fetch_all_time_entries(app, &query, Some(&args.from), Some(&args.to)).await?;
    let subjects = if group_by == "issue" {
        let ids: Vec<u64> = entries
            .iter()
            .filter_map(|e| e.pointer("/issue/id").and_then(Value::as_u64))
            .collect();
        fetch_issue_subjects(app, &ids).await
    } else {
        BTreeMap::new()
    };
    summarize_time_entries(&args.from, &args.to, &group_by, &entries, &subjects)
}

async fn log_time(app: &App, args: Value) -> Result<Value> {
    let args: LogTimeArgs = parse_args("log_time", args)?;
    let time_entry = build_time_entry(&args)?;
    let response = app.client.create_time_entry(&time_entry).await?;
    Ok(unwrap_time_entry(response))
}

async fn update_time_entry(app: &App, args: Value) -> Result<Value> {
    let args: UpdateTimeEntryArgs = parse_args("update_time_entry", args)?;
    ensure_positive("time_entry_id", args.time_entry_id)?;
    let time_entry = build_time_entry_update(&args)?;
    app.client
        .update_time_entry(args.time_entry_id, &time_entry)
        .await?;
    Ok(json!({ "id": args.time_entry_id, "succeeded": true }))
}

async fn delete_time_entry(app: &App, args: Value) -> Result<Value> {
    let args: DeleteTimeEntryArgs = parse_args("delete_time_entry", args)?;
    ensure_positive("time_entry_id", args.time_entry_id)?;
    app.client.delete_time_entry(args.time_entry_id).await?;
    Ok(json!({ "id": args.time_entry_id, "deleted": true }))
}

async fn add_issue_relation(app: &App, args: Value) -> Result<Value> {
    let args: AddIssueRelationArgs = parse_args("add_issue_relation", args)?;
    let relation = build_issue_relation(&args)?;
    let response = app
        .client
        .create_issue_relation(args.issue_id, &relation)
        .await?;
    Ok(unwrap_relation(response))
}

async fn delete_issue_relation(app: &App, args: Value) -> Result<Value> {
    let args: DeleteIssueRelationArgs = parse_args("delete_issue_relation", args)?;
    ensure_positive("relation_id", args.relation_id)?;
    app.client.delete_issue_relation(args.relation_id).await?;
    Ok(json!({ "id": args.relation_id, "deleted": true }))
}

async fn list_project_members(app: &App, args: Value) -> Result<Value> {
    let args: ProjectMembersArgs = parse_args("list_project_members", args)?;
    ensure_positive("project_id", args.project_id)?;
    let limit = validate_limit(args.limit)?;
    let offset = args.offset.unwrap_or(0);
    app.client
        .get_project_members(args.project_id, limit, offset)
        .await
}

async fn add_issue_note(app: &App, args: Value) -> Result<Value> {
    let args: AddNoteArgs = parse_args("add_issue_note", args)?;
    ensure_positive("issue_id", args.issue_id)?;
    let notes = validate_non_empty("notes", &args.notes)?;
    app.client
        .add_note(args.issue_id, &notes, args.private_notes.unwrap_or(false))
        .await?;
    refetch_issue(app, args.issue_id, "add_issue_note").await
}

async fn update_issue_note(app: &App, args: Value) -> Result<Value> {
    let args: UpdateNoteArgs = parse_args("update_issue_note", args)?;
    ensure_positive("journal_id", args.journal_id)?;
    let notes = validate_non_empty("notes", &args.notes)?;
    app.client
        .update_journal_notes(args.journal_id, &notes)
        .await?;
    Ok(json!({ "id": args.journal_id, "succeeded": true }))
}

async fn delete_issue_note(app: &App, args: Value) -> Result<Value> {
    let args: DeleteNoteArgs = parse_args("delete_issue_note", args)?;
    ensure_positive("journal_id", args.journal_id)?;
    app.client.update_journal_notes(args.journal_id, "").await?;
    Ok(json!({
        "id": args.journal_id,
        "cleared": true,
        "journal_deleted": false,
        "warning": "Redmine has no REST delete for journals; the note text was cleared and the journal record remains."
    }))
}

async fn bulk_update_issues(app: &App, args: Value) -> Result<Value> {
    let args: BulkUpdateArgs = parse_args("bulk_update_issues", args)?;
    if args.updates.is_empty() || args.updates.len() > 20 {
        return Err(Error::validation(
            "updates must contain 1 to 20 issue updates",
        ));
    }
    let mut results = Vec::new();
    let mut succeeded = 0usize;
    for item in args.updates {
        let issue_id = item.issue_id;
        match apply_update_issue(app, item).await {
            Ok(result) => {
                succeeded += 1;
                results.push(json!({"issue_id": issue_id, "ok": true, "result": result}));
            }
            Err(error) => {
                results.push(json!({"issue_id": issue_id, "ok": false, "error": error.to_string()}))
            }
        }
    }
    let failed = results.len() - succeeded;
    Ok(json!({"results": results, "succeeded": succeeded, "failed": failed}))
}

async fn get_attachment(app: &App, args: Value) -> Result<Value> {
    let args: GetAttachmentArgs = parse_args("get_attachment", args)?;
    ensure_positive("attachment_id", args.attachment_id)?;
    let (meta, bytes, content_type) = app.client.get_attachment(args.attachment_id).await?;
    let filename = meta.get("filename").and_then(Value::as_str).unwrap_or("");
    let mime = if content_type.is_empty() {
        meta.get("content_type")
            .and_then(Value::as_str)
            .unwrap_or("application/octet-stream")
            .to_string()
    } else {
        content_type
    };
    if mime.to_ascii_lowercase().starts_with("image/") {
        return Ok(
            json!({"__mcp_content":[{"type":"image","data":base64::engine::general_purpose::STANDARD.encode(&bytes),"mimeType":mime}]}),
        );
    }
    let is_text = mime.to_ascii_lowercase().starts_with("text/")
        || ["json", "xml", "csv", "yaml", "yml", "md", "txt", "log"]
            .iter()
            .any(|ext| filename.to_ascii_lowercase().ends_with(&format!(".{ext}")));
    if is_text && let Ok(text) = String::from_utf8(bytes.clone()) {
        let mut chars = text.chars();
        let truncated: String = chars.by_ref().take(100_000).collect();
        if chars.next().is_some() {
            return Ok(json!({"__mcp_content":[
                {"type":"text","text":truncated},
                {"type":"text","text":"[truncated at 100000 characters]"}
            ]}));
        }
        return Ok(json!({"__mcp_content":[{"type":"text","text":text}]}));
    }
    // Binary payloads are intentionally not inlined: a 10 MiB attachment
    // becomes >13 MiB of base64 and would blow up the tool response.
    Ok(json!({"attachment":meta}))
}

async fn transition_issue(app: &App, args: Value) -> Result<Value> {
    let args: TransitionArgs = parse_args("transition_issue", args)?;
    ensure_positive("issue_id", args.issue_id)?;
    ensure_positive("status_id", args.status_id)?;
    let notes = match &args.notes {
        Some(notes) => Some(validate_non_empty("notes", notes)?),
        None => None,
    };
    let private_notes = args.private_notes.unwrap_or(false);
    if private_notes && notes.is_none() {
        return Err(Error::validation("private_notes requires notes"));
    }
    let before = unwrap_issue(
        app.client
            .get_issue(args.issue_id, &["watchers".to_string()])
            .await?,
    );
    app.client
        .transition_issue(
            args.issue_id,
            args.status_id,
            notes.as_deref(),
            private_notes,
        )
        .await?;
    let mut fields = vec![("status_id", json!(args.status_id))];
    if let Some(notes) = &notes {
        fields.push(("notes", json!(notes)));
    }
    if args.private_notes.is_some() {
        fields.push(("private_notes", json!(private_notes)));
    }
    let mut warnings = Vec::new();
    let after = match app
        .client
        .get_issue(args.issue_id, &["watchers".to_string()])
        .await
    {
        Ok(value) => Some(unwrap_issue(value)),
        Err(error) => {
            warnings.push(format!(
                "write succeeded but the issue could not be re-read: {error}"
            ));
            None
        }
    };
    Ok(short_issue_result(
        args.issue_id,
        &before,
        after.as_ref(),
        &fields,
        warnings,
    ))
}

async fn find_issues(app: &App, args: Value) -> Result<Value> {
    let args: FindIssuesArgs = parse_args("find_issues", args)?;
    let query = build_issue_query(&args)?;
    let mut response = app.client.find_issues(&query).await?;
    if let Some(ids) = &args.issue_ids {
        let found: BTreeSet<u64> = response
            .get("issues")
            .and_then(Value::as_array)
            .map(|issues| {
                issues
                    .iter()
                    .filter_map(|i| i.get("id").and_then(Value::as_u64))
                    .collect()
            })
            .unwrap_or_default();
        let missing: Vec<u64> = ids
            .iter()
            .copied()
            .filter(|id| !found.contains(id))
            .collect();
        response["missing_ids"] = json!(missing);
    }
    if let Some(fields) = &args.fields {
        let unknown = project_issue_fields(&mut response, fields)?;
        if !unknown.is_empty() {
            response["warnings"] =
                json!([format!("unknown fields ignored: {}", unknown.join(", "))]);
        }
    }
    Ok(response)
}

async fn search(app: &App, args: Value) -> Result<Value> {
    let args: SearchArgs = parse_args("search", args)?;
    let query = build_search_query(&args)?;
    let mut response = app.client.search(&query).await?;
    sanitize_search_urls(&mut response, app.client.base_url());
    Ok(response)
}

async fn add_attachment(app: &App, args: Value) -> Result<Value> {
    let args: AddAttachmentArgs = parse_args("add_attachment", args)?;
    ensure_positive("issue_id", args.issue_id)?;
    let filename = validate_filename(&args.filename)?;
    let content_type = match args.content_type.as_deref() {
        Some(value) if !value.trim().is_empty() => Some(validate_content_type(value)?),
        _ => None,
    };
    let description = args
        .description
        .as_deref()
        .map(str::trim)
        .filter(|value| !value.is_empty());

    let data = decode_attachment(&args.data_base64)?;
    let token = app.client.upload(&data, &filename).await?;
    app.client
        .attach(
            args.issue_id,
            &token,
            &filename,
            content_type.as_deref(),
            description,
        )
        .await?;
    refetch_issue(app, args.issue_id, "add_attachment").await
}

async fn get_project_versions(app: &App, args: Value) -> Result<Value> {
    let args: ProjectVersionArgs = parse_args("get_project_versions", args)?;
    ensure_positive("project_id", args.project_id)?;
    let status = match args.status.as_deref() {
        None => None,
        Some(value) => {
            let value = value.trim().to_ascii_lowercase();
            if !matches!(value.as_str(), "open" | "locked" | "closed") {
                return Err(Error::validation(
                    "status must be one of open, locked or closed",
                ));
            }
            Some(value)
        }
    };
    let mut response = app
        .client
        .get_project_versions(args.project_id, status.as_deref())
        .await?;
    if let Some(status) = &status
        && let Some(versions) = response.get_mut("versions").and_then(Value::as_array_mut)
    {
        versions.retain(|version| {
            version
                .get("status")
                .and_then(Value::as_str)
                .is_some_and(|value| value.eq_ignore_ascii_case(status))
        });
        response["total_count"] = json!(versions.len());
    }
    Ok(response)
}

async fn get_project_categories(app: &App, args: Value) -> Result<Value> {
    let args: ProjectArgs = parse_args("get_project_categories", args)?;
    ensure_positive("project_id", args.project_id)?;
    app.client.get_project_categories(args.project_id).await
}

async fn get_metadata(app: &App, args: Value) -> Result<Value> {
    let _: EmptyArgs = parse_args("get_metadata", args)?;

    let (projects, trackers, statuses, users, priorities, activities) = tokio::join!(
        app.client.list_projects(MAX_PAGE_SIZE, 0),
        app.client.get_trackers(),
        app.client.get_issue_statuses(),
        app.client.get_users(MAX_PAGE_SIZE, 0),
        app.client.get_priorities(),
        app.client.get_time_entry_activities(),
    );

    // Fundamental reference data: fail loudly if unavailable.
    let projects = projects?;
    let trackers = trackers?;
    let statuses = statuses?;

    let mut warnings = Vec::new();

    let users = match users {
        Ok(value) => {
            warn_if_truncated(&value, "users", None, &mut warnings);
            array_field(value, "users")
        }
        Err(error) => {
            warnings.push(format!("users unavailable: {error}"));
            json!([])
        }
    };

    let priorities = match priorities {
        Ok(value) => array_field(value, "issue_priorities"),
        Err(error) => {
            warnings.push(format!("priorities unavailable: {error}"));
            json!([])
        }
    };

    let activities = match activities {
        Ok(value) => array_field(value, "time_entry_activities"),
        Err(error) => {
            warnings.push(format!("time entry activities unavailable: {error}"));
            json!([])
        }
    };

    warn_if_truncated(
        &projects,
        "projects",
        Some("use list_projects with offset for the rest"),
        &mut warnings,
    );

    Ok(json!({
        "projects": array_field(projects, "projects"),
        "trackers": array_field(trackers, "trackers"),
        "statuses": array_field(statuses, "issue_statuses"),
        "users": users,
        "priorities": priorities,
        "time_entry_activities": activities,
        "warnings": warnings,
    }))
}

fn requested_update_fields(args: &UpdateIssueArgs) -> Vec<(&'static str, Value)> {
    let mut v = Vec::new();
    if let Some(x) = &args.subject {
        v.push(("subject", json!(x)));
    }
    if let Some(x) = &args.description {
        v.push(("description", json!(x)));
    }
    if let Some(x) = args.tracker_id {
        v.push(("tracker_id", json!(x)));
    }
    if let Some(x) = args.status_id {
        v.push(("status_id", json!(x)));
    }
    if let Some(x) = args.priority_id {
        v.push(("priority_id", json!(x)));
    }
    if let Some(x) = args.assigned_to_id {
        v.push(("assigned_to_id", json!(x)));
    }
    if let Some(x) = &args.start_date {
        v.push(("start_date", json!(x)));
    }
    if let Some(x) = &args.due_date {
        v.push(("due_date", json!(x)));
    }
    if let Some(x) = args.parent_issue_id {
        v.push(("parent_issue_id", json!(x)));
    }
    if let Some(x) = args.fixed_version_id {
        v.push(("fixed_version_id", json!(x)));
    }
    if let Some(x) = args.category_id {
        v.push(("category_id", json!(x)));
    }
    if let Some(x) = args.estimated_hours {
        v.push(("estimated_hours", json!(x)));
    }
    if let Some(x) = args.done_ratio {
        v.push(("done_ratio", json!(x)));
    }
    if let Some(x) = &args.custom_fields {
        v.push(("custom_fields", json!(x)));
    }
    if let Some(x) = &args.watcher_user_ids {
        v.push(("watcher_user_ids", json!(x)));
    }
    if let Some(x) = args.is_private {
        v.push(("is_private", json!(x)));
    }
    if let Some(x) = &args.notes {
        v.push(("notes", json!(x)));
    }
    if let Some(x) = args.private_notes {
        v.push(("private_notes", json!(x)));
    }
    v
}

fn issue_field_value(issue: &Value, field: &str) -> Value {
    let nested = match field {
        "tracker_id" => Some("tracker"),
        "status_id" => Some("status"),
        "priority_id" => Some("priority"),
        "assigned_to_id" => Some("assigned_to"),
        "parent_issue_id" => Some("parent"),
        "fixed_version_id" => Some("fixed_version"),
        "category_id" => Some("category"),
        _ => None,
    };
    if let Some(key) = nested {
        return issue
            .pointer(&format!("/{key}/id"))
            .cloned()
            .unwrap_or(Value::Null);
    }
    if field == "watcher_user_ids" {
        return Value::Array(
            issue
                .get("watchers")
                .and_then(Value::as_array)
                .map(|a| {
                    a.iter()
                        .filter_map(|w| w.pointer("/id").and_then(Value::as_u64))
                        .map(|id| json!(id))
                        .collect()
                })
                .unwrap_or_default(),
        );
    }
    issue.get(field).cloned().unwrap_or(Value::Null)
}

fn comparable(field: &str, value: &Value) -> Value {
    if field.ends_with("_date") && value == &json!("") {
        return Value::Null;
    }
    if field == "description" {
        if let Some(text) = value.as_str() {
            return json!(text.replace("\r\n", "\n").replace('\r', "\n"));
        }
        if value.is_null() {
            return json!("");
        }
    }
    value.clone()
}

fn short_issue_result(
    id: u64,
    before: &Value,
    after: Option<&Value>,
    fields: &[(&str, Value)],
    mut warnings: Vec<String>,
) -> Value {
    let mut changes = Map::new();
    for (field, requested) in fields {
        let before_value = issue_field_value(before, field);
        let after_value = if matches!(*field, "notes" | "private_notes") {
            requested.clone()
        } else {
            after
                .map(|a| issue_field_value(a, field))
                .unwrap_or(Value::Null)
        };
        if *field == "description" {
            changes.insert(field.to_string(), json!({"changed": true}));
            if let Some(issue) = after
                && comparable(field, requested)
                    != comparable(field, &issue_field_value(issue, field))
            {
                warnings.push("description: requested change was not applied".to_string());
            }
            continue;
        }
        if !matches!(*field, "notes" | "private_notes") && after.is_some() {
            let ok = match *field {
                "custom_fields" | "watcher_user_ids" => true,
                _ => comparable(field, requested) == comparable(field, &after_value),
            };
            if !ok {
                warnings.push(format!(
                    "{}: requested {}, but Redmine returned {}",
                    field, requested, after_value
                ));
            }
        }
        changes.insert(
            field.to_string(),
            json!({"before":before_value,"after":after_value}),
        );
    }
    let source = after.unwrap_or(before);
    json!({"id":id,"subject":source.get("subject").cloned().unwrap_or(Value::Null),"updated_on":source.get("updated_on").cloned().unwrap_or(Value::Null),"changes":changes,"warnings":warnings})
}

async fn refetch_issue(app: &App, issue_id: u64, action: &str) -> Result<Value> {
    match app.client.get_issue(issue_id, &[]).await {
        Ok(value) => Ok(unwrap_issue(value)),
        Err(error) => Ok(json!({
            "id": issue_id,
            "succeeded": true,
            "warning": format!("{action} succeeded but the issue could not be re-read: {error}"),
        })),
    }
}

// --- Argument types -----------------------------------------------------

#[derive(Debug, Deserialize)]
#[serde(deny_unknown_fields)]
struct EmptyArgs {}

#[derive(Debug, Deserialize)]
#[serde(deny_unknown_fields)]
struct PageArgs {
    limit: Option<u32>,
    offset: Option<u32>,
}

#[derive(Debug, Deserialize)]
#[serde(deny_unknown_fields)]
struct ProjectArgs {
    project_id: u64,
}

#[derive(Debug, Deserialize)]
#[serde(deny_unknown_fields)]
struct ProjectVersionArgs {
    project_id: u64,
    status: Option<String>,
}

#[derive(Debug, Deserialize)]
#[serde(deny_unknown_fields)]
struct ReadIssueArgs {
    issue_id: u64,
    include: Option<Vec<String>>,
    notes_only: Option<bool>,
}

#[derive(Debug, Deserialize)]
#[serde(deny_unknown_fields)]
struct CreateIssueArgs {
    project_id: Option<u64>,
    subject: String,
    description: Option<String>,
    tracker_id: Option<u64>,
    status_id: Option<u64>,
    priority_id: Option<u64>,
    assigned_to_id: Option<u64>,
    start_date: Option<String>,
    due_date: Option<String>,
    parent_issue_id: Option<u64>,
    fixed_version_id: Option<u64>,
    category_id: Option<u64>,
    estimated_hours: Option<f64>,
    done_ratio: Option<u32>,
    custom_fields: Option<Vec<CustomFieldArg>>,
    watcher_user_ids: Option<Vec<u64>>,
    is_private: Option<bool>,
}

#[derive(Debug, Deserialize)]
#[serde(deny_unknown_fields)]
struct UpdateIssueArgs {
    issue_id: u64,
    subject: Option<String>,
    description: Option<String>,
    tracker_id: Option<u64>,
    status_id: Option<u64>,
    priority_id: Option<u64>,
    assigned_to_id: Option<u64>,
    start_date: Option<String>,
    due_date: Option<String>,
    parent_issue_id: Option<u64>,
    fixed_version_id: Option<u64>,
    category_id: Option<u64>,
    estimated_hours: Option<f64>,
    done_ratio: Option<u32>,
    custom_fields: Option<Vec<CustomFieldArg>>,
    watcher_user_ids: Option<Vec<u64>>,
    is_private: Option<bool>,
    notes: Option<String>,
    private_notes: Option<bool>,
}

#[derive(Debug, Deserialize)]
#[serde(deny_unknown_fields)]
struct AddNoteArgs {
    issue_id: u64,
    notes: String,
    private_notes: Option<bool>,
}

#[derive(Debug, Deserialize)]
#[serde(deny_unknown_fields)]
struct UpdateNoteArgs {
    journal_id: u64,
    notes: String,
}

#[derive(Debug, Deserialize)]
#[serde(deny_unknown_fields)]
struct DeleteNoteArgs {
    journal_id: u64,
}

#[derive(Debug, Deserialize)]
#[serde(deny_unknown_fields)]
struct BulkUpdateArgs {
    updates: Vec<UpdateIssueArgs>,
}

#[derive(Debug, Deserialize)]
#[serde(deny_unknown_fields)]
struct GetAttachmentArgs {
    attachment_id: u64,
}

#[derive(Debug, Deserialize)]
#[serde(deny_unknown_fields)]
struct TransitionArgs {
    issue_id: u64,
    status_id: u64,
    notes: Option<String>,
    private_notes: Option<bool>,
}

#[derive(Debug, Deserialize)]
#[serde(deny_unknown_fields)]
struct ListTimeEntriesArgs {
    issue_id: Option<u64>,
    from: Option<String>,
    to: Option<String>,
    user_id: Option<u64>,
    project_id: Option<u64>,
    activity_id: Option<u64>,
    limit: Option<u32>,
    offset: Option<u32>,
}

#[derive(Debug, Deserialize)]
#[serde(deny_unknown_fields)]
struct TimeSummaryArgs {
    from: String,
    to: String,
    group_by: Option<String>,
    user_id: Option<u64>,
    project_id: Option<u64>,
    activity_id: Option<u64>,
}

#[derive(Debug, Deserialize)]
#[serde(deny_unknown_fields)]
struct LogTimeArgs {
    issue_id: u64,
    hours: f64,
    activity_id: u64,
    spent_on: Option<String>,
    comments: Option<String>,
}

#[derive(Debug, Deserialize)]
#[serde(deny_unknown_fields)]
struct UpdateTimeEntryArgs {
    time_entry_id: u64,
    issue_id: Option<u64>,
    hours: Option<f64>,
    activity_id: Option<u64>,
    spent_on: Option<String>,
    comments: Option<String>,
}

#[derive(Debug, Deserialize)]
#[serde(deny_unknown_fields)]
struct DeleteTimeEntryArgs {
    time_entry_id: u64,
}

#[derive(Debug, Deserialize)]
#[serde(deny_unknown_fields)]
struct AddIssueRelationArgs {
    issue_id: u64,
    issue_to_id: u64,
    relation_type: String,
    delay: Option<u32>,
}

#[derive(Debug, Deserialize)]
#[serde(deny_unknown_fields)]
struct DeleteIssueRelationArgs {
    relation_id: u64,
}

#[derive(Debug, Deserialize)]
#[serde(deny_unknown_fields)]
struct ProjectMembersArgs {
    project_id: u64,
    limit: Option<u32>,
    offset: Option<u32>,
}

#[derive(Debug, Deserialize)]
#[serde(deny_unknown_fields)]
struct FindIssuesArgs {
    project_id: Option<u64>,
    tracker_id: Option<u64>,
    status_id: Option<StatusFilter>,
    status_ids: Option<Vec<StatusFilter>>,
    issue_ids: Option<Vec<u64>>,
    fixed_version_id: Option<u64>,
    parent_id: Option<u64>,
    due_from: Option<String>,
    due_to: Option<String>,
    updated_to: Option<String>,
    fields: Option<Vec<String>>,
    assigned_to_id: Option<AssigneeFilter>,
    author_id: Option<u64>,
    subject: Option<String>,
    subject_contains: Option<String>,
    updated_since: Option<String>,
    sort: Option<String>,
    limit: Option<u32>,
    offset: Option<u32>,
}

#[derive(Debug, Deserialize)]
#[serde(deny_unknown_fields)]
struct SearchArgs {
    query: String,
    scope: Option<String>,
    all_words: Option<bool>,
    titles_only: Option<bool>,
    issues: Option<bool>,
    news: Option<bool>,
    documents: Option<bool>,
    changesets: Option<bool>,
    wiki_pages: Option<bool>,
    messages: Option<bool>,
    projects: Option<bool>,
    open_issues: Option<bool>,
    attachments: Option<String>,
    limit: Option<u32>,
    offset: Option<u32>,
}

#[derive(Debug, Deserialize)]
#[serde(untagged)]
enum StatusFilter {
    Id(u64),
    Keyword(String),
}

#[derive(Debug, Deserialize)]
#[serde(untagged)]
enum AssigneeFilter {
    Id(u64),
    Keyword(String),
}

#[derive(Debug, Deserialize)]
#[serde(deny_unknown_fields)]
struct AddAttachmentArgs {
    issue_id: u64,
    filename: String,
    data_base64: String,
    content_type: Option<String>,
    description: Option<String>,
}

#[derive(Debug, Deserialize, Serialize)]
#[serde(deny_unknown_fields)]
struct CustomFieldArg {
    id: u64,
    value: Value,
}

fn parse_args<T: DeserializeOwned>(tool: &str, args: Value) -> Result<T> {
    serde_json::from_value(args).map_err(|error| {
        Error::validation(format!(
            "invalid arguments for {tool}: {error}. Check the tool inputSchema."
        ))
    })
}

// --- Payload builders ---------------------------------------------------

fn build_create_issue(args: CreateIssueArgs, default_project_id: Option<u64>) -> Result<Value> {
    let project_id = args.project_id.or(default_project_id).ok_or_else(|| {
        Error::validation("project_id is required when REDMINE_DEFAULT_PROJECT_ID is not set")
    })?;
    ensure_positive("project_id", project_id)?;
    let subject = validate_subject(&args.subject)?;

    let mut issue = Map::new();
    issue.insert("project_id".to_string(), json!(project_id));
    issue.insert("subject".to_string(), json!(subject));

    if let Some(description) = args.description {
        issue.insert("description".to_string(), json!(description));
    }
    insert_id(&mut issue, "tracker_id", args.tracker_id)?;
    insert_id(&mut issue, "status_id", args.status_id)?;
    insert_id(&mut issue, "priority_id", args.priority_id)?;
    insert_id(&mut issue, "assigned_to_id", args.assigned_to_id)?;
    insert_id(&mut issue, "parent_issue_id", args.parent_issue_id)?;
    insert_id(&mut issue, "fixed_version_id", args.fixed_version_id)?;
    insert_id(&mut issue, "category_id", args.category_id)?;

    if let Some(date) = args.start_date {
        validate_date("start_date", &date)?;
        issue.insert("start_date".to_string(), json!(date));
    }
    if let Some(date) = args.due_date {
        validate_date("due_date", &date)?;
        issue.insert("due_date".to_string(), json!(date));
    }
    if let Some(hours) = args.estimated_hours {
        issue.insert("estimated_hours".to_string(), estimated_hours_value(hours)?);
    }
    if let Some(ratio) = args.done_ratio {
        validate_done_ratio(ratio)?;
        issue.insert("done_ratio".to_string(), json!(ratio));
    }
    if let Some(fields) = &args.custom_fields {
        validate_custom_fields(fields)?;
        issue.insert("custom_fields".to_string(), serde_json::to_value(fields)?);
    }
    if let Some(ids) = &args.watcher_user_ids {
        validate_watchers(ids)?;
        issue.insert("watcher_user_ids".to_string(), json!(dedup_ids(ids)));
    }
    if let Some(private) = args.is_private {
        issue.insert("is_private".to_string(), json!(private));
    }

    Ok(Value::Object(issue))
}

fn build_update_issue(args: &UpdateIssueArgs) -> Result<Value> {
    let mut issue = Map::new();

    if let Some(subject) = &args.subject {
        issue.insert("subject".to_string(), json!(validate_subject(subject)?));
    }
    if let Some(description) = &args.description {
        // An empty string is how Redmine clears a description.
        issue.insert("description".to_string(), json!(description));
    }
    insert_id(&mut issue, "tracker_id", args.tracker_id)?;
    insert_id(&mut issue, "status_id", args.status_id)?;
    insert_id(&mut issue, "priority_id", args.priority_id)?;
    insert_id(&mut issue, "assigned_to_id", args.assigned_to_id)?;
    insert_id(&mut issue, "parent_issue_id", args.parent_issue_id)?;
    insert_id(&mut issue, "fixed_version_id", args.fixed_version_id)?;
    insert_id(&mut issue, "category_id", args.category_id)?;

    if let Some(date) = &args.start_date {
        validate_date_or_empty("start_date", date)?;
        issue.insert("start_date".to_string(), json!(date));
    }
    if let Some(date) = &args.due_date {
        validate_date_or_empty("due_date", date)?;
        issue.insert("due_date".to_string(), json!(date));
    }
    if let Some(hours) = args.estimated_hours {
        issue.insert("estimated_hours".to_string(), estimated_hours_value(hours)?);
    }
    if let Some(ratio) = args.done_ratio {
        validate_done_ratio(ratio)?;
        issue.insert("done_ratio".to_string(), json!(ratio));
    }
    if let Some(fields) = &args.custom_fields {
        validate_custom_fields(fields)?;
        issue.insert("custom_fields".to_string(), serde_json::to_value(fields)?);
    }
    if let Some(ids) = &args.watcher_user_ids {
        validate_watchers(ids)?;
        issue.insert("watcher_user_ids".to_string(), json!(dedup_ids(ids)));
    }
    if let Some(private) = args.is_private {
        issue.insert("is_private".to_string(), json!(private));
    }

    match &args.notes {
        Some(notes) => {
            let notes = validate_non_empty("notes", notes)?;
            issue.insert("notes".to_string(), json!(notes));
            if args.private_notes.unwrap_or(false) {
                issue.insert("private_notes".to_string(), json!(true));
            }
        }
        None if args.private_notes.is_some() => {
            return Err(Error::validation("private_notes requires notes"));
        }
        None => {}
    }

    if issue.is_empty() {
        return Err(Error::validation(
            "nothing to update: provide at least one field or notes",
        ));
    }

    Ok(Value::Object(issue))
}

fn build_time_entry(args: &LogTimeArgs) -> Result<Value> {
    ensure_positive("issue_id", args.issue_id)?;
    ensure_positive("activity_id", args.activity_id)?;
    let hours = time_entry_hours(args.hours)?;

    let mut entry = Map::new();
    entry.insert("issue_id".to_string(), json!(args.issue_id));
    entry.insert("hours".to_string(), hours);
    entry.insert("activity_id".to_string(), json!(args.activity_id));

    if let Some(date) = &args.spent_on {
        validate_date("spent_on", date)?;
        entry.insert("spent_on".to_string(), json!(date));
    }

    if let Some(comments) = &args.comments {
        let comments = comments.trim();
        if !comments.is_empty() {
            entry.insert("comments".to_string(), json!(comments));
        }
    }

    Ok(Value::Object(entry))
}

fn build_time_entry_update(args: &UpdateTimeEntryArgs) -> Result<Value> {
    let mut entry = Map::new();

    if let Some(issue_id) = args.issue_id {
        ensure_positive("issue_id", issue_id)?;
        entry.insert("issue_id".to_string(), json!(issue_id));
    }
    if let Some(hours) = args.hours {
        entry.insert("hours".to_string(), time_entry_hours(hours)?);
    }
    if let Some(activity_id) = args.activity_id {
        ensure_positive("activity_id", activity_id)?;
        entry.insert("activity_id".to_string(), json!(activity_id));
    }
    if let Some(date) = &args.spent_on {
        validate_date("spent_on", date)?;
        entry.insert("spent_on".to_string(), json!(date));
    }
    if let Some(comments) = &args.comments {
        entry.insert("comments".to_string(), json!(comments.trim()));
    }

    if entry.is_empty() {
        return Err(Error::validation(
            "nothing to update: provide at least one of hours, activity_id, spent_on or comments",
        ));
    }

    Ok(Value::Object(entry))
}

fn build_issue_relation(args: &AddIssueRelationArgs) -> Result<Value> {
    ensure_positive("issue_id", args.issue_id)?;
    ensure_positive("issue_to_id", args.issue_to_id)?;
    if args.issue_id == args.issue_to_id {
        return Err(Error::validation(
            "issue_to_id must be different from issue_id",
        ));
    }
    let relation_type = validate_relation_type(&args.relation_type)?;
    if args.delay.is_some() && !matches!(relation_type.as_str(), "precedes" | "follows") {
        return Err(Error::validation(
            "delay is only valid for precedes or follows relations",
        ));
    }

    let mut relation = Map::new();
    relation.insert("issue_to_id".to_string(), json!(args.issue_to_id));
    relation.insert("relation_type".to_string(), json!(relation_type));
    if let Some(delay) = args.delay {
        relation.insert("delay".to_string(), json!(delay));
    }
    Ok(Value::Object(relation))
}

fn build_time_entry_query(args: &ListTimeEntriesArgs) -> Result<Vec<(String, String)>> {
    let mut query = Vec::new();
    if let Some(issue_id) = args.issue_id {
        ensure_positive("issue_id", issue_id)?;
        query.push(("issue_id".to_string(), issue_id.to_string()));
    }
    push_time_id_filters(&mut query, args.user_id, args.project_id, args.activity_id)?;
    query.push(("limit".to_string(), validate_limit(args.limit)?.to_string()));
    query.push(("offset".to_string(), args.offset.unwrap_or(0).to_string()));
    Ok(query)
}

fn validate_time_range(from: Option<&str>, to: Option<&str>) -> Result<()> {
    if let Some(date) = from {
        validate_date("from", date)?;
    }
    if let Some(date) = to {
        validate_date("to", date)?;
    }
    if let (Some(from), Some(to)) = (from, to)
        && from > to
    {
        return Err(Error::validation("from must be on or before to"));
    }
    Ok(())
}

fn push_time_id_filters(
    query: &mut Vec<(String, String)>,
    user_id: Option<u64>,
    project_id: Option<u64>,
    activity_id: Option<u64>,
) -> Result<()> {
    if let Some(user_id) = user_id {
        ensure_positive("user_id", user_id)?;
        query.push(("user_id".to_string(), user_id.to_string()));
    }
    if let Some(project_id) = project_id {
        ensure_positive("project_id", project_id)?;
        query.push(("project_id".to_string(), project_id.to_string()));
    }
    if let Some(activity_id) = activity_id {
        ensure_positive("activity_id", activity_id)?;
        query.push(("activity_id".to_string(), activity_id.to_string()));
    }
    Ok(())
}

fn entry_in_time_range(entry: &Value, from: Option<&str>, to: Option<&str>) -> bool {
    let spent_on = entry.get("spent_on").and_then(Value::as_str).unwrap_or("");
    from.is_none_or(|from| spent_on >= from) && to.is_none_or(|to| spent_on <= to)
}

fn validate_group_by(value: &str) -> Result<String> {
    match value.trim().to_ascii_lowercase().as_str() {
        "day" | "issue" | "user" | "activity" => Ok(value.trim().to_ascii_lowercase()),
        other => Err(Error::validation(format!(
            "group_by must be day, issue, user or activity (got {other:?})"
        ))),
    }
}

async fn fetch_issue_subjects(app: &App, ids: &[u64]) -> BTreeMap<u64, String> {
    let mut unique: BTreeSet<u64> = ids.iter().copied().collect();
    let mut out = BTreeMap::new();
    while !unique.is_empty() {
        let chunk: Vec<u64> = unique.iter().copied().take(100).collect();
        for id in &chunk {
            unique.remove(id);
        }
        let query = vec![
            (
                "issue_id".to_string(),
                chunk
                    .iter()
                    .map(u64::to_string)
                    .collect::<Vec<_>>()
                    .join(","),
            ),
            ("status_id".to_string(), "*".to_string()),
            ("limit".to_string(), "100".to_string()),
        ];
        if let Ok(response) = app.client.find_issues(&query).await
            && let Some(issues) = response.get("issues").and_then(Value::as_array)
        {
            for issue in issues {
                if let (Some(id), Some(subject)) = (
                    issue.get("id").and_then(Value::as_u64),
                    issue.get("subject").and_then(Value::as_str),
                ) {
                    out.insert(id, subject.to_string());
                }
            }
        }
    }
    out
}

async fn enrich_issue_subjects(app: &App, response: &mut Value) {
    let Some(rows) = response
        .get_mut("time_entries")
        .and_then(Value::as_array_mut)
    else {
        return;
    };
    let ids: Vec<u64> = rows
        .iter()
        .filter_map(|r| r.get("issue_id").and_then(Value::as_u64))
        .collect();
    let subjects = fetch_issue_subjects(app, &ids).await;
    for row in rows {
        if let Some(id) = row.get("issue_id").and_then(Value::as_u64)
            && let Some(object) = row.as_object_mut()
        {
            object.insert(
                "issue_subject".to_string(),
                subjects.get(&id).map(|s| json!(s)).unwrap_or(Value::Null),
            );
        }
    }
}

fn compact_time_entry_rows(
    entries: &[Value],
    total_count: usize,
    offset: usize,
    limit: usize,
) -> Value {
    let compact: Vec<Value> = entries.iter().map(compact_time_entry).collect();
    json!({
        "time_entries": compact,
        "total_count": total_count,
        "offset": offset,
        "limit": limit,
    })
}

fn compact_time_entry(entry: &Value) -> Value {
    let activity = entry
        .get("activity")
        .map(|activity| {
            json!({
                "id": activity.get("id"),
                "name": activity.get("name"),
            })
        })
        .unwrap_or(Value::Null);
    json!({
        "id": entry.get("id").cloned().unwrap_or(Value::Null),
        "issue_id": entry.pointer("/issue/id").cloned().unwrap_or(Value::Null),
        "spent_on": entry.get("spent_on").cloned().unwrap_or(Value::Null),
        "hours": entry.get("hours").cloned().unwrap_or(Value::Null),
        "activity": activity,
        "comments": entry.get("comments").cloned().unwrap_or(Value::Null),
    })
}

fn compact_time_entries(value: Value) -> Value {
    let entries = value
        .get("time_entries")
        .and_then(Value::as_array)
        .cloned()
        .unwrap_or_default();
    let total = value
        .get("total_count")
        .and_then(Value::as_u64)
        .unwrap_or(entries.len() as u64) as usize;
    let offset = value.get("offset").and_then(Value::as_u64).unwrap_or(0) as usize;
    let limit = value
        .get("limit")
        .and_then(Value::as_u64)
        .unwrap_or(entries.len() as u64) as usize;
    compact_time_entry_rows(&entries, total, offset, limit)
}

async fn fetch_all_time_entries(
    app: &App,
    base: &[(String, String)],
    from: Option<&str>,
    to: Option<&str>,
) -> Result<Vec<Value>> {
    let mut entries = Vec::new();
    let mut fetched = 0usize;
    let mut offset = 0u32;
    loop {
        let mut query = base.to_vec();
        query.push(("limit".to_string(), SUMMARY_PAGE_SIZE.to_string()));
        query.push(("offset".to_string(), offset.to_string()));
        let page = app.client.list_time_entries(&query).await?;
        let page_entries = page
            .get("time_entries")
            .and_then(Value::as_array)
            .cloned()
            .unwrap_or_default();
        let total = page.get("total_count").and_then(Value::as_u64);
        if let Some(total) = total
            && total > MAX_SUMMARY_ENTRIES as u64
        {
            return Err(Error::validation(format!(
                "time query would scan {total} entries; narrow the filters (maximum {MAX_SUMMARY_ENTRIES})"
            )));
        }
        let page_len = page_entries.len();
        fetched += page_len;
        entries.extend(
            page_entries
                .into_iter()
                .filter(|entry| entry_in_time_range(entry, from, to)),
        );
        if fetched > MAX_SUMMARY_ENTRIES {
            return Err(Error::validation(format!(
                "time query would scan more than {MAX_SUMMARY_ENTRIES} entries; narrow the filters"
            )));
        }
        if page_len == 0 || total.is_none_or(|total| fetched as u64 >= total) {
            break;
        }
        offset += page_len as u32;
    }
    Ok(entries)
}

fn summarize_time_entries(
    from: &str,
    to: &str,
    group_by: &str,
    entries: &[Value],
    subjects: &BTreeMap<u64, String>,
) -> Result<Value> {
    let mut total = 0.0;
    let mut days: BTreeMap<String, (f64, u64)> = BTreeMap::new();
    let mut issues: BTreeMap<Option<u64>, (f64, u64)> = BTreeMap::new();
    let mut users: BTreeMap<Option<u64>, (String, f64, u64)> = BTreeMap::new();
    let mut activities: BTreeMap<Option<u64>, (String, f64, u64)> = BTreeMap::new();
    for entry in entries {
        let hours = entry.get("hours").and_then(Value::as_f64).unwrap_or(0.0);
        total += hours;
        match group_by {
            "day" => {
                let day = entry
                    .get("spent_on")
                    .and_then(Value::as_str)
                    .unwrap_or("")
                    .to_string();
                let s = days.entry(day).or_insert((0.0, 0));
                s.0 += hours;
                s.1 += 1;
            }
            "issue" => {
                let id = entry.pointer("/issue/id").and_then(Value::as_u64);
                let s = issues.entry(id).or_insert((0.0, 0));
                s.0 += hours;
                s.1 += 1;
            }
            "user" => {
                let id = entry.pointer("/user/id").and_then(Value::as_u64);
                let name = entry
                    .pointer("/user/name")
                    .and_then(Value::as_str)
                    .unwrap_or("")
                    .to_string();
                let s = users.entry(id).or_insert((name, 0.0, 0));
                s.1 += hours;
                s.2 += 1;
            }
            _ => {
                let id = entry.pointer("/activity/id").and_then(Value::as_u64);
                let name = entry
                    .pointer("/activity/name")
                    .and_then(Value::as_str)
                    .unwrap_or("")
                    .to_string();
                let s = activities.entry(id).or_insert((name, 0.0, 0));
                s.1 += hours;
                s.2 += 1;
            }
        }
    }
    let rows: Vec<Value> = match group_by {
        "day" => days.into_iter().map(|(d,(h,e))| json!({"spent_on":d,"hours":h,"entries":e})).collect(),
        "issue" => issues.into_iter().map(|(id,(h,e))| json!({"issue_id":id,"issue_subject":id.and_then(|i|subjects.get(&i)).cloned(),"hours":h,"entries":e})).collect(),
        "user" => users.into_iter().map(|(id,(n,h,e))| json!({"user_id":id,"user_name":n,"hours":h,"entries":e})).collect(),
        _ => activities.into_iter().map(|(id,(n,h,e))| json!({"activity_id":id,"activity_name":n,"hours":h,"entries":e})).collect(),
    };
    let total_hours = serde_json::Number::from_f64(total)
        .map(Value::Number)
        .unwrap_or_else(|| json!(0.0));
    Ok(
        json!({"from":from,"to":to,"group_by":group_by,"total_hours":total_hours,"total_entries":entries.len(),"rows":rows}),
    )
}

fn status_filter_value(status: &StatusFilter) -> Result<String> {
    match status {
        StatusFilter::Id(id) => {
            ensure_positive("status_id", *id)?;
            Ok(id.to_string())
        }
        StatusFilter::Keyword(keyword) => match keyword.to_ascii_lowercase().as_str() {
            "open" | "closed" | "*" => Ok(keyword.to_ascii_lowercase()),
            other => Err(Error::validation(format!(
                "status_id keyword must be open, closed or * (got {other:?})"
            ))),
        },
    }
}

const ISSUE_FIELDS: &[&str] = &[
    "id",
    "project",
    "tracker",
    "status",
    "priority",
    "author",
    "assigned_to",
    "subject",
    "description",
    "start_date",
    "due_date",
    "done_ratio",
    "estimated_hours",
    "spent_hours",
    "total_estimated_hours",
    "total_spent_hours",
    "created_on",
    "updated_on",
    "closed_on",
    "custom_fields",
    "attachments",
    "journals",
    "relations",
    "children",
    "changesets",
    "parent",
    "fixed_version",
    "category",
    "is_private",
    "watchers",
    "allowed_statuses",
];

fn project_issue_fields(response: &mut Value, fields: &[String]) -> Result<Vec<String>> {
    if fields.is_empty() || fields.len() > 100 || fields.iter().any(|f| f.trim().is_empty()) {
        return Err(Error::validation(
            "fields must contain 1 to 100 non-empty names",
        ));
    }
    let unknown: Vec<String> = fields
        .iter()
        .filter(|field| !ISSUE_FIELDS.contains(&field.as_str()))
        .cloned()
        .collect();
    let wanted: BTreeSet<&str> = fields.iter().map(String::as_str).collect();
    if let Some(issues) = response.get_mut("issues").and_then(Value::as_array_mut) {
        for issue in issues {
            if let Some(object) = issue.as_object_mut() {
                object.retain(|key, _| wanted.contains(key.as_str()));
            }
        }
    }
    Ok(unknown)
}

fn sanitize_issue_journals(issue: &mut Value, notes_only: bool) {
    let Some(journals) = issue.get_mut("journals").and_then(Value::as_array_mut) else {
        return;
    };
    if notes_only {
        journals.retain(|j| {
            j.get("notes")
                .and_then(Value::as_str)
                .is_some_and(|n| !n.trim().is_empty())
        });
        for journal in journals {
            if let Some(object) = journal.as_object_mut() {
                object.retain(|key, _| {
                    matches!(
                        key.as_str(),
                        "id" | "user" | "notes" | "created_on" | "private_notes"
                    )
                });
            }
        }
        return;
    }
    for journal in journals {
        let Some(details) = journal.get_mut("details").and_then(Value::as_array_mut) else {
            continue;
        };
        for detail in details {
            let Some(object) = detail.as_object_mut() else {
                continue;
            };
            if object.get("property").and_then(Value::as_str) == Some("attr")
                && object.get("name").and_then(Value::as_str) == Some("description")
            {
                object.remove("old_value");
                object.remove("new_value");
                object.insert("changed".to_string(), json!(true));
            }
        }
    }
}

fn build_issue_query(args: &FindIssuesArgs) -> Result<Vec<(String, String)>> {
    if args.subject.is_some() && args.subject_contains.is_some() {
        return Err(Error::validation(
            "use either subject (exact) or subject_contains (substring), not both",
        ));
    }
    if args.status_id.is_some() && args.status_ids.is_some() {
        return Err(Error::validation(
            "use either status_id or status_ids, not both",
        ));
    }
    let mut query = Vec::new();
    let mut has_status = false;
    if let Some(ids) = &args.issue_ids {
        if ids.is_empty() || ids.len() > 100 {
            return Err(Error::validation("issue_ids must contain 1 to 100 ids"));
        }
        for id in ids {
            ensure_positive("issue_ids[]", *id)?;
        }
        query.push((
            "issue_id".to_string(),
            ids.iter().map(u64::to_string).collect::<Vec<_>>().join(","),
        ));
    }
    for (name, value) in [
        ("project_id", args.project_id),
        ("tracker_id", args.tracker_id),
        ("fixed_version_id", args.fixed_version_id),
        ("parent_id", args.parent_id),
        ("author_id", args.author_id),
    ] {
        if let Some(id) = value {
            ensure_positive(name, id)?;
            query.push((name.to_string(), id.to_string()));
        }
    }
    if let Some(status) = &args.status_id {
        query.push(("status_id".to_string(), status_filter_value(status)?));
        has_status = true;
    }
    if let Some(statuses) = &args.status_ids {
        if statuses.is_empty() {
            return Err(Error::validation("status_ids must not be empty"));
        }
        if statuses.len() > 1
            && statuses
                .iter()
                .any(|status| matches!(status, StatusFilter::Keyword(_)))
        {
            return Err(Error::validation(
                "status_ids with multiple values must be numeric; open, closed and * cannot be combined",
            ));
        }
        // Redmine's list filter separator is `|`, not `,` (a comma returns HTTP 500).
        query.push((
            "status_id".to_string(),
            statuses
                .iter()
                .map(status_filter_value)
                .collect::<Result<Vec<_>>>()?
                .join("|"),
        ));
        has_status = true;
    }
    if args.issue_ids.is_some() && !has_status {
        query.push(("status_id".to_string(), "*".to_string()));
    }
    if let Some(assignee) = &args.assigned_to_id {
        let value = match assignee {
            AssigneeFilter::Id(id) => {
                ensure_positive("assigned_to_id", *id)?;
                id.to_string()
            }
            AssigneeFilter::Keyword(keyword) if keyword.eq_ignore_ascii_case("me") => {
                "me".to_string()
            }
            AssigneeFilter::Keyword(_) => {
                return Err(Error::validation(
                    "assigned_to_id keyword must be me or a numeric id",
                ));
            }
        };
        query.push(("assigned_to_id".to_string(), value));
    }
    if let Some(subject) = &args.subject {
        query.push((
            "subject".to_string(),
            validate_non_empty("subject", subject)?,
        ));
    }
    if let Some(subject) = &args.subject_contains {
        query.push((
            "subject".to_string(),
            format!("~{}", validate_non_empty("subject_contains", subject)?),
        ));
    }
    let due_range = date_range(
        "due_from",
        args.due_from.as_deref(),
        "due_to",
        args.due_to.as_deref(),
        true,
    )?;
    if let Some(value) = due_range {
        query.push(("due_date".to_string(), value));
    }
    let updated_range = date_range(
        "updated_since",
        args.updated_since.as_deref(),
        "updated_to",
        args.updated_to.as_deref(),
        false,
    )?;
    if let Some(value) = updated_range {
        query.push(("updated_on".to_string(), value));
    }
    if let Some(sort) = &args.sort {
        query.push(("sort".to_string(), validate_sort(sort)?));
    }
    let limit = match args.limit {
        Some(limit) => validate_limit(Some(limit))?,
        None if args.issue_ids.is_some() => args.issue_ids.as_ref().map_or(0, Vec::len) as u32,
        None => validate_limit(None)?,
    };
    query.push(("limit".to_string(), limit.to_string()));
    query.push(("offset".to_string(), args.offset.unwrap_or(0).to_string()));
    Ok(query)
}

fn date_range(
    name_from: &str,
    from: Option<&str>,
    name_to: &str,
    to: Option<&str>,
    shift_due: bool,
) -> Result<Option<String>> {
    if let Some(date) = from {
        validate_date(name_from, date)?;
    }
    if let Some(date) = to {
        validate_date(name_to, date)?;
    }
    if let (Some(f), Some(t)) = (from, to)
        && f > t
    {
        return Err(Error::validation(format!(
            "{name_from} must be on or before {name_to}"
        )));
    }
    let from = from.map(|date| {
        if shift_due {
            sub_one_day(date)
        } else {
            date.to_string()
        }
    });
    let to = to.map(|date| {
        if shift_due {
            sub_one_day(date)
        } else {
            date.to_string()
        }
    });
    Ok(match (from.as_deref(), to.as_deref()) {
        (Some(f), Some(t)) => Some(format!("><{f}|{t}")),
        (Some(f), None) => Some(format!(">={f}")),
        (None, Some(t)) => Some(format!("<={t}")),
        (None, None) => None,
    })
}

/// Redmine's `due_date` filter shifts its boundaries by one day on the
/// configured instance (the API converts the boundary to UTC before comparing).
/// Subtract one day from each supplied boundary; `updated_on` does not need it.
fn sub_one_day(date: &str) -> String {
    let (year, month, day) = parse_date(date);
    let mut days = days_from_civil(year, month, day) - 1;
    let (year, month, day) = civil_from_days(&mut days);
    format!("{year:04}-{month:02}-{day:02}")
}

fn parse_date(date: &str) -> (i64, u32, u32) {
    let mut parts = date.split('-');
    (
        parts.next().unwrap_or("0").parse().unwrap_or(0),
        parts.next().unwrap_or("1").parse().unwrap_or(1),
        parts.next().unwrap_or("1").parse().unwrap_or(1),
    )
}

fn days_from_civil(year: i64, month: u32, day: u32) -> i64 {
    let year = if month <= 2 { year - 1 } else { year };
    let era = if year >= 0 { year } else { year - 399 } / 400;
    let yoe = year - era * 400;
    let mp = if month > 2 { month - 3 } else { month + 9 } as i64;
    let doy = (153 * mp + 2) / 5 + day as i64 - 1;
    let doe = yoe * 365 + yoe / 4 - yoe / 100 + doy;
    era * 146097 + doe - 719468
}

fn civil_from_days(days: &mut i64) -> (i64, u32, u32) {
    let z = *days + 719468;
    let era = if z >= 0 { z } else { z - 146096 } / 146097;
    let doe = z - era * 146097;
    let yoe = (doe - doe / 1460 + doe / 36524 - doe / 146096) / 365;
    let year = yoe + era * 400;
    let doy = doe - (365 * yoe + yoe / 4 - yoe / 100);
    let mp = (5 * doy + 2) / 153;
    let day = doy - (153 * mp + 2) / 5 + 1;
    let month = if mp < 10 { mp + 3 } else { mp - 9 };
    (
        if month <= 2 { year + 1 } else { year },
        month as u32,
        day as u32,
    )
}

fn build_search_query(args: &SearchArgs) -> Result<Vec<(String, String)>> {
    let query = args.query.trim();
    if query.is_empty() {
        return Err(Error::validation("query must not be empty"));
    }
    if query.chars().count() > 500 {
        return Err(Error::validation("query must be at most 500 characters"));
    }

    let mut params = vec![("q".to_string(), query.to_string())];

    if let Some(scope) = &args.scope {
        let scope = match scope.to_ascii_lowercase().as_str() {
            "all" | "subprojects" | "bookmarks" => scope.to_ascii_lowercase(),
            // Redmine's wiki documents "my_project"; current controllers use
            // "my_projects". Accept both and send the current spelling.
            "my_project" | "my_projects" => "my_projects".to_string(),
            other => {
                return Err(Error::validation(format!(
                    "scope must be one of all, my_projects, subprojects or bookmarks (got {other:?})"
                )));
            }
        };
        params.push(("scope".to_string(), scope));
    }

    for (name, enabled) in [
        ("issues", args.issues),
        ("news", args.news),
        ("documents", args.documents),
        ("changesets", args.changesets),
        ("wiki_pages", args.wiki_pages),
        ("messages", args.messages),
        ("projects", args.projects),
    ] {
        if enabled == Some(true) {
            params.push((name.to_string(), "1".to_string()));
        }
    }

    match args.all_words {
        Some(true) => params.push(("all_words".to_string(), "1".to_string())),
        // Redmine's controller treats a present empty value as false.
        Some(false) => params.push(("all_words".to_string(), String::new())),
        None => {}
    }
    if args.titles_only == Some(true) {
        params.push(("titles_only".to_string(), "1".to_string()));
    }
    if args.open_issues == Some(true) {
        params.push(("open_issues".to_string(), "1".to_string()));
    }
    if let Some(attachments) = &args.attachments {
        let attachments = attachments.to_ascii_lowercase();
        if !matches!(attachments.as_str(), "0" | "1" | "only") {
            return Err(Error::validation("attachments must be 0, 1 or only"));
        }
        params.push(("attachments".to_string(), attachments));
    }

    params.push(("limit".to_string(), validate_limit(args.limit)?.to_string()));
    params.push(("offset".to_string(), args.offset.unwrap_or(0).to_string()));
    Ok(params)
}

/// Keeps only search-result URLs that point at the configured Redmine origin.
/// Redmine normally returns absolute same-origin links; anything else becomes
/// `null` so a compromised or misconfigured server cannot hand the model an
/// arbitrary external URL.
fn sanitize_search_urls(value: &mut Value, base_url: &str) {
    let Ok(base) = Url::parse(base_url) else {
        return;
    };
    let Some(results) = value.get_mut("results").and_then(Value::as_array_mut) else {
        return;
    };

    for result in results {
        let Some(result) = result.as_object_mut() else {
            continue;
        };
        let Some(raw) = result.get("url").and_then(Value::as_str) else {
            continue;
        };
        let safe = Url::parse(raw).is_ok_and(|candidate| {
            candidate.scheme() == base.scheme()
                && candidate.host_str() == base.host_str()
                && candidate.port_or_known_default() == base.port_or_known_default()
                && candidate.path().starts_with(base.path())
                && candidate.username().is_empty()
                && candidate.password().is_none()
        });
        if !safe {
            result.insert("url".to_string(), Value::Null);
        }
    }
}

fn insert_id(issue: &mut Map<String, Value>, name: &str, value: Option<u64>) -> Result<()> {
    if let Some(id) = value {
        ensure_positive(name, id)?;
        issue.insert(name.to_string(), json!(id));
    }
    Ok(())
}

fn unwrap_issue(value: Value) -> Value {
    match value {
        Value::Object(mut map) => match map.remove("issue") {
            Some(issue) => issue,
            None => Value::Object(map),
        },
        other => other,
    }
}

fn unwrap_relation(value: Value) -> Value {
    match value {
        Value::Object(mut map) => match map.remove("relation") {
            Some(relation) => relation,
            None => Value::Object(map),
        },
        other => other,
    }
}

fn unwrap_time_entry(value: Value) -> Value {
    match value {
        Value::Object(mut map) => match map.remove("time_entry") {
            Some(entry) => entry,
            None => Value::Object(map),
        },
        other => other,
    }
}

fn array_field(value: Value, key: &str) -> Value {
    value
        .get(key)
        .cloned()
        .unwrap_or_else(|| Value::Array(Vec::new()))
}

fn warn_if_truncated(
    response: &Value,
    collection: &str,
    hint: Option<&str>,
    warnings: &mut Vec<String>,
) {
    let total = response.get("total_count").and_then(Value::as_u64);
    if let Some(total) = total
        && total > u64::from(MAX_PAGE_SIZE)
    {
        let hint = hint.map(|hint| format!("; {hint}")).unwrap_or_default();
        warnings.push(format!(
            "only the first {MAX_PAGE_SIZE} of {total} {collection} were returned{hint}"
        ));
    }
}

// --- Validation ---------------------------------------------------------

fn ensure_positive(name: &str, value: u64) -> Result<()> {
    if value == 0 {
        return Err(Error::validation(format!("{name} must be greater than 0")));
    }
    Ok(())
}

fn validate_limit(limit: Option<u32>) -> Result<u32> {
    let limit = limit.unwrap_or(DEFAULT_PAGE_SIZE);
    if !(1..=MAX_PAGE_SIZE).contains(&limit) {
        return Err(Error::validation(format!(
            "limit must be between 1 and {MAX_PAGE_SIZE}"
        )));
    }
    Ok(limit)
}

fn validate_subject(subject: &str) -> Result<String> {
    let subject = subject.trim();
    if subject.is_empty() {
        return Err(Error::validation("subject must not be empty"));
    }
    if subject.chars().count() > SUBJECT_MAX_CHARS {
        return Err(Error::validation(format!(
            "subject must be at most {SUBJECT_MAX_CHARS} characters"
        )));
    }
    Ok(subject.to_string())
}

fn validate_non_empty(name: &str, value: &str) -> Result<String> {
    if value.trim().is_empty() {
        return Err(Error::validation(format!("{name} must not be empty")));
    }
    Ok(value.to_string())
}

fn validate_done_ratio(ratio: u32) -> Result<()> {
    if ratio > 100 {
        return Err(Error::validation("done_ratio must be between 0 and 100"));
    }
    Ok(())
}

fn estimated_hours_value(hours: f64) -> Result<Value> {
    if !hours.is_finite() || hours < 0.0 {
        return Err(Error::validation(
            "estimated_hours must be a finite number greater than or equal to 0",
        ));
    }
    serde_json::Number::from_f64(hours)
        .map(Value::Number)
        .ok_or_else(|| Error::validation("estimated_hours is not a valid number"))
}

fn validate_relation_type(value: &str) -> Result<String> {
    let value = value.trim().to_ascii_lowercase();
    if !RELATION_TYPES.contains(&value.as_str()) {
        return Err(Error::validation(format!(
            "relation_type must be one of {} (got {value:?})",
            RELATION_TYPES.join(", ")
        )));
    }
    Ok(value)
}

fn time_entry_hours(hours: f64) -> Result<Value> {
    if !hours.is_finite() || hours <= 0.0 || hours > 24.0 {
        return Err(Error::validation(
            "hours must be a finite number greater than 0 and at most 24",
        ));
    }
    serde_json::Number::from_f64(hours)
        .map(Value::Number)
        .ok_or_else(|| Error::validation("hours is not a valid number"))
}

fn validate_date(name: &str, value: &str) -> Result<()> {
    if is_valid_date(value) {
        Ok(())
    } else {
        Err(Error::validation(format!(
            "{name} must be a valid date in YYYY-MM-DD format (got {value:?})"
        )))
    }
}

fn validate_date_or_empty(name: &str, value: &str) -> Result<()> {
    if value.is_empty() {
        Ok(())
    } else {
        validate_date(name, value)
    }
}

fn is_valid_date(value: &str) -> bool {
    if !value.is_ascii() || value.len() != 10 {
        return false;
    }
    let bytes = value.as_bytes();
    if bytes[4] != b'-' || bytes[7] != b'-' {
        return false;
    }
    let (Ok(year), Ok(month), Ok(day)) = (
        value[0..4].parse::<u32>(),
        value[5..7].parse::<u32>(),
        value[8..10].parse::<u32>(),
    ) else {
        return false;
    };
    if year == 0 || !(1..=12).contains(&month) {
        return false;
    }
    let leap = year % 4 == 0 && (year % 100 != 0 || year % 400 == 0);
    let max_day = match month {
        1 | 3 | 5 | 7 | 8 | 10 | 12 => 31,
        4 | 6 | 9 | 11 => 30,
        2 if leap => 29,
        2 => 28,
        _ => return false,
    };
    (1..=max_day).contains(&day)
}

fn validate_sort(sort: &str) -> Result<String> {
    let sort = sort.trim();
    if sort.is_empty() || sort.len() > 200 {
        return Err(Error::validation(
            "sort must be a non-empty Redmine sort expression, for example updated_on:desc",
        ));
    }
    for part in sort.split(',') {
        let mut pieces = part.split(':');
        let field = pieces.next().unwrap_or("");
        if field.is_empty()
            || !field
                .chars()
                .all(|character| character.is_ascii_alphanumeric() || character == '_')
        {
            return Err(Error::validation(format!(
                "invalid sort field {field:?}; use field names such as updated_on or priority"
            )));
        }
        match pieces.next() {
            None => {}
            Some(direction)
                if direction.eq_ignore_ascii_case("asc")
                    || direction.eq_ignore_ascii_case("desc") => {}
            Some(direction) => {
                return Err(Error::validation(format!(
                    "invalid sort direction {direction:?}; use asc or desc"
                )));
            }
        }
        if pieces.next().is_some() {
            return Err(Error::validation(format!(
                "invalid sort expression {part:?}"
            )));
        }
    }
    Ok(sort.to_string())
}

fn validate_includes(values: &[String]) -> Result<Vec<String>> {
    const ALLOWED: [&str; 6] = [
        "journals",
        "relations",
        "attachments",
        "children",
        "changesets",
        "allowed_statuses",
    ];
    let mut seen = BTreeSet::new();
    for value in values {
        let value = value.trim();
        if !ALLOWED.contains(&value) {
            return Err(Error::validation(format!(
                "include values must be one of {} (got {value:?})",
                ALLOWED.join(", ")
            )));
        }
        seen.insert(value.to_string());
    }
    Ok(seen.into_iter().collect())
}

fn validate_custom_fields(fields: &[CustomFieldArg]) -> Result<()> {
    for field in fields {
        ensure_positive("custom_fields[].id", field.id)?;
        let valid = match &field.value {
            Value::String(_) | Value::Number(_) => true,
            Value::Array(items) => items.iter().all(Value::is_string),
            _ => false,
        };
        if !valid {
            return Err(Error::validation(format!(
                "custom field {} value must be a string, a number or an array of strings",
                field.id
            )));
        }
    }
    Ok(())
}

fn validate_watchers(ids: &[u64]) -> Result<()> {
    for id in ids {
        ensure_positive("watcher_user_ids[]", *id)?;
    }
    Ok(())
}

fn dedup_ids(ids: &[u64]) -> Vec<u64> {
    let mut seen = BTreeSet::new();
    ids.iter().copied().filter(|id| seen.insert(*id)).collect()
}

fn validate_filename(filename: &str) -> Result<String> {
    let filename = filename.trim();
    if filename.is_empty() {
        return Err(Error::validation("filename must not be empty"));
    }
    if filename.chars().count() > FILENAME_MAX_CHARS {
        return Err(Error::validation(format!(
            "filename must be at most {FILENAME_MAX_CHARS} characters"
        )));
    }
    if filename == "." || filename == ".." {
        return Err(Error::validation("filename is not a valid file name"));
    }
    if filename
        .chars()
        .any(|character| character == '/' || character == '\\' || character.is_control())
    {
        return Err(Error::validation(
            "filename must not contain path separators or control characters",
        ));
    }
    Ok(filename.to_string())
}

fn validate_content_type(content_type: &str) -> Result<String> {
    let content_type = content_type.trim();
    if content_type.is_empty()
        || content_type.len() > FILENAME_MAX_CHARS
        || !content_type.contains('/')
        || content_type.chars().any(char::is_control)
    {
        return Err(Error::validation(format!(
            "content_type must be a valid MIME type such as text/plain (got {content_type:?})"
        )));
    }
    Ok(content_type.to_string())
}

fn decode_attachment(data_base64: &str) -> Result<Vec<u8>> {
    let raw = data_base64.trim();
    let raw = if raw.len() >= 5 && raw.as_bytes()[..5].eq_ignore_ascii_case(b"data:") {
        let (metadata, payload) = raw[5..].split_once(',').ok_or_else(|| {
            Error::validation("data_base64 looks like a data URI but has no comma separator")
        })?;
        if !metadata.to_ascii_lowercase().contains(";base64") {
            return Err(Error::validation(
                "data_base64 data URI must be base64-encoded (missing ;base64)",
            ));
        }
        payload
    } else {
        raw
    };

    let encoded: String = raw
        .chars()
        .filter(|character| !character.is_whitespace())
        .collect();
    if encoded.is_empty() {
        return Err(Error::validation("data_base64 must not be empty"));
    }

    // Fail before allocating the decoded buffer when the payload is clearly
    // too large. The exact check happens after decoding.
    let max_encoded = MAX_ATTACHMENT_BYTES.div_ceil(3) * 4 + 8;
    if encoded.len() > max_encoded {
        return Err(Error::validation(format!(
            "attachment is too large (limit {} MiB decoded)",
            MAX_ATTACHMENT_BYTES / (1024 * 1024)
        )));
    }

    let bytes = base64::engine::general_purpose::STANDARD
        .decode(encoded.as_bytes())
        .or_else(|_| base64::engine::general_purpose::STANDARD_NO_PAD.decode(encoded.as_bytes()))
        .map_err(|error| Error::validation(format!("data_base64 is not valid base64: {error}")))?;

    if bytes.is_empty() {
        return Err(Error::validation("attachment is empty"));
    }
    if bytes.len() > MAX_ATTACHMENT_BYTES {
        return Err(Error::validation(format!(
            "attachment is too large (limit {} MiB decoded)",
            MAX_ATTACHMENT_BYTES / (1024 * 1024)
        )));
    }
    Ok(bytes)
}

// --- JSON Schemas -------------------------------------------------------

fn id_prop(description: &str) -> Value {
    json!({ "type": "integer", "minimum": 1, "description": description })
}

fn date_prop(description: &str) -> Value {
    json!({
        "type": "string",
        "pattern": "^\\d{4}-\\d{2}-\\d{2}$",
        "description": description
    })
}

fn limit_prop() -> Value {
    json!({
        "type": "integer",
        "minimum": 1,
        "maximum": MAX_PAGE_SIZE,
        "default": DEFAULT_PAGE_SIZE,
        "description": format!("Page size (1-{MAX_PAGE_SIZE}, default {DEFAULT_PAGE_SIZE}).")
    })
}

fn offset_prop() -> Value {
    json!({
        "type": "integer",
        "minimum": 0,
        "default": 0,
        "description": "Number of records to skip."
    })
}

fn custom_fields_prop() -> Value {
    json!({
        "type": "array",
        "description": "Custom field values. Use an array for multi-value fields.",
        "items": {
            "type": "object",
            "properties": {
                "id": { "type": "integer", "minimum": 1 },
                "value": {
                    "oneOf": [
                        { "type": "string" },
                        { "type": "number" },
                        { "type": "array", "items": { "type": "string" } }
                    ]
                }
            },
            "required": ["id", "value"],
            "additionalProperties": false
        }
    })
}

fn watchers_prop() -> Value {
    json!({
        "type": "array",
        "description": "User ids to add as watchers (they receive notifications).",
        "items": { "type": "integer", "minimum": 1 }
    })
}

fn project_id_prop() -> Value {
    id_prop("Project id. Defaults to REDMINE_DEFAULT_PROJECT_ID when omitted.")
}

fn read_annotations() -> Value {
    json!({
        "readOnlyHint": true,
        "destructiveHint": false,
        "idempotentHint": true,
        "openWorldHint": true
    })
}

fn write_annotations(destructive: bool, idempotent: bool) -> Value {
    json!({
        "readOnlyHint": false,
        "destructiveHint": destructive,
        "idempotentHint": idempotent,
        "openWorldHint": true
    })
}

fn empty_schema() -> Value {
    json!({ "type": "object", "properties": {}, "additionalProperties": false })
}

fn create_issue_spec() -> Value {
    json!({
        "name": "create_issue",
        "title": "Create issue",
        "description": "Create a Redmine issue. WARNING: writes to the configured Redmine instance; call it only after the user explicitly confirms the exact issue.",
        "inputSchema": {
            "type": "object",
            "properties": {
                "project_id": project_id_prop(),
                "subject": {
                    "type": "string",
                    "minLength": 1,
                    "maxLength": SUBJECT_MAX_CHARS,
                    "description": "Issue subject."
                },
                "description": {
                    "type": "string",
                    "description": "Issue description (Redmine supports Textile/Markdown)."
                },
                "tracker_id": id_prop("Tracker id (see list_trackers_statuses)."),
                "status_id": id_prop("Initial status id. Workflow rules apply."),
                "priority_id": id_prop("Priority id (see get_metadata)."),
                "assigned_to_id": id_prop("Assignee user id (see get_metadata)."),
                "start_date": date_prop("Start date in YYYY-MM-DD format."),
                "due_date": date_prop("Due date in YYYY-MM-DD format."),
                "parent_issue_id": id_prop("Parent issue id."),
                "fixed_version_id": id_prop("Target version (milestone) id; see get_project_versions."),
                "category_id": id_prop("Issue category id; see get_project_categories."),
                "estimated_hours": { "type": "number", "minimum": 0, "description": "Estimated hours (non-negative)." },
                "done_ratio": { "type": "integer", "minimum": 0, "maximum": 100, "description": "Completion percentage (0-100)." },
                "custom_fields": custom_fields_prop(),
                "watcher_user_ids": watchers_prop(),
                "is_private": { "type": "boolean", "description": "Create a private issue (Redmine 5.1+)." }
            },
            "required": ["subject"],
            "additionalProperties": false
        },
        "annotations": write_annotations(false, false)
    })
}

fn update_issue_spec() -> Value {
    json!({
        "name": "update_issue",
        "title": "Update issue",
        "description": "Update issue fields and/or add a comment. Only the fields you send are changed; at least one field or notes is required. WARNING: writes to the configured Redmine instance; call it only after the user explicitly confirms the exact change.",
        "inputSchema": {
            "type": "object",
            "properties": {
                "issue_id": id_prop("Issue id to update."),
                "subject": {
                    "type": "string",
                    "minLength": 1,
                    "maxLength": SUBJECT_MAX_CHARS,
                    "description": "New subject."
                },
                "description": {
                    "type": "string",
                    "description": "New description. An empty string clears it."
                },
                "tracker_id": id_prop("New tracker id."),
                "status_id": id_prop("New status id. Workflow rules apply; see transition_issue."),
                "priority_id": id_prop("New priority id."),
                "assigned_to_id": id_prop("New assignee user id."),
                "start_date": date_prop("Start date (YYYY-MM-DD); an empty string clears it."),
                "due_date": date_prop("Due date (YYYY-MM-DD); an empty string clears it."),
                "parent_issue_id": id_prop("New parent issue id."),
                "fixed_version_id": id_prop("New target version id."),
                "category_id": id_prop("New issue category id."),
                "estimated_hours": { "type": "number", "minimum": 0, "description": "Estimated hours (non-negative)." },
                "done_ratio": { "type": "integer", "minimum": 0, "maximum": 100, "description": "Completion percentage (0-100)." },
                "custom_fields": custom_fields_prop(),
                "watcher_user_ids": watchers_prop(),
                "is_private": { "type": "boolean", "description": "Make the issue private or public (Redmine 5.1+)." },
                "notes": { "type": "string", "minLength": 1, "description": "Comment to add together with the field changes." },
                "private_notes": { "type": "boolean", "description": "Make the comment private. Requires notes." }
            },
            "required": ["issue_id"],
            "additionalProperties": false
        },
        "annotations": write_annotations(true, true)
    })
}

fn list_projects_spec() -> Value {
    json!({
        "name": "list_projects",
        "title": "List projects",
        "description": "List Redmine projects with pagination. Returns {projects, total_count, offset, limit}.",
        "inputSchema": {
            "type": "object",
            "properties": {
                "limit": limit_prop(),
                "offset": offset_prop()
            },
            "additionalProperties": false
        },
        "annotations": read_annotations()
    })
}

fn list_trackers_statuses_spec() -> Value {
    json!({
        "name": "list_trackers_statuses",
        "title": "List trackers and statuses",
        "description": "List all trackers and issue statuses in one call. Use the returned ids in create_issue, update_issue and transition_issue.",
        "inputSchema": empty_schema(),
        "annotations": read_annotations()
    })
}

fn read_issue_spec() -> Value {
    json!({
        "name": "read_issue",
        "title": "Read issue",
        "description": "Read an issue by id. With include=journals, description diffs omit the old/new text by default; notes_only returns only comment journals.",
        "inputSchema": {"type":"object","properties":{
            "issue_id": id_prop("Issue id."),
            "include": {"type":"array","items":{"type":"string","enum":["journals","relations","attachments","children","changesets","allowed_statuses"]}},
            "notes_only": {"type":"boolean","description":"With include=journals, return only comments and omit journal details."}
        },"required":["issue_id"],"additionalProperties":false},
        "annotations": read_annotations()
    })
}

fn list_time_entries_spec() -> Value {
    json!({
        "name": "list_time_entries",
        "title": "List time entries",
        "description": "List time entries globally or filtered by issue, project, user, activity or date range. Returns compact rows: id, issue_id, spent_on, hours, activity and comments, plus total_count/offset/limit.",
        "inputSchema": {
            "type": "object",
            "properties": {
                "issue_id": id_prop("Filter by issue id."),
                "project_id": id_prop("Filter by project id."),
                "user_id": id_prop("Filter by user id."),
                "activity_id": id_prop("Filter by time entry activity id."),
                "from": date_prop("Only entries on or after this date (YYYY-MM-DD)."),
                "to": date_prop("Only entries on or before this date (YYYY-MM-DD)."),
                "limit": limit_prop(),
                "offset": offset_prop()
            },
            "additionalProperties": false
        },
        "annotations": read_annotations()
    })
}

fn get_time_summary_spec() -> Value {
    json!({
        "name": "get_time_summary",
        "title": "Summarize time entries",
        "description": "Summarize all time entries in a date range in one call. Groups by day or issue and returns total_hours, total_entries and compact rows. Use this instead of paginating list_time_entries for \"horas de hoy\" or weekly/hour reports.",
        "inputSchema": {
            "type": "object",
            "properties": {
                "from": date_prop("Start date (YYYY-MM-DD)."),
                "to": date_prop("End date (YYYY-MM-DD)."),
                "group_by": {
                    "type": "string",
                    "enum": ["day", "issue", "user", "activity"],
                    "default": "day",
                    "description": "Group rows by day, issue, user or activity."
                },
                "project_id": id_prop("Filter by project id."),
                "user_id": id_prop("Filter by user id."),
                "activity_id": id_prop("Filter by time entry activity id.")
            },
            "required": ["from", "to"],
            "additionalProperties": false
        },
        "annotations": read_annotations()
    })
}

fn add_issue_note_spec() -> Value {
    json!({
        "name": "add_issue_note",
        "title": "Add issue note",
        "description": "Add a comment to an issue. WARNING: writes to the configured Redmine instance; call it only after the user explicitly confirms the exact comment.",
        "inputSchema": {
            "type": "object",
            "properties": {
                "issue_id": id_prop("Issue id."),
                "notes": { "type": "string", "minLength": 1, "description": "Comment text." },
                "private_notes": { "type": "boolean", "description": "Make the comment private." }
            },
            "required": ["issue_id", "notes"],
            "additionalProperties": false
        },
        "annotations": write_annotations(false, false)
    })
}

fn update_issue_note_spec() -> Value {
    json!({
        "name": "update_issue_note",
        "title": "Update issue note",
        "description": "Edit the text of an existing issue journal note. Get journal ids from read_issue with include=[\"journals\"]. Requires Redmine 5.0+ and the edit_issue_notes permission. WARNING: writes to the configured Redmine instance; call it only after the user explicitly confirms the exact note.",
        "inputSchema": {
            "type": "object",
            "properties": {
                "journal_id": id_prop("Journal id from read_issue include=journals."),
                "notes": { "type": "string", "minLength": 1, "description": "New note text." }
            },
            "required": ["journal_id", "notes"],
            "additionalProperties": false
        },
        "annotations": write_annotations(true, true)
    })
}

fn delete_issue_note_spec() -> Value {
    json!({
        "name": "delete_issue_note",
        "title": "Clear issue note",
        "description": "Clear the text of an existing issue journal note. Redmine has no REST delete for journals: the note text is set to empty and the journal record remains. Requires Redmine 5.0+ and the edit_issue_notes permission. WARNING: destructive write to the configured Redmine instance; call it only after the user explicitly confirms the exact note.",
        "inputSchema": {
            "type": "object",
            "properties": {
                "journal_id": id_prop("Journal id from read_issue include=journals.")
            },
            "required": ["journal_id"],
            "additionalProperties": false
        },
        "annotations": write_annotations(true, true)
    })
}

fn bulk_update_issues_spec() -> Value {
    let item_props = update_issue_spec()["inputSchema"]["properties"].clone();
    json!({
        "name": "bulk_update_issues",
        "title": "Bulk update issues",
        "description": "Apply up to 20 updates. Each update accepts the same fields as update_issue. Processing continues if one fails; results are returned per issue. WARNING: writes to the configured Redmine instance; confirm the exact list first.",
        "inputSchema": {
            "type": "object",
            "properties": {
                "updates": {
                    "type": "array",
                    "minItems": 1,
                    "maxItems": 20,
                    "items": {
                        "type": "object",
                        "properties": item_props,
                        "required": ["issue_id"],
                        "additionalProperties": false
                    }
                }
            },
            "required": ["updates"],
            "additionalProperties": false
        },
        "annotations": write_annotations(true, false)
    })
}

fn get_attachment_spec() -> Value {
    json!({
        "name": "get_attachment",
        "title": "Get attachment",
        "description": "Download an attachment from the configured Redmine only (up to 10 MiB). Images are returned as MCP image content, text as text, other types as metadata plus base64 data.",
        "inputSchema": {
            "type": "object",
            "properties": { "attachment_id": id_prop("Attachment id.") },
            "required": ["attachment_id"],
            "additionalProperties": false
        },
        "annotations": read_annotations()
    })
}

fn transition_issue_spec() -> Value {
    json!({
        "name": "transition_issue",
        "title": "Transition issue",
        "description": "Change an issue status (and optionally add a comment). Redmine enforces its workflow; use read_issue with include=[\"allowed_statuses\"] first. WARNING: writes to the configured Redmine instance; call it only after the user explicitly confirms the change.",
        "inputSchema": {
            "type": "object",
            "properties": {
                "issue_id": id_prop("Issue id."),
                "status_id": id_prop("Target status id."),
                "notes": { "type": "string", "minLength": 1, "description": "Optional comment to add with the transition." },
                "private_notes": { "type": "boolean", "description": "Make the comment private. Requires notes." }
            },
            "required": ["issue_id", "status_id"],
            "additionalProperties": false
        },
        "annotations": write_annotations(true, false)
    })
}

fn find_issues_spec() -> Value {
    json!({
        "name": "find_issues",
        "title": "Find issues",
        "description": "Search issues with Redmine filters and pagination. issue_ids reads up to 100 issues; fields projects top-level issue fields.",
        "inputSchema": {"type":"object","properties":{
            "issue_ids": {"type":"array","maxItems":100,"items":{"type":"integer","minimum":1},"description":"Read several issues by id (closed included unless status filter is supplied)."},
            "fields": {"type":"array","maxItems":100,"items":{"type":"string","minLength":1},"description":"Return only these top-level fields per issue."},
            "project_id": id_prop("Filter by project id."),
            "tracker_id": id_prop("Filter by tracker id."),
            "status_id": {"description":"Filter by status.","oneOf":[{"type":"integer","minimum":1},{"type":"string","enum":["open","closed","*"]}]},
            "status_ids": {"type":"array","items":{"oneOf":[{"type":"integer","minimum":1},{"type":"string","enum":["open","closed","*"]}]},"description":"Several statuses at once; cannot combine with status_id."},
            "assigned_to_id": {"description":"Filter by assignee: user id or me.","oneOf":[{"type":"integer","minimum":1},{"type":"string","enum":["me"]}]},
            "author_id": id_prop("Filter by author user id."),
            "fixed_version_id": id_prop("Filter by target version id."),
            "parent_id": id_prop("Filter by parent issue id."),
            "due_from": date_prop("Due date on or after this date."),
            "due_to": date_prop("Due date on or before this date."),
            "updated_since": date_prop("Only issues updated on or after this date."),
            "updated_to": date_prop("Only issues updated on or before this date."),
            "subject": {"type":"string","minLength":1,"description":"Exact subject match."},
            "subject_contains": {"type":"string","minLength":1,"description":"Substring of the subject."},
            "sort": {"type":"string"},
            "limit": limit_prop(),
            "offset": offset_prop()
        },"additionalProperties":false},
        "annotations": read_annotations()
    })
}

fn search_spec() -> Value {
    json!({
        "name": "search",
        "title": "Search Redmine",
        "description": "Search all Redmine content visible to the API user with GET /search.json: issues, wiki pages, news, documents, changesets, messages and projects. Use it for full-text search; use find_issues for structured issue filters. Returns {results, total_count, offset, limit}; result URLs outside the configured Redmine origin are nulled.",
        "inputSchema": {
            "type": "object",
            "properties": {
                "query": {
                    "type": "string",
                    "minLength": 1,
                    "maxLength": 500,
                    "description": "Search text (Redmine q). Space-separated terms are accepted."
                },
                "scope": {
                    "type": "string",
                    "enum": ["all", "my_projects", "my_project", "subprojects", "bookmarks"],
                    "description": "Search scope. my_project is accepted as an alias for my_projects."
                },
                "issues": { "type": "boolean", "description": "Include issue results." },
                "news": { "type": "boolean", "description": "Include news results." },
                "documents": { "type": "boolean", "description": "Include document results." },
                "changesets": { "type": "boolean", "description": "Include changeset results." },
                "wiki_pages": { "type": "boolean", "description": "Include wiki page results." },
                "messages": { "type": "boolean", "description": "Include forum message results." },
                "projects": { "type": "boolean", "description": "Include project results." },
                "open_issues": { "type": "boolean", "description": "Restrict issue results to open issues." },
                "all_words": { "type": "boolean", "description": "Require every query term (Redmine default: true)." },
                "titles_only": { "type": "boolean", "description": "Search titles only." },
                "attachments": {
                    "type": "string",
                    "enum": ["0", "1", "only"],
                    "description": "Attachment search: 0 descriptions only, 1 descriptions and attachments, only attachment names."
                },
                "limit": limit_prop(),
                "offset": offset_prop()
            },
            "required": ["query"],
            "additionalProperties": false
        },
        "annotations": read_annotations()
    })
}

fn add_attachment_spec() -> Value {
    json!({
        "name": "add_attachment",
        "title": "Add attachment",
        "description": "Upload one file (base64, maximum 25 MiB decoded) and attach it to an issue. WARNING: writes to the configured Redmine instance; call it only after the user explicitly confirms the attachment.",
        "inputSchema": {
            "type": "object",
            "properties": {
                "issue_id": id_prop("Issue id."),
                "filename": { "type": "string", "minLength": 1, "maxLength": FILENAME_MAX_CHARS, "description": "File name stored by Redmine (no path separators)." },
                "data_base64": { "type": "string", "minLength": 1, "description": "Standard base64 content. A data: URI prefix is accepted." },
                "content_type": { "type": "string", "description": "MIME type such as text/plain or application/pdf." },
                "description": { "type": "string", "description": "Optional attachment description." }
            },
            "required": ["issue_id", "filename", "data_base64"],
            "additionalProperties": false
        },
        "annotations": write_annotations(false, false)
    })
}

fn log_time_spec() -> Value {
    json!({
        "name": "log_time",
        "title": "Log spent time",
        "description": "Log spent time on an issue. Get activity_id from get_metadata (time_entry_activities). WARNING: writes to the configured Redmine instance; call it only after the user explicitly confirms the exact time entry.",
        "inputSchema": {
            "type": "object",
            "properties": {
                "issue_id": id_prop("Issue id."),
                "hours": {
                    "type": "number",
                    "exclusiveMinimum": 0,
                    "maximum": 24,
                    "description": "Hours to log (greater than 0, at most 24)."
                },
                "activity_id": id_prop("Time entry activity id (see get_metadata)."),
                "spent_on": date_prop("Date in YYYY-MM-DD format; defaults to Redmine's today when omitted."),
                "comments": { "type": "string", "description": "Optional comment for the time entry." }
            },
            "required": ["issue_id", "hours", "activity_id"],
            "additionalProperties": false
        },
        "annotations": write_annotations(false, false)
    })
}

fn update_time_entry_spec() -> Value {
    json!({
        "name": "update_time_entry",
        "title": "Update time entry",
        "description": "Update an existing time entry. Only the fields you send are changed; an empty comments string clears it. WARNING: writes to the configured Redmine instance; call it only after the user explicitly confirms the exact change.",
        "inputSchema": {
            "type": "object",
            "properties": {
                "time_entry_id": id_prop("Time entry id."),
                "issue_id": id_prop("Move the time entry to this issue id."),
                "hours": {
                    "type": "number",
                    "exclusiveMinimum": 0,
                    "maximum": 24,
                    "description": "New hours value (greater than 0, at most 24)."
                },
                "activity_id": id_prop("New time entry activity id (see get_metadata)."),
                "spent_on": date_prop("New date in YYYY-MM-DD format."),
                "comments": { "type": "string", "description": "New comment; an empty string clears it." }
            },
            "required": ["time_entry_id"],
            "additionalProperties": false
        },
        "annotations": write_annotations(true, true)
    })
}

fn delete_time_entry_spec() -> Value {
    json!({
        "name": "delete_time_entry",
        "title": "Delete time entry",
        "description": "Delete a time entry permanently. WARNING: destructive write to the configured Redmine instance; call it only after the user explicitly confirms the exact time entry.",
        "inputSchema": {
            "type": "object",
            "properties": {
                "time_entry_id": id_prop("Time entry id.")
            },
            "required": ["time_entry_id"],
            "additionalProperties": false
        },
        "annotations": write_annotations(true, true)
    })
}

fn add_issue_relation_spec() -> Value {
    json!({
        "name": "add_issue_relation",
        "title": "Add issue relation",
        "description": "Create a relation between two issues. Use read_issue with include=[\"relations\"] to inspect existing relations. WARNING: writes to the configured Redmine instance; call it only after the user explicitly confirms the relation.",
        "inputSchema": {
            "type": "object",
            "properties": {
                "issue_id": id_prop("Source issue id."),
                "issue_to_id": id_prop("Target issue id."),
                "relation_type": {
                    "type": "string",
                    "enum": RELATION_TYPES,
                    "description": "Redmine relation type."
                },
                "delay": {
                    "type": "integer",
                    "minimum": 0,
                    "description": "Delay in days; only for precedes or follows."
                }
            },
            "required": ["issue_id", "issue_to_id", "relation_type"],
            "additionalProperties": false
        },
        "annotations": write_annotations(false, false)
    })
}

fn delete_issue_relation_spec() -> Value {
    json!({
        "name": "delete_issue_relation",
        "title": "Delete issue relation",
        "description": "Delete an issue relation permanently. WARNING: destructive write to the configured Redmine instance; call it only after the user explicitly confirms the exact relation.",
        "inputSchema": {
            "type": "object",
            "properties": {
                "relation_id": id_prop("Relation id.")
            },
            "required": ["relation_id"],
            "additionalProperties": false
        },
        "annotations": write_annotations(true, true)
    })
}

fn list_project_members_spec() -> Value {
    json!({
        "name": "list_project_members",
        "title": "List project members",
        "description": "List a project's memberships (users or groups and roles). Use the returned user ids in assigned_to_id, watcher_user_ids and time entry filters. Unlike GET /users.json, this can work without Redmine administrator rights.",
        "inputSchema": {
            "type": "object",
            "properties": {
                "project_id": id_prop("Project id."),
                "limit": limit_prop(),
                "offset": offset_prop()
            },
            "required": ["project_id"],
            "additionalProperties": false
        },
        "annotations": read_annotations()
    })
}

fn get_project_versions_spec() -> Value {
    json!({
        "name": "get_project_versions",
        "title": "Get project versions",
        "description": "List a project's versions (milestones). Use the ids in fixed_version_id.",
        "inputSchema": {"type":"object","properties":{
            "project_id": id_prop("Project id."),
            "status": {"type":"string","enum":["open","locked","closed"],"description":"Filter versions by status."}
        },"required":["project_id"],"additionalProperties":false},
        "annotations": read_annotations()
    })
}

fn get_project_categories_spec() -> Value {
    json!({
        "name": "get_project_categories",
        "title": "Get project categories",
        "description": "List a project's issue categories. Use the ids in category_id.",
        "inputSchema": {
            "type": "object",
            "properties": {
                "project_id": id_prop("Project id.")
            },
            "required": ["project_id"],
            "additionalProperties": false
        },
        "annotations": read_annotations()
    })
}

fn get_metadata_spec() -> Value {
    json!({
        "name": "get_metadata",
        "title": "Get metadata",
        "description": "Fetch projects, trackers, statuses, users, priorities and time entry activities in one call. Users require admin rights in Redmine; when unavailable, users is empty and warnings explains why. Only the first 100 projects/users are returned.",
        "inputSchema": empty_schema(),
        "annotations": read_annotations()
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    fn parse_create(value: Value) -> CreateIssueArgs {
        serde_json::from_value(value).expect("valid create args")
    }

    fn parse_update(value: Value) -> UpdateIssueArgs {
        serde_json::from_value(value).expect("valid update args")
    }

    fn parse_find(value: Value) -> FindIssuesArgs {
        serde_json::from_value(value).expect("valid find args")
    }

    fn parse_log_time(value: Value) -> LogTimeArgs {
        serde_json::from_value(value).expect("valid log time args")
    }

    fn parse_update_time(value: Value) -> UpdateTimeEntryArgs {
        serde_json::from_value(value).expect("valid update time args")
    }

    fn parse_relation(value: Value) -> AddIssueRelationArgs {
        serde_json::from_value(value).expect("valid relation args")
    }

    fn parse_list_time(value: Value) -> ListTimeEntriesArgs {
        serde_json::from_value(value).expect("valid list time args")
    }

    #[test]
    fn validates_dates() {
        assert!(is_valid_date("2024-02-29"));
        assert!(is_valid_date("2000-02-29"));
        assert!(!is_valid_date("1900-02-29"));
        assert!(!is_valid_date("2025-02-29"));
        assert!(!is_valid_date("2025-13-01"));
        assert!(!is_valid_date("2025-04-31"));
        assert!(!is_valid_date("2025-1-01"));
        assert!(!is_valid_date("2025-01-01T00:00"));
        assert!(!is_valid_date("0000-01-01"));
        assert!(!is_valid_date("á025-01-01"));
    }

    #[test]
    fn validates_includes_and_deduplicates() {
        let includes = vec![
            "journals".to_string(),
            "journals".to_string(),
            "attachments".to_string(),
        ];
        assert_eq!(
            validate_includes(&includes).expect("valid"),
            vec!["attachments".to_string(), "journals".to_string()]
        );
        assert!(validate_includes(&["comments".to_string()]).is_err());
    }

    #[test]
    fn validates_sort_expressions() {
        assert_eq!(
            validate_sort("updated_on:desc,id").expect("valid"),
            "updated_on:desc,id"
        );
        assert!(validate_sort("").is_err());
        assert!(validate_sort("updated_on:sideways").is_err());
        assert!(validate_sort("updated_on;drop table").is_err());
        assert!(validate_sort("a:b:c").is_err());
    }

    #[test]
    fn decodes_plain_and_data_uri_base64() {
        assert_eq!(
            decode_attachment("aGVsbG8=").expect("valid"),
            b"hello".to_vec()
        );
        assert_eq!(
            decode_attachment("data:text/plain;base64,aGVsbG8=").expect("valid"),
            b"hello".to_vec()
        );
        assert_eq!(
            decode_attachment("aGVs\nbG8=").expect("whitespace is ignored"),
            b"hello".to_vec()
        );
        assert!(decode_attachment("").is_err());
        assert!(decode_attachment("not base64!").is_err());
        assert!(decode_attachment("data:text/plain,hello").is_err());
    }

    #[test]
    fn rejects_unsafe_filenames() {
        assert_eq!(
            validate_filename(" report final.pdf ").expect("valid"),
            "report final.pdf"
        );
        assert!(validate_filename("").is_err());
        assert!(validate_filename("../secret").is_err());
        assert!(validate_filename("dir/file.txt").is_err());
        assert!(validate_filename("line\nbreak").is_err());
    }

    #[test]
    fn builds_create_payload_with_defaults() {
        let args = parse_create(json!({ "subject": "  Hello  " }));
        let issue = build_create_issue(args, Some(7)).expect("valid");
        assert_eq!(issue["project_id"], json!(7));
        assert_eq!(issue["subject"], json!("Hello"));
        assert!(issue.get("description").is_none());
    }

    #[test]
    fn create_requires_project_when_no_default() {
        let args = parse_create(json!({ "subject": "Hello" }));
        assert!(build_create_issue(args, None).is_err());
    }

    #[test]
    fn create_rejects_invalid_ranges() {
        let args = parse_create(json!({ "subject": "Hello", "project_id": 1, "done_ratio": 101 }));
        assert!(build_create_issue(args, None).is_err());

        let args =
            parse_create(json!({ "subject": "Hello", "project_id": 1, "estimated_hours": -1.0 }));
        assert!(build_create_issue(args, None).is_err());

        let args =
            parse_create(json!({ "subject": "Hello", "project_id": 1, "due_date": "2025-02-29" }));
        assert!(build_create_issue(args, None).is_err());
    }

    #[test]
    fn update_requires_at_least_one_change() {
        let args = parse_update(json!({ "issue_id": 1 }));
        assert!(build_update_issue(&args).is_err());
    }

    #[test]
    fn update_allows_empty_description_and_date_but_not_empty_subject() {
        let args = parse_update(json!({
            "issue_id": 1,
            "description": "",
            "due_date": ""
        }));
        let issue = build_update_issue(&args).expect("valid");
        assert_eq!(issue["description"], json!(""));
        assert_eq!(issue["due_date"], json!(""));

        let args = parse_update(json!({ "issue_id": 1, "subject": "   " }));
        assert!(build_update_issue(&args).is_err());
    }

    #[test]
    fn private_notes_require_notes_on_update() {
        let args = parse_update(json!({ "issue_id": 1, "private_notes": true }));
        let error = build_update_issue(&args).expect_err("must fail");
        assert!(error.to_string().contains("private_notes"));
    }

    #[test]
    fn builds_issue_query_with_text_search_and_filters() {
        let args = parse_find(json!({
            "project_id": 11,
            "status_id": "*",
            "assigned_to_id": "me",
            "subject_contains": "bug",
            "updated_since": "2025-01-01",
            "sort": "updated_on:desc",
            "limit": 10,
            "offset": 20
        }));
        let query = build_issue_query(&args).expect("valid");
        let get = |key: &str| {
            query
                .iter()
                .find(|(name, _)| name == key)
                .map(|(_, value)| value.as_str())
        };
        assert_eq!(get("project_id"), Some("11"));
        assert_eq!(get("status_id"), Some("*"));
        assert_eq!(get("assigned_to_id"), Some("me"));
        assert_eq!(get("subject"), Some("~bug"));
        assert_eq!(get("updated_on"), Some(">=2025-01-01"));
        assert_eq!(get("sort"), Some("updated_on:desc"));
        assert_eq!(get("limit"), Some("10"));
        assert_eq!(get("offset"), Some("20"));
    }

    #[test]
    fn validates_page_size_bounds() {
        assert_eq!(validate_limit(None).expect("default"), 25);
        assert_eq!(validate_limit(Some(1)).expect("minimum"), 1);
        assert_eq!(validate_limit(Some(100)).expect("maximum"), 100);
        assert!(validate_limit(Some(0)).is_err());
        assert!(validate_limit(Some(101)).is_err());
    }

    #[test]
    fn builds_exact_subject_filter() {
        let args = parse_find(json!({ "subject": "Exact title" }));
        let query = build_issue_query(&args).expect("valid");
        let subject = query
            .iter()
            .find(|(key, _)| key == "subject")
            .map(|(_, value)| value.as_str());
        assert_eq!(subject, Some("Exact title"));
    }

    #[test]
    fn builds_search_query_with_filters() {
        let args: SearchArgs = serde_json::from_value(json!({
            "query": "  release notes  ",
            "scope": "my_project",
            "issues": true,
            "wiki_pages": true,
            "open_issues": true,
            "all_words": false,
            "titles_only": true,
            "attachments": "only",
            "limit": 10,
            "offset": 5
        }))
        .expect("valid search args");

        let query = build_search_query(&args).expect("valid");
        let get = |key: &str| {
            query
                .iter()
                .find(|(name, _)| name == key)
                .map(|(_, value)| value.as_str())
        };
        assert_eq!(get("q"), Some("release notes"));
        assert_eq!(get("scope"), Some("my_projects"));
        assert_eq!(get("issues"), Some("1"));
        assert_eq!(get("wiki_pages"), Some("1"));
        assert_eq!(get("open_issues"), Some("1"));
        assert_eq!(get("all_words"), Some(""));
        assert_eq!(get("titles_only"), Some("1"));
        assert_eq!(get("attachments"), Some("only"));
        assert_eq!(get("limit"), Some("10"));
        assert_eq!(get("offset"), Some("5"));
    }

    #[test]
    fn rejects_both_subject_filters() {
        let args = parse_find(json!({ "subject": "a", "subject_contains": "b" }));
        assert!(build_issue_query(&args).is_err());
    }

    #[test]
    fn rejects_invalid_status_and_assignee_keywords() {
        let args = parse_find(json!({ "status_id": "pending" }));
        assert!(build_issue_query(&args).is_err());

        let args = parse_find(json!({ "assigned_to_id": "you" }));
        assert!(build_issue_query(&args).is_err());
    }

    #[test]
    fn rejects_unknown_query_parameter() {
        let error = serde_json::from_value::<FindIssuesArgs>(json!({ "query": "text" }))
            .expect_err("query must be rejected");
        assert!(error.to_string().contains("query"));
    }

    #[test]
    fn read_only_mode_hides_write_tools() {
        let all = specs(false);
        let reads = specs(true);
        assert_eq!(all.len(), 25);
        assert_eq!(reads.len(), 12);
        assert!(
            reads
                .iter()
                .all(|tool| !is_write(tool.get("name").and_then(Value::as_str).unwrap_or("")))
        );
    }

    #[test]
    fn builds_time_entry_payload_and_trims_comments() {
        let args = parse_log_time(json!({
            "issue_id": 42,
            "hours": 2.5,
            "activity_id": 9,
            "spent_on": "2026-11-02",
            "comments": "  Implementación  "
        }));
        let entry = build_time_entry(&args).expect("valid time entry");
        assert_eq!(entry["issue_id"], json!(42));
        assert_eq!(entry["hours"], json!(2.5));
        assert_eq!(entry["activity_id"], json!(9));
        assert_eq!(entry["spent_on"], json!("2026-11-02"));
        assert_eq!(entry["comments"], json!("Implementación"));

        let args = parse_log_time(json!({
            "issue_id": 42,
            "hours": 1,
            "activity_id": 9
        }));
        let entry = build_time_entry(&args).expect("valid minimal time entry");
        assert!(entry.get("spent_on").is_none());
        assert!(entry.get("comments").is_none());
    }

    #[test]
    fn rejects_invalid_time_entry_values() {
        for hours in [0.0, -1.0, 24.1] {
            let args = parse_log_time(json!({
                "issue_id": 42,
                "hours": hours,
                "activity_id": 9
            }));
            assert!(
                build_time_entry(&args).is_err(),
                "hours {hours} should fail"
            );
        }

        let args = parse_log_time(json!({
            "issue_id": 42,
            "hours": 2,
            "activity_id": 0
        }));
        assert!(build_time_entry(&args).is_err());

        let args = parse_log_time(json!({
            "issue_id": 42,
            "hours": 2,
            "activity_id": 9,
            "spent_on": "2025-02-29"
        }));
        assert!(build_time_entry(&args).is_err());
    }

    #[test]
    fn builds_time_entry_update_and_allows_clearing_comments() {
        let args = parse_update_time(json!({
            "time_entry_id": 99,
            "hours": 3.5,
            "activity_id": 10,
            "spent_on": "2026-11-02",
            "comments": "  Revisión  "
        }));
        let entry = build_time_entry_update(&args).expect("valid update");
        assert_eq!(entry["hours"], json!(3.5));
        assert_eq!(entry["activity_id"], json!(10));
        assert_eq!(entry["spent_on"], json!("2026-11-02"));
        assert_eq!(entry["comments"], json!("Revisión"));

        let args = parse_update_time(json!({ "time_entry_id": 99, "comments": "" }));
        let entry = build_time_entry_update(&args).expect("clear comments");
        assert_eq!(entry["comments"], json!(""));
    }

    #[test]
    fn rejects_empty_or_invalid_time_entry_updates() {
        let args = parse_update_time(json!({ "time_entry_id": 99 }));
        assert!(build_time_entry_update(&args).is_err());

        for update in [
            json!({ "time_entry_id": 99, "hours": 0 }),
            json!({ "time_entry_id": 99, "hours": 25 }),
            json!({ "time_entry_id": 99, "activity_id": 0 }),
            json!({ "time_entry_id": 99, "spent_on": "2025-02-29" }),
        ] {
            let args = parse_update_time(update);
            assert!(build_time_entry_update(&args).is_err());
        }
    }

    #[test]
    fn builds_issue_relation_and_validates_delay() {
        let args = parse_relation(json!({
            "issue_id": 1,
            "issue_to_id": 2,
            "relation_type": "precedes",
            "delay": 3
        }));
        let relation = build_issue_relation(&args).expect("valid relation");
        assert_eq!(relation["issue_to_id"], json!(2));
        assert_eq!(relation["relation_type"], json!("precedes"));
        assert_eq!(relation["delay"], json!(3));

        let args = parse_relation(json!({
            "issue_id": 1,
            "issue_to_id": 2,
            "relation_type": "relates"
        }));
        let relation = build_issue_relation(&args).expect("valid relation");
        assert!(relation.get("delay").is_none());
    }

    #[test]
    fn rejects_invalid_issue_relations() {
        for args in [
            json!({ "issue_id": 1, "issue_to_id": 1, "relation_type": "relates" }),
            json!({ "issue_id": 1, "issue_to_id": 2, "relation_type": "unknown" }),
            json!({ "issue_id": 1, "issue_to_id": 2, "relation_type": "relates", "delay": 2 }),
            json!({ "issue_id": 0, "issue_to_id": 2, "relation_type": "relates" }),
        ] {
            let args = parse_relation(args);
            assert!(build_issue_relation(&args).is_err());
        }
    }

    #[test]
    fn builds_time_entry_query_with_optional_filters() {
        let args = parse_list_time(json!({
            "from": "2026-11-01",
            "to": "2026-11-02",
            "user_id": 35,
            "project_id": 11,
            "activity_id": 9,
            "limit": 10,
            "offset": 20
        }));
        let query = build_time_entry_query(&args).expect("valid query");
        let get = |key: &str| {
            query
                .iter()
                .find(|(name, _)| name == key)
                .map(|(_, value)| value.as_str())
        };
        assert!(get("from").is_none());
        assert!(get("to").is_none());
        assert_eq!(get("user_id"), Some("35"));
        assert_eq!(get("project_id"), Some("11"));
        assert_eq!(get("activity_id"), Some("9"));
        assert_eq!(get("limit"), Some("10"));
        assert_eq!(get("offset"), Some("20"));
        assert!(get("issue_id").is_none());
    }

    #[test]
    fn filters_time_entries_by_exact_spent_on_range() {
        let entries = [
            json!({ "spent_on": "2026-11-01", "hours": 1 }),
            json!({ "spent_on": "2026-11-02", "hours": 2 }),
            json!({ "spent_on": "2026-11-03", "hours": 3 }),
        ];
        let filtered: Vec<_> = entries
            .iter()
            .filter(|entry| entry_in_time_range(entry, Some("2026-11-02"), Some("2026-11-02")))
            .cloned()
            .collect();
        assert_eq!(filtered.len(), 1);
        assert_eq!(filtered[0]["spent_on"], json!("2026-11-02"));
    }

    #[test]
    fn rejects_invalid_time_ranges_before_http() {
        assert!(validate_time_range(Some("2026-11-03"), Some("2026-11-02")).is_err());
        assert!(validate_time_range(Some("2025-02-29"), None).is_err());

        assert!(validate_group_by("month").is_err());
    }

    #[test]
    fn every_tool_spec_is_an_object_with_a_schema() {
        for tool in specs(false) {
            assert!(tool.is_object());
            assert!(tool.get("name").and_then(Value::as_str).is_some());
            assert!(tool.get("description").and_then(Value::as_str).is_some());
            let schema = tool.get("inputSchema").expect("schema");
            assert_eq!(schema["type"], json!("object"));
            assert!(schema.get("properties").is_some());
        }
    }
}
