mod common;

use std::sync::Arc;
use std::sync::atomic::{AtomicUsize, Ordering};

use serde_json::{Value, json};

use common::{MockRedmine, MockResponse, test_app, test_app_with_env};
use redmine_mcp_rs::tools::{self, App};

async fn call(app: &App, name: &str, args: Value) -> Value {
    tools::call(app, name, args)
        .await
        .unwrap_or_else(|error| panic!("tool {name} failed: {error}"))
}

#[tokio::test]
async fn read_issue_sends_auth_and_include_and_redacts_api_key() {
    let mock = MockRedmine::new(|_| {
        MockResponse::json(
            200,
            r#"{"issue":{"id":42,"subject":"Hello","api_key":"leak-me","journals":[]}}"#,
        )
    });
    let app = test_app(&mock, false);

    let result = call(
        &app,
        "read_issue",
        json!({ "issue_id": 42, "include": ["journals", "allowed_statuses"] }),
    )
    .await;

    assert_eq!(result["id"], json!(42));
    assert_eq!(result["subject"], json!("Hello"));
    assert!(result.get("api_key").is_none());

    let requests = mock.requests();
    assert_eq!(requests.len(), 1);
    assert_eq!(requests[0].method, "GET");
    assert_eq!(requests[0].path, "/issues/42.json");
    assert_eq!(
        requests[0].query_value("include").as_deref(),
        Some("allowed_statuses,journals")
    );
    assert_eq!(
        requests[0].header("x-redmine-api-key"),
        Some("test-api-key")
    );
    assert_eq!(requests[0].header("accept"), Some("application/json"));
}

#[tokio::test]
async fn find_issues_maps_filters_to_redmine_query_parameters() {
    let mock = MockRedmine::new(|_| {
        MockResponse::json(
            200,
            r#"{"issues":[],"total_count":0,"offset":20,"limit":10}"#,
        )
    });
    let app = test_app(&mock, false);

    let result = call(
        &app,
        "find_issues",
        json!({
            "project_id": 11,
            "tracker_id": 7,
            "author_id": 35,
            "status_id": "*",
            "assigned_to_id": "me",
            "subject_contains": "campaña",
            "updated_since": "2025-01-01",
            "sort": "updated_on:desc",
            "limit": 10,
            "offset": 20
        }),
    )
    .await;

    assert_eq!(result["total_count"], json!(0));

    let request = mock.last_request();
    assert_eq!(request.path, "/issues.json");
    assert_eq!(request.query_value("project_id").as_deref(), Some("11"));
    assert_eq!(request.query_value("tracker_id").as_deref(), Some("7"));
    assert_eq!(request.query_value("author_id").as_deref(), Some("35"));
    assert_eq!(request.query_value("status_id").as_deref(), Some("*"));
    assert_eq!(request.query_value("assigned_to_id").as_deref(), Some("me"));
    assert_eq!(request.query_value("subject").as_deref(), Some("~campaña"));
    assert_eq!(
        request.query_value("updated_on").as_deref(),
        Some(">=2025-01-01")
    );
    assert_eq!(
        request.query_value("sort").as_deref(),
        Some("updated_on:desc")
    );
    assert_eq!(request.query_value("limit").as_deref(), Some("10"));
    assert_eq!(request.query_value("offset").as_deref(), Some("20"));
    assert!(request.query_value("query").is_none());
}

#[tokio::test]
async fn find_issues_rejects_the_removed_query_parameter_before_http() {
    let mock = MockRedmine::new(|_| MockResponse::json(500, r#"{"error":"boom"}"#));
    let app = test_app(&mock, false);

    let error = tools::call(&app, "find_issues", json!({ "query": "text" }))
        .await
        .expect_err("query must be rejected");

    assert!(error.to_string().contains("query"));
    assert_eq!(mock.request_count(), 0);
}

#[tokio::test]
async fn create_issue_uses_default_project_and_omits_absent_fields() {
    let mock =
        MockRedmine::new(|_| MockResponse::json(201, r#"{"issue":{"id":100,"subject":"New"}}"#));
    let app = test_app_with_env(&mock, &[("REDMINE_DEFAULT_PROJECT_ID", "7")]);

    let result = call(
        &app,
        "create_issue",
        json!({
            "subject": "  New  ",
            "description": "Body",
            "done_ratio": 25,
            "custom_fields": [{ "id": 3, "value": "abc" }],
            "watcher_user_ids": [5, 5, 6]
        }),
    )
    .await;

    assert_eq!(result["id"], json!(100));

    let request = mock.last_request();
    assert_eq!(request.method, "POST");
    assert_eq!(request.path, "/issues.json");
    let body = request.json_body();
    assert_eq!(body["issue"]["project_id"], json!(7));
    assert_eq!(body["issue"]["subject"], json!("New"));
    assert_eq!(body["issue"]["description"], json!("Body"));
    assert_eq!(body["issue"]["done_ratio"], json!(25));
    assert_eq!(body["issue"]["watcher_user_ids"], json!([5, 6]));
    assert!(body["issue"].get("tracker_id").is_none());
    assert!(body["issue"].get("notes").is_none());
}

#[tokio::test]
async fn create_issue_without_project_or_default_fails_before_http() {
    let mock = MockRedmine::new(|_| MockResponse::json(201, "{}"));
    let app = test_app(&mock, false);

    let error = tools::call(&app, "create_issue", json!({ "subject": "x" }))
        .await
        .expect_err("project is required");

    assert!(error.to_string().contains("project_id"));
    assert_eq!(mock.request_count(), 0);
}

#[tokio::test]
async fn update_issue_sends_only_provided_fields_and_refetches() {
    let mock = MockRedmine::new(
        |request| match (request.method.as_str(), request.path.as_str()) {
            ("PUT", "/issues/5.json") => MockResponse::empty(204),
            ("GET", "/issues/5.json") => MockResponse::json(
                200,
                r#"{"issue":{"id":5,"subject":"New","status":{"id":2,"name":"In Progress"}}}"#,
            ),
            _ => MockResponse::json(404, r#"{"errors":["unexpected request"]}"#),
        },
    );
    let app = test_app(&mock, false);

    let result = call(
        &app,
        "update_issue",
        json!({
            "issue_id": 5,
            "subject": "New",
            "notes": "Done",
            "private_notes": true
        }),
    )
    .await;

    assert_eq!(result["subject"], json!("New"));
    assert_eq!(result["changes"]["subject"]["after"], json!("New"));
    assert_eq!(result["changes"]["notes"]["after"], json!("Done"));
    assert_eq!(result["changes"]["private_notes"]["after"], json!(true));

    let requests = mock.requests();
    assert_eq!(requests.len(), 3);
    assert_eq!(requests[0].method, "GET");
    assert_eq!(requests[1].method, "PUT");
    let body = requests[1].json_body();
    assert_eq!(body["issue"]["subject"], json!("New"));
    assert_eq!(body["issue"]["notes"], json!("Done"));
    assert_eq!(body["issue"]["private_notes"], json!(true));
    assert!(body["issue"].get("description").is_none());
    assert_eq!(requests[2].method, "GET");
}

#[tokio::test]
async fn update_without_changes_does_not_call_redmine() {
    let mock = MockRedmine::new(|_| MockResponse::empty(204));
    let app = test_app(&mock, false);

    let error = tools::call(&app, "update_issue", json!({ "issue_id": 5 }))
        .await
        .expect_err("nothing to update");

    assert!(error.to_string().contains("nothing to update"));
    assert_eq!(mock.request_count(), 0);
}

#[tokio::test]
async fn update_reports_success_when_refetch_fails_but_never_retries_the_write() {
    let gets = Arc::new(AtomicUsize::new(0));
    let gets_router = Arc::clone(&gets);
    let mock = MockRedmine::new(move |request| {
        match (request.method.as_str(), request.path.as_str()) {
            ("PUT", "/issues/5.json") => MockResponse::empty(204),
            ("GET", "/issues/5.json") => {
                if gets_router.fetch_add(1, Ordering::SeqCst) == 0 {
                    MockResponse::json(
                        200,
                        r#"{"issue":{"id":5,"subject":"Old","status":{"id":2,"name":"In Progress"}}}"#,
                    )
                } else {
                    MockResponse::json(500, r#"{"error":"boom"}"#)
                }
            }
            _ => MockResponse::json(404, "{}"),
        }
    });
    let app = test_app(&mock, false);

    let result = call(
        &app,
        "update_issue",
        json!({ "issue_id": 5, "subject": "New" }),
    )
    .await;

    assert_eq!(result["id"], json!(5));
    assert!(
        result["warnings"]
            .as_array()
            .unwrap()
            .iter()
            .any(|w| w.as_str().unwrap().contains("could not be re-read"))
    );
    assert_eq!(
        mock.requests()
            .iter()
            .filter(|request| request.method == "PUT")
            .count(),
        1
    );
}

#[tokio::test]
async fn add_note_and_transition_hit_the_issue_endpoint() {
    let mock = MockRedmine::new(
        |request| match (request.method.as_str(), request.path.as_str()) {
            ("PUT", "/issues/5.json") => MockResponse::empty(204),
            ("GET", "/issues/5.json") => {
                MockResponse::json(200, r#"{"issue":{"id":5,"subject":"Issue"}}"#)
            }
            _ => MockResponse::json(404, "{}"),
        },
    );
    let app = test_app(&mock, false);

    call(
        &app,
        "add_issue_note",
        json!({ "issue_id": 5, "notes": "Hello", "private_notes": true }),
    )
    .await;
    call(
        &app,
        "transition_issue",
        json!({ "issue_id": 5, "status_id": 3, "notes": "Closing" }),
    )
    .await;

    let requests = mock.requests();
    let puts: Vec<_> = requests
        .iter()
        .filter(|request| request.method == "PUT")
        .collect();
    assert_eq!(puts.len(), 2);
    assert_eq!(puts[0].json_body()["issue"]["notes"], json!("Hello"));
    assert_eq!(puts[0].json_body()["issue"]["private_notes"], json!(true));
    assert_eq!(puts[1].json_body()["issue"]["status_id"], json!(3));
    assert_eq!(puts[1].json_body()["issue"]["notes"], json!("Closing"));
}

#[tokio::test]
async fn metadata_degrades_when_users_are_forbidden() {
    let mock = MockRedmine::new(|request| match request.path.as_str() {
        "/projects.json" => MockResponse::json(
            200,
            r#"{"projects":[{"id":1,"name":"P"}],"total_count":1,"offset":0,"limit":100}"#,
        ),
        "/trackers.json" => MockResponse::json(200, r#"{"trackers":[{"id":1,"name":"Bug"}]}"#),
        "/issue_statuses.json" => {
            MockResponse::json(200, r#"{"issue_statuses":[{"id":1,"name":"New"}]}"#)
        }
        "/users.json" => MockResponse::html(403, "<html>Forbidden</html>"),
        "/enumerations/issue_priorities.json" => {
            MockResponse::json(200, r#"{"issue_priorities":[{"id":2,"name":"Normal"}]}"#)
        }
        "/enumerations/time_entry_activities.json" => MockResponse::json(
            200,
            r#"{"time_entry_activities":[{"id":9,"name":"Development"}]}"#,
        ),
        _ => MockResponse::json(404, "{}"),
    });
    let app = test_app(&mock, false);

    let result = call(&app, "get_metadata", json!({})).await;

    assert_eq!(result["projects"][0]["name"], json!("P"));
    assert_eq!(result["users"], json!([]));
    assert_eq!(result["priorities"][0]["name"], json!("Normal"));
    assert_eq!(
        result["time_entry_activities"][0]["name"],
        json!("Development")
    );
    let warnings = result["warnings"].as_array().expect("warnings");
    assert!(
        warnings.iter().any(
            |warning| warning.as_str().unwrap().contains("users unavailable")
                && warning.as_str().unwrap().contains("403")
        ),
        "warnings were: {warnings:?}"
    );
    assert_eq!(mock.request_count(), 6);
}

#[tokio::test]
async fn metadata_warns_when_projects_are_truncated() {
    let mock = MockRedmine::new(|request| match request.path.as_str() {
        "/projects.json" => MockResponse::json(
            200,
            r#"{"projects":[],"total_count":150,"offset":0,"limit":100}"#,
        ),
        "/trackers.json" => MockResponse::json(200, r#"{"trackers":[]}"#),
        "/issue_statuses.json" => MockResponse::json(200, r#"{"issue_statuses":[]}"#),
        "/users.json" => MockResponse::json(200, r#"{"users":[],"total_count":0}"#),
        "/enumerations/issue_priorities.json" => {
            MockResponse::json(200, r#"{"issue_priorities":[]}"#)
        }
        "/enumerations/time_entry_activities.json" => {
            MockResponse::json(200, r#"{"time_entry_activities":[]}"#)
        }
        _ => MockResponse::json(404, "{}"),
    });
    let app = test_app(&mock, false);

    let result = call(&app, "get_metadata", json!({})).await;

    let warnings = result["warnings"].as_array().expect("warnings");
    assert!(
        warnings
            .iter()
            .any(|warning| warning.as_str().unwrap().contains("150")),
        "warnings were: {warnings:?}"
    );
}

#[tokio::test]
async fn retries_transient_get_failures() {
    let calls = Arc::new(AtomicUsize::new(0));
    let calls_for_router = Arc::clone(&calls);
    let mock = MockRedmine::new(move |_| {
        let attempt = calls_for_router.fetch_add(1, Ordering::SeqCst);
        if attempt == 0 {
            MockResponse::json(503, r#"{"error":"busy"}"#).with_header("Retry-After", "0")
        } else {
            MockResponse::json(
                200,
                r#"{"projects":[],"total_count":0,"offset":0,"limit":25}"#,
            )
        }
    });
    let app = test_app(&mock, false);

    let result = call(&app, "list_projects", json!({})).await;

    assert_eq!(result["total_count"], json!(0));
    assert_eq!(calls.load(Ordering::SeqCst), 2);
    assert_eq!(mock.request_count(), 2);
}

#[tokio::test]
async fn does_not_retry_writes() {
    let mock = MockRedmine::new(|_| MockResponse::json(503, r#"{"error":"busy"}"#));
    let app = test_app(&mock, false);

    let error = tools::call(
        &app,
        "update_issue",
        json!({ "issue_id": 5, "subject": "New" }),
    )
    .await
    .expect_err("write must fail");

    assert!(error.to_string().contains("503"));
    assert_eq!(mock.request_count(), 3);
    assert!(mock.requests().iter().all(|r| r.method == "GET"));
}

#[tokio::test]
async fn surfaces_redmine_validation_errors() {
    let mock = MockRedmine::new(|_| {
        MockResponse::json(
            422,
            r#"{"errors":["Subject cannot be blank","Project is invalid"]}"#,
        )
    });
    let app = test_app(&mock, false);

    let error = tools::call(
        &app,
        "create_issue",
        json!({ "project_id": 1, "subject": "x" }),
    )
    .await
    .expect_err("must fail");

    let text = error.to_string();
    assert!(text.contains("422"));
    assert!(text.contains("Subject cannot be blank"));
    assert!(text.contains("Project is invalid"));
}

#[tokio::test]
async fn uploads_and_attaches_a_file() {
    let mock = MockRedmine::new(
        |request| match (request.method.as_str(), request.path.as_str()) {
            ("POST", "/uploads.json") => {
                MockResponse::json(201, r#"{"upload":{"id":1,"token":"tok123"}}"#)
            }
            ("PUT", "/issues/9.json") => MockResponse::empty(204),
            ("GET", "/issues/9.json") => MockResponse::json(
                200,
                r#"{"issue":{"id":9,"attachments":[{"id":1,"filename":"hello.txt"}]}}"#,
            ),
            _ => MockResponse::json(404, "{}"),
        },
    );
    let app = test_app(&mock, false);

    let result = call(
        &app,
        "add_attachment",
        json!({
            "issue_id": 9,
            "filename": "hello.txt",
            "data_base64": "data:text/plain;base64,aGVsbG8=",
            "content_type": "text/plain",
            "description": "Greeting"
        }),
    )
    .await;

    assert_eq!(result["attachments"][0]["filename"], json!("hello.txt"));

    let requests = mock.requests();
    assert_eq!(requests.len(), 3);
    assert_eq!(requests[0].method, "POST");
    assert_eq!(requests[0].path, "/uploads.json");
    assert_eq!(
        requests[0].header("content-type"),
        Some("application/octet-stream")
    );
    assert_eq!(requests[0].body, b"hello".to_vec());

    let attach = requests[1].json_body();
    assert_eq!(attach["issue"]["uploads"][0]["token"], json!("tok123"));
    assert_eq!(
        attach["issue"]["uploads"][0]["filename"],
        json!("hello.txt")
    );
    assert_eq!(
        attach["issue"]["uploads"][0]["content_type"],
        json!("text/plain")
    );
    assert_eq!(
        attach["issue"]["uploads"][0]["description"],
        json!("Greeting")
    );
    assert_eq!(requests[2].method, "GET");
}

#[tokio::test]
async fn refuses_redirects_that_would_leak_the_api_key() {
    let target = MockRedmine::new(|_| MockResponse::json(200, r#"{"projects":[]}"#));
    let target_url = target.base_url.clone();
    let source = MockRedmine::new(move |_| {
        MockResponse::empty(302).with_header("Location", target_url.clone())
    });
    let app = test_app(&source, false);

    let error = tools::call(&app, "list_projects", json!({}))
        .await
        .expect_err("cross-origin redirect must be refused");

    let text = error.to_string();
    assert!(
        text.contains("redirect") || text.contains("cross-origin"),
        "unexpected error: {text}"
    );
    assert_eq!(source.request_count(), 1);
    assert_eq!(
        target.request_count(),
        0,
        "the API key must never reach the redirect target"
    );
}

#[tokio::test]
async fn list_projects_sends_pagination() {
    let mock = MockRedmine::new(|_| {
        MockResponse::json(
            200,
            r#"{"projects":[],"total_count":0,"offset":50,"limit":25}"#,
        )
    });
    let app = test_app(&mock, false);

    call(&app, "list_projects", json!({ "limit": 25, "offset": 50 })).await;

    let request = mock.last_request();
    assert_eq!(request.query_value("limit").as_deref(), Some("25"));
    assert_eq!(request.query_value("offset").as_deref(), Some("50"));
}

#[tokio::test]
async fn read_only_rejects_write_tools_before_http() {
    let mock = MockRedmine::new(|_| MockResponse::json(201, "{}"));
    let app = test_app(&mock, true);

    let error = tools::call(&app, "create_issue", json!({ "subject": "x" }))
        .await
        .expect_err("read-only server");

    assert!(error.to_string().contains("REDMINE_READ_ONLY"));
    assert_eq!(mock.request_count(), 0);
}

#[tokio::test]
async fn invalid_include_fails_before_http() {
    let mock = MockRedmine::new(|_| MockResponse::json(200, "{}"));
    let app = test_app(&mock, false);

    let error = tools::call(
        &app,
        "read_issue",
        json!({ "issue_id": 1, "include": ["comments"] }),
    )
    .await
    .expect_err("invalid include");

    assert!(error.to_string().contains("include"));
    assert_eq!(mock.request_count(), 0);
}

#[tokio::test]
async fn reads_project_versions_categories_and_reference_data() {
    let mock = MockRedmine::new(|request| match request.path.as_str() {
        "/projects/11/versions.json" => {
            MockResponse::json(200, r#"{"versions":[{"id":1,"name":"v1"}]}"#)
        }
        "/projects/11/issue_categories.json" => {
            MockResponse::json(200, r#"{"issue_categories":[{"id":2,"name":"Backend"}]}"#)
        }
        "/trackers.json" => MockResponse::json(200, r#"{"trackers":[{"id":1,"name":"Bug"}]}"#),
        "/issue_statuses.json" => {
            MockResponse::json(200, r#"{"issue_statuses":[{"id":1,"name":"New"}]}"#)
        }
        _ => MockResponse::json(404, "{}"),
    });
    let app = test_app(&mock, false);

    let versions = call(&app, "get_project_versions", json!({ "project_id": 11 })).await;
    assert_eq!(versions["versions"][0]["name"], json!("v1"));

    let categories = call(&app, "get_project_categories", json!({ "project_id": 11 })).await;
    assert_eq!(categories["issue_categories"][0]["name"], json!("Backend"));

    let reference = call(&app, "list_trackers_statuses", json!({})).await;
    assert_eq!(reference["trackers"][0]["name"], json!("Bug"));
    assert_eq!(reference["statuses"][0]["name"], json!("New"));

    let requests = mock.requests();
    assert_eq!(requests.len(), 4);
    assert_eq!(requests[0].path, "/projects/11/versions.json");
    assert_eq!(requests[1].path, "/projects/11/issue_categories.json");
    assert!(
        requests
            .iter()
            .any(|request| request.path == "/trackers.json")
    );
    assert!(
        requests
            .iter()
            .any(|request| request.path == "/issue_statuses.json")
    );
}

#[tokio::test]
async fn invalid_notes_transitions_and_attachments_fail_before_http() {
    let mock = MockRedmine::new(|_| MockResponse::json(200, "{}"));
    let app = test_app(&mock, false);

    let error = tools::call(
        &app,
        "add_issue_note",
        json!({ "issue_id": 1, "notes": "   " }),
    )
    .await
    .expect_err("empty notes must be rejected");
    assert!(error.to_string().contains("notes"));

    let error = tools::call(
        &app,
        "transition_issue",
        json!({ "issue_id": 1, "status_id": 2, "private_notes": true }),
    )
    .await
    .expect_err("private notes without notes must be rejected");
    assert!(error.to_string().contains("private_notes"));

    let error = tools::call(
        &app,
        "add_attachment",
        json!({
            "issue_id": 1,
            "filename": "x.txt",
            "data_base64": "not base64!"
        }),
    )
    .await
    .expect_err("invalid base64 must be rejected");
    assert!(error.to_string().contains("base64"));

    assert_eq!(mock.request_count(), 0);
}

#[tokio::test]
async fn follows_same_origin_redirects() {
    let mock = MockRedmine::new(|request| match request.path.as_str() {
        "/projects.json" => {
            MockResponse::empty(302).with_header("Location", "/redirected-projects.json")
        }
        "/redirected-projects.json" => MockResponse::json(
            200,
            r#"{"projects":[],"total_count":0,"offset":0,"limit":25}"#,
        ),
        _ => MockResponse::json(404, "{}"),
    });
    let app = test_app(&mock, false);

    let result = call(&app, "list_projects", json!({})).await;

    assert_eq!(result["total_count"], json!(0));
    assert_eq!(mock.request_count(), 2);
    assert_eq!(mock.last_request().path, "/redirected-projects.json");
}

#[tokio::test]
async fn metadata_reports_unavailable_priorities() {
    let mock = MockRedmine::new(|request| match request.path.as_str() {
        "/projects.json" => MockResponse::json(
            200,
            r#"{"projects":[],"total_count":0,"offset":0,"limit":100}"#,
        ),
        "/trackers.json" => MockResponse::json(200, r#"{"trackers":[]}"#),
        "/issue_statuses.json" => MockResponse::json(200, r#"{"issue_statuses":[]}"#),
        "/users.json" => MockResponse::json(200, r#"{"users":[],"total_count":0}"#),
        "/enumerations/issue_priorities.json" => {
            MockResponse::json(403, r#"{"errors":["Forbidden"]}"#)
        }
        "/enumerations/time_entry_activities.json" => {
            MockResponse::json(200, r#"{"time_entry_activities":[]}"#)
        }
        _ => MockResponse::json(404, "{}"),
    });
    let app = test_app(&mock, false);

    let result = call(&app, "get_metadata", json!({})).await;

    assert_eq!(result["priorities"], json!([]));
    let warnings = result["warnings"].as_array().expect("warnings");
    assert!(
        warnings.iter().any(|warning| {
            let warning = warning.as_str().unwrap();
            warning.contains("priorities unavailable") && warning.contains("403")
        }),
        "warnings were: {warnings:?}"
    );
}

#[tokio::test]
async fn writes_never_follow_redirects() {
    let target = MockRedmine::new(|_| MockResponse::json(200, r#"{"issue":{"id":5}}"#));
    let target_url = target.base_url.clone();
    let source = MockRedmine::new(move |_| {
        MockResponse::empty(307).with_header("Location", target_url.clone())
    });
    let app = test_app(&source, false);

    let error = tools::call(
        &app,
        "update_issue",
        json!({ "issue_id": 5, "subject": "New" }),
    )
    .await
    .expect_err("write redirect must be refused");

    let text = error.to_string();
    assert!(
        text.contains("307") || text.contains("redirect"),
        "unexpected error: {text}"
    );
    assert_eq!(source.request_count(), 1);
    assert_eq!(
        target.request_count(),
        0,
        "a write must never be replayed at a redirect target"
    );
}

#[tokio::test]
async fn rejects_oversized_redmine_responses() {
    let big = "x".repeat(16 * 1024 * 1024 + 1);
    let body = format!(r#"{{"data":"{big}"}}"#);
    let mock = MockRedmine::new(move |_| MockResponse::json(200, body.clone()));
    let app = test_app(&mock, false);

    let error = tools::call(&app, "list_projects", json!({}))
        .await
        .expect_err("oversized response must be rejected");

    let text = error.to_string();
    assert!(
        text.contains("16 MiB") || text.contains("exceeds"),
        "unexpected error: {text}"
    );
}

#[tokio::test]
async fn search_maps_filters_and_sanitizes_result_urls() {
    let mock = MockRedmine::new(|request| {
        let host = request.header("host").expect("host header").to_string();
        let body = format!(
            r#"{{"results":[
                {{"id":1,"title":"Safe","type":"issue","url":"http://{host}/issues/1","datetime":"2026-01-01T00:00:00Z"}},
                {{"id":2,"title":"External","type":"issue","url":"https://evil.example/steal","datetime":null}}
            ],"total_count":2,"offset":0,"limit":25}}"#
        );
        MockResponse::json(200, body)
    });
    let app = test_app(&mock, false);

    let result = call(
        &app,
        "search",
        json!({
            "query": "camp",
            "scope": "my_project",
            "issues": true,
            "wiki_pages": true,
            "open_issues": true,
            "all_words": false,
            "titles_only": true,
            "attachments": "only",
            "limit": 10,
            "offset": 5
        }),
    )
    .await;

    assert_eq!(result["total_count"], json!(2));
    assert_eq!(
        result["results"][0]["url"],
        json!(format!("{}issues/1", mock.base_url))
    );
    assert_eq!(result["results"][1]["url"], Value::Null);

    let request = mock.last_request();
    assert_eq!(request.path, "/search.json");
    assert_eq!(request.query_value("q").as_deref(), Some("camp"));
    assert_eq!(request.query_value("scope").as_deref(), Some("my_projects"));
    assert_eq!(request.query_value("issues").as_deref(), Some("1"));
    assert_eq!(request.query_value("wiki_pages").as_deref(), Some("1"));
    assert_eq!(request.query_value("open_issues").as_deref(), Some("1"));
    assert_eq!(request.query_value("all_words").as_deref(), Some(""));
    assert_eq!(request.query_value("titles_only").as_deref(), Some("1"));
    assert_eq!(request.query_value("attachments").as_deref(), Some("only"));
    assert_eq!(request.query_value("limit").as_deref(), Some("10"));
    assert_eq!(request.query_value("offset").as_deref(), Some("5"));
}

#[tokio::test]
async fn log_time_posts_expected_payload() {
    let mock = MockRedmine::new(
        |request| match (request.method.as_str(), request.path.as_str()) {
            ("POST", "/time_entries.json") => MockResponse::json(
                201,
                r#"{"time_entry":{"id":99,"hours":2.5,"comments":"Implementación","spent_on":"2026-11-02"}}"#,
            ),
            _ => MockResponse::json(404, "{}"),
        },
    );
    let app = test_app(&mock, false);

    let result = call(
        &app,
        "log_time",
        json!({
            "issue_id": 42,
            "hours": 2.5,
            "activity_id": 9,
            "spent_on": "2026-11-02",
            "comments": "  Implementación  "
        }),
    )
    .await;

    assert_eq!(result["id"], json!(99));
    assert_eq!(result["hours"], json!(2.5));
    assert_eq!(result["comments"], json!("Implementación"));

    let request = mock.last_request();
    assert_eq!(request.method, "POST");
    assert_eq!(request.path, "/time_entries.json");
    let body = request.json_body();
    assert_eq!(body["time_entry"]["issue_id"], json!(42));
    assert_eq!(body["time_entry"]["hours"], json!(2.5));
    assert_eq!(body["time_entry"]["activity_id"], json!(9));
    assert_eq!(body["time_entry"]["spent_on"], json!("2026-11-02"));
    assert_eq!(body["time_entry"]["comments"], json!("Implementación"));
}

#[tokio::test]
async fn log_time_rejects_invalid_arguments_before_http() {
    let mock = MockRedmine::new(|_| MockResponse::json(201, "{}"));
    let app = test_app(&mock, false);

    for args in [
        json!({ "issue_id": 42, "hours": 0, "activity_id": 9 }),
        json!({ "issue_id": 42, "hours": 25, "activity_id": 9 }),
        json!({ "issue_id": 42, "hours": 2, "activity_id": 0 }),
        json!({ "issue_id": 42, "hours": 2, "activity_id": 9, "spent_on": "2025-02-29" }),
    ] {
        assert!(
            tools::call(&app, "log_time", args).await.is_err(),
            "invalid time entry should be rejected"
        );
    }

    assert_eq!(mock.request_count(), 0);
}

#[tokio::test]
async fn list_time_entries_reads_hours_and_comments() {
    let mock = MockRedmine::new(
        |request| match (request.method.as_str(), request.path.as_str()) {
            ("GET", "/time_entries.json") => MockResponse::json(
                200,
                r#"{"time_entries":[{"id":7,"issue":{"id":42},"hours":1.5,"comments":"Revisión","spent_on":"2026-11-02","user":{"id":35,"name":"Tester"},"project":{"id":11,"name":"P"},"created_on":"2026-11-02T10:00:00Z","activity":{"id":9,"name":"Development"}}],"total_count":1,"offset":5,"limit":10}"#,
            ),
            _ => MockResponse::json(404, "{}"),
        },
    );
    let app = test_app(&mock, false);

    let result = call(
        &app,
        "list_time_entries",
        json!({ "issue_id": 42, "limit": 10, "offset": 5 }),
    )
    .await;

    assert_eq!(result["total_count"], json!(1));
    assert_eq!(result["time_entries"][0]["hours"], json!(1.5));
    assert_eq!(result["time_entries"][0]["comments"], json!("Revisión"));
    assert_eq!(result["time_entries"][0]["issue_id"], json!(42));
    assert_eq!(
        result["time_entries"][0]["activity"]["name"],
        json!("Development")
    );
    assert!(result["time_entries"][0].get("user").is_none());
    assert!(result["time_entries"][0].get("created_on").is_none());

    let request = mock
        .requests()
        .into_iter()
        .rev()
        .find(|r| r.path == "/time_entries.json")
        .unwrap();
    assert_eq!(request.method, "GET");
    assert_eq!(request.query_value("issue_id").as_deref(), Some("42"));
    assert_eq!(request.query_value("limit").as_deref(), Some("10"));
    assert_eq!(request.query_value("offset").as_deref(), Some("5"));
}

#[tokio::test]
async fn update_time_entry_puts_only_provided_fields() {
    let mock = MockRedmine::new(
        |request| match (request.method.as_str(), request.path.as_str()) {
            ("PUT", "/time_entries/99.json") => MockResponse::empty(204),
            _ => MockResponse::json(404, "{}"),
        },
    );
    let app = test_app(&mock, false);

    let result = call(
        &app,
        "update_time_entry",
        json!({
            "time_entry_id": 99,
            "hours": 3.5,
            "activity_id": 10,
            "spent_on": "2026-11-02",
            "comments": "Revisión"
        }),
    )
    .await;

    assert_eq!(result["id"], json!(99));
    assert_eq!(result["succeeded"], json!(true));

    let request = mock.last_request();
    assert_eq!(request.method, "PUT");
    assert_eq!(request.path, "/time_entries/99.json");
    let body = request.json_body();
    assert_eq!(body["time_entry"]["hours"], json!(3.5));
    assert_eq!(body["time_entry"]["activity_id"], json!(10));
    assert_eq!(body["time_entry"]["spent_on"], json!("2026-11-02"));
    assert_eq!(body["time_entry"]["comments"], json!("Revisión"));
}

#[tokio::test]
async fn delete_time_entry_uses_delete_without_body() {
    let mock = MockRedmine::new(
        |request| match (request.method.as_str(), request.path.as_str()) {
            ("DELETE", "/time_entries/99.json") => MockResponse::empty(204),
            _ => MockResponse::json(404, "{}"),
        },
    );
    let app = test_app(&mock, false);

    let result = call(&app, "delete_time_entry", json!({ "time_entry_id": 99 })).await;

    assert_eq!(result["id"], json!(99));
    assert_eq!(result["deleted"], json!(true));

    let request = mock.last_request();
    assert_eq!(request.method, "DELETE");
    assert_eq!(request.path, "/time_entries/99.json");
    assert!(request.body.is_empty());
}

#[tokio::test]
async fn time_entry_updates_validate_before_http() {
    let mock = MockRedmine::new(|_| MockResponse::empty(204));
    let app = test_app(&mock, false);

    for (name, args) in [
        ("update_time_entry", json!({ "time_entry_id": 99 })),
        (
            "update_time_entry",
            json!({ "time_entry_id": 99, "hours": 0 }),
        ),
        (
            "update_time_entry",
            json!({ "time_entry_id": 99, "activity_id": 0 }),
        ),
        (
            "update_time_entry",
            json!({ "time_entry_id": 99, "spent_on": "2025-02-29" }),
        ),
        ("delete_time_entry", json!({ "time_entry_id": 0 })),
    ] {
        assert!(tools::call(&app, name, args).await.is_err());
    }

    assert_eq!(mock.request_count(), 0);
}

#[tokio::test]
async fn add_issue_relation_posts_expected_payload() {
    let mock = MockRedmine::new(
        |request| match (request.method.as_str(), request.path.as_str()) {
            ("POST", "/issues/42/relations.json") => MockResponse::json(
                201,
                r#"{"relation":{"id":7,"issue_id":42,"issue_to_id":99,"relation_type":"relates"}}"#,
            ),
            _ => MockResponse::json(404, "{}"),
        },
    );
    let app = test_app(&mock, false);

    let result = call(
        &app,
        "add_issue_relation",
        json!({ "issue_id": 42, "issue_to_id": 99, "relation_type": "relates" }),
    )
    .await;

    assert_eq!(result["id"], json!(7));
    assert_eq!(result["relation_type"], json!("relates"));

    let request = mock.last_request();
    assert_eq!(request.method, "POST");
    assert_eq!(request.path, "/issues/42/relations.json");
    let body = request.json_body();
    assert_eq!(body["relation"]["issue_to_id"], json!(99));
    assert_eq!(body["relation"]["relation_type"], json!("relates"));
}

#[tokio::test]
async fn delete_issue_relation_uses_delete_without_body() {
    let mock = MockRedmine::new(
        |request| match (request.method.as_str(), request.path.as_str()) {
            ("DELETE", "/relations/7.json") => MockResponse::empty(204),
            _ => MockResponse::json(404, "{}"),
        },
    );
    let app = test_app(&mock, false);

    let result = call(&app, "delete_issue_relation", json!({ "relation_id": 7 })).await;

    assert_eq!(result["id"], json!(7));
    assert_eq!(result["deleted"], json!(true));
    let request = mock.last_request();
    assert_eq!(request.method, "DELETE");
    assert_eq!(request.path, "/relations/7.json");
    assert!(request.body.is_empty());
}

#[tokio::test]
async fn list_project_members_sends_pagination() {
    let mock = MockRedmine::new(|request| match request.method.as_str() {
        "GET" => MockResponse::json(
            200,
            r#"{"memberships":[{"id":1,"user":{"id":35,"name":"Tester"},"roles":[{"id":4,"name":"Developer"}]}],"total_count":1,"offset":0,"limit":25}"#,
        ),
        _ => MockResponse::json(404, "{}"),
    });
    let app = test_app(&mock, false);

    let result = call(
        &app,
        "list_project_members",
        json!({ "project_id": 11, "limit": 25, "offset": 0 }),
    )
    .await;

    assert_eq!(result["memberships"][0]["user"]["id"], json!(35));
    let request = mock.last_request();
    assert_eq!(request.method, "GET");
    assert_eq!(request.path, "/projects/11/memberships.json");
    assert_eq!(request.query_value("limit").as_deref(), Some("25"));
    assert_eq!(request.query_value("offset").as_deref(), Some("0"));
}

#[tokio::test]
async fn invalid_relations_fail_before_http() {
    let mock = MockRedmine::new(|_| MockResponse::empty(204));
    let app = test_app(&mock, false);

    for args in [
        json!({ "issue_id": 1, "issue_to_id": 1, "relation_type": "relates" }),
        json!({ "issue_id": 1, "issue_to_id": 2, "relation_type": "unknown" }),
        json!({ "issue_id": 1, "issue_to_id": 2, "relation_type": "relates", "delay": 1 }),
    ] {
        assert!(tools::call(&app, "add_issue_relation", args).await.is_err());
    }
    assert_eq!(mock.request_count(), 0);
}

#[tokio::test]
async fn list_time_entries_supports_global_filters_and_compacts_rows() {
    let mock = MockRedmine::new(|request| match request.method.as_str() {
        "GET" => MockResponse::json(
            200,
            r#"{"time_entries":[{"id":8,"issue":{"id":42},"hours":2,"comments":"ok","spent_on":"2026-11-02","user":{"id":35},"project":{"id":11},"created_on":"2026-11-02T10:00:00Z","activity":{"id":9,"name":"Desarrollo"}},{"id":9,"issue":{"id":43},"hours":9,"comments":"out","spent_on":"2026-11-03","activity":{"id":9,"name":"Desarrollo"}}],"total_count":2,"offset":0,"limit":10}"#,
        ),
        _ => MockResponse::json(404, "{}"),
    });
    let app = test_app(&mock, false);

    let result = call(
        &app,
        "list_time_entries",
        json!({
            "from": "2026-11-01",
            "to": "2026-11-02",
            "user_id": 35,
            "project_id": 11,
            "activity_id": 9,
            "limit": 10,
            "offset": 0
        }),
    )
    .await;

    assert_eq!(result["time_entries"].as_array().unwrap().len(), 1);
    assert_eq!(result["time_entries"][0]["id"], json!(8));
    assert_eq!(result["time_entries"][0]["issue_id"], json!(42));
    assert_eq!(result["total_count"], json!(1));
    assert!(result["time_entries"][0].get("user").is_none());
    let request = mock
        .requests()
        .into_iter()
        .rev()
        .find(|r| r.path == "/time_entries.json")
        .unwrap();
    assert!(request.query_value("from").is_none());
    assert!(request.query_value("to").is_none());
    assert_eq!(request.query_value("user_id").as_deref(), Some("35"));
    assert_eq!(request.query_value("project_id").as_deref(), Some("11"));
    assert_eq!(request.query_value("activity_id").as_deref(), Some("9"));
}

#[tokio::test]
async fn get_time_summary_groups_by_day() {
    let mock = MockRedmine::new(|request| match request.method.as_str() {
        "GET" => MockResponse::json(
            200,
            r#"{"time_entries":[{"id":1,"issue":{"id":1},"hours":2,"spent_on":"2026-11-02","activity":{"id":9,"name":"Dev"}},{"id":2,"issue":{"id":2},"hours":3,"spent_on":"2026-11-02","activity":{"id":9,"name":"Dev"}},{"id":3,"issue":{"id":1},"hours":1,"spent_on":"2026-11-01","activity":{"id":9,"name":"Dev"}},{"id":4,"issue":{"id":1},"hours":9,"spent_on":"2026-11-03","activity":{"id":9,"name":"Dev"}}],"total_count":4,"offset":0,"limit":100}"#,
        ),
        _ => MockResponse::json(404, "{}"),
    });
    let app = test_app(&mock, false);

    let result = call(
        &app,
        "get_time_summary",
        json!({ "from": "2026-11-01", "to": "2026-11-02", "group_by": "day" }),
    )
    .await;

    assert_eq!(result["total_hours"], json!(6.0));
    assert_eq!(result["total_entries"], json!(3));
    assert_eq!(result["rows"][0]["spent_on"], json!("2026-11-01"));
    assert_eq!(result["rows"][0]["hours"], json!(1.0));
    assert_eq!(result["rows"][1]["spent_on"], json!("2026-11-02"));
    assert_eq!(result["rows"][1]["hours"], json!(5.0));

    let request = mock.last_request();
    assert!(request.query_value("from").is_none());
    assert!(request.query_value("to").is_none());
    assert_eq!(request.query_value("limit").as_deref(), Some("100"));
}

#[tokio::test]
async fn get_time_summary_groups_by_issue_and_paginates() {
    let calls = Arc::new(AtomicUsize::new(0));
    let calls_for_router = Arc::clone(&calls);
    let mock = MockRedmine::new(move |_| {
        let attempt = calls_for_router.fetch_add(1, Ordering::SeqCst);
        if attempt == 0 {
            MockResponse::json(
                200,
                r#"{"time_entries":[{"id":1,"issue":{"id":42},"hours":6,"spent_on":"2026-11-01","activity":{"id":9,"name":"Dev"}}],"total_count":2,"offset":0,"limit":100}"#,
            )
        } else {
            MockResponse::json(
                200,
                r#"{"time_entries":[{"id":2,"issue":{"id":42},"hours":4,"spent_on":"2026-11-02","activity":{"id":9,"name":"Dev"}}],"total_count":2,"offset":1,"limit":100}"#,
            )
        }
    });
    let app = test_app(&mock, false);

    let result = call(
        &app,
        "get_time_summary",
        json!({ "from": "2026-11-01", "to": "2026-11-02", "group_by": "issue" }),
    )
    .await;

    assert_eq!(result["total_hours"], json!(10.0));
    assert_eq!(result["total_entries"], json!(2));
    assert_eq!(result["rows"][0]["issue_id"], json!(42));
    assert_eq!(result["rows"][0]["hours"], json!(10.0));
    assert_eq!(mock.request_count(), 3);
}

#[tokio::test]
async fn get_time_summary_rejects_invalid_arguments_before_http() {
    let mock =
        MockRedmine::new(|_| MockResponse::json(200, r#"{"time_entries":[],"total_count":0}"#));
    let app = test_app(&mock, false);

    for args in [
        json!({ "from": "2026-11-03", "to": "2026-11-02" }),
        json!({ "from": "2025-02-29", "to": "2026-11-02" }),
        json!({ "from": "2026-11-01", "to": "2026-11-02", "group_by": "month" }),
    ] {
        assert!(tools::call(&app, "get_time_summary", args).await.is_err());
    }
    assert_eq!(mock.request_count(), 0);
}

#[tokio::test]
async fn update_issue_note_puts_new_notes() {
    let mock = MockRedmine::new(
        |request| match (request.method.as_str(), request.path.as_str()) {
            ("PUT", "/journals/7.json") => MockResponse::empty(204),
            _ => MockResponse::json(404, "{}"),
        },
    );
    let app = test_app(&mock, false);

    let result = call(
        &app,
        "update_issue_note",
        json!({ "journal_id": 7, "notes": "Corrección: texto nuevo" }),
    )
    .await;

    assert_eq!(result["id"], json!(7));
    assert_eq!(result["succeeded"], json!(true));
    let request = mock.last_request();
    assert_eq!(request.method, "PUT");
    assert_eq!(request.path, "/journals/7.json");
    assert_eq!(
        request.json_body()["journal"]["notes"],
        json!("Corrección: texto nuevo")
    );
}

#[tokio::test]
async fn delete_issue_note_clears_notes_without_delete_endpoint() {
    let mock = MockRedmine::new(
        |request| match (request.method.as_str(), request.path.as_str()) {
            ("PUT", "/journals/7.json") => MockResponse::empty(204),
            _ => MockResponse::json(404, "{}"),
        },
    );
    let app = test_app(&mock, false);

    let result = call(&app, "delete_issue_note", json!({ "journal_id": 7 })).await;

    assert_eq!(result["id"], json!(7));
    assert_eq!(result["cleared"], json!(true));
    assert_eq!(result["journal_deleted"], json!(false));
    let request = mock.last_request();
    assert_eq!(request.method, "PUT");
    assert_eq!(request.path, "/journals/7.json");
    assert_eq!(request.json_body()["journal"]["notes"], json!(""));
}

#[tokio::test]
async fn note_updates_validate_before_http() {
    let mock = MockRedmine::new(|_| MockResponse::empty(204));
    let app = test_app(&mock, false);

    for args in [
        json!({ "journal_id": 0, "notes": "x" }),
        json!({ "journal_id": 7, "notes": "   " }),
        json!({ "journal_id": 0 }),
    ] {
        assert!(tools::call(&app, "update_issue_note", args).await.is_err());
    }
    assert_eq!(mock.request_count(), 0);
}

#[tokio::test]
async fn search_rejects_invalid_arguments_before_http() {
    let mock = MockRedmine::new(|_| MockResponse::json(200, r#"{"results":[]}"#));
    let app = test_app(&mock, false);

    for args in [
        json!({ "query": "   " }),
        json!({ "query": "x", "scope": "everything" }),
        json!({ "query": "x", "attachments": "2" }),
    ] {
        assert!(tools::call(&app, "search", args).await.is_err());
    }

    assert_eq!(mock.request_count(), 0);
}

#[tokio::test]
async fn find_issue_ids_fields_and_filters_work() {
    let mock = MockRedmine::new(|request| match request.method.as_str() {
        "GET" => MockResponse::json(
            200,
            r#"{"issues":[{"id":1,"subject":"A","description":"long","status":{"id":2}},{"id":2,"subject":"B","description":"x"}],"total_count":2,"offset":0,"limit":25}"#,
        ),
        _ => MockResponse::json(404, "{}"),
    });
    let app = test_app(&mock, false);
    let result = call(&app, "find_issues", json!({
        "issue_ids":[1,2],"fields":["id","subject"],"fixed_version_id":3,"parent_id":4,
        "due_from":"2026-01-01","due_to":"2026-01-31","updated_since":"2026-01-01","updated_to":"2026-02-01",
        "status_ids":[2,7]
    })).await;
    assert_eq!(result["issues"][0]["subject"], json!("A"));
    assert!(result["issues"][0].get("description").is_none());
    let r = mock.last_request();
    assert_eq!(r.query_value("issue_id").as_deref(), Some("1,2"));
    assert_eq!(r.query_value("status_id").as_deref(), Some("2|7"));
    assert_eq!(r.query_value("fixed_version_id").as_deref(), Some("3"));
    assert_eq!(r.query_value("parent_id").as_deref(), Some("4"));
    assert_eq!(
        r.query_value("due_date").as_deref(),
        Some("><2025-12-31|2026-01-30")
    );
    assert_eq!(
        r.query_value("updated_on").as_deref(),
        Some("><2026-01-01|2026-02-01")
    );
}

#[tokio::test]
async fn read_issue_journal_sanitization_and_versions_status() {
    let mock = MockRedmine::new(|request| match request.path.as_str() {
        "/issues/5.json" => MockResponse::json(
            200,
            r#"{"issue":{"id":5,"journals":[{"id":1,"notes":"hola","user":{"id":1},"created_on":"x","details":[]},{"id":2,"notes":"","details":[{"property":"attr","name":"description","old_value":"secret-old","new_value":"secret-new"}]}]}}"#,
        ),
        "/projects/11/versions.json" => MockResponse::json(
            200,
            r#"{"versions":[{"id":1,"name":"v1","status":"open"}]}"#,
        ),
        _ => MockResponse::json(404, "{}"),
    });
    let app = test_app(&mock, false);
    let issue = call(
        &app,
        "read_issue",
        json!({"issue_id":5,"include":["journals"]}),
    )
    .await;
    assert_eq!(issue["journals"][1]["details"][0]["changed"], json!(true));
    assert!(
        issue["journals"][1]["details"][0]
            .get("old_value")
            .is_none()
    );
    let only = call(
        &app,
        "read_issue",
        json!({"issue_id":5,"include":["journals"],"notes_only":true}),
    )
    .await;
    assert_eq!(only["journals"].as_array().unwrap().len(), 1);
    assert!(only["journals"][0].get("details").is_none());
    let versions = call(
        &app,
        "get_project_versions",
        json!({"project_id":11,"status":"open"}),
    )
    .await;
    assert_eq!(versions["versions"][0]["name"], json!("v1"));
    assert_eq!(
        mock.last_request().query_value("status").as_deref(),
        Some("open")
    );
}

#[tokio::test]
async fn bulk_update_continues_after_one_failure() {
    let mock = MockRedmine::new(
        |request| match (request.method.as_str(), request.path.as_str()) {
            ("GET", "/issues/1.json") => MockResponse::json(
                200,
                r#"{"issue":{"id":1,"subject":"Old","status":{"id":2}}}"#,
            ),
            ("GET", "/issues/2.json") => {
                MockResponse::json(200, r#"{"issue":{"id":2,"subject":"Old"}}"#)
            }
            ("PUT", "/issues/1.json") => MockResponse::empty(204),
            ("PUT", "/issues/2.json") => MockResponse::json(422, r#"{"errors":["invalid"]}"#),
            _ => MockResponse::json(404, "{}"),
        },
    );
    let app = test_app(&mock, false);
    let result = call(
        &app,
        "bulk_update_issues",
        json!({"updates":[{"issue_id":1,"subject":"New"},{"issue_id":2,"subject":"New"}]}),
    )
    .await;
    assert_eq!(result["succeeded"], json!(1));
    assert_eq!(result["failed"], json!(1));
    assert_eq!(result["results"][0]["ok"], json!(true));
    assert_eq!(result["results"][1]["ok"], json!(false));
}

#[tokio::test]
async fn get_attachment_returns_image_content_block() {
    let mock = MockRedmine::new(|request| match request.path.as_str() {
        "/attachments/9.json" => MockResponse::json(
            200,
            r#"{"attachment":{"id":9,"filename":"a.png","content_type":"image/png","content_url":"/attachments/download/9/a.png","filesize":4}}"#,
        ),
        "/attachments/download/9/a.png" => MockResponse {
            status: 200,
            content_type: "image/png".into(),
            body: "PNG!".into(),
            headers: vec![],
        },
        _ => MockResponse::json(404, "{}"),
    });
    let app = test_app(&mock, false);
    let result = call(&app, "get_attachment", json!({"attachment_id":9})).await;
    assert_eq!(result["__mcp_content"][0]["type"], json!("image"));
    assert_eq!(result["__mcp_content"][0]["mimeType"], json!("image/png"));
}

#[tokio::test]
async fn time_list_and_summary_include_issue_title_and_group_users() {
    let mock = MockRedmine::new(|request| match request.path.as_str() {
        "/time_entries.json" => MockResponse::json(
            200,
            r#"{"time_entries":[{"id":1,"issue":{"id":42},"hours":2,"spent_on":"2026-11-01","user":{"id":35,"name":"Ana"},"activity":{"id":9,"name":"Dev"}}],"total_count":1,"offset":0,"limit":100}"#,
        ),
        "/issues.json" => MockResponse::json(
            200,
            r#"{"issues":[{"id":42,"subject":"Tarea 42"}],"total_count":1,"offset":0,"limit":100}"#,
        ),
        _ => MockResponse::json(404, "{}"),
    });
    let app = test_app(&mock, false);
    let list = call(
        &app,
        "list_time_entries",
        json!({"from":"2026-11-01","to":"2026-11-01","limit":10}),
    )
    .await;
    assert_eq!(list["time_entries"][0]["issue_subject"], json!("Tarea 42"));
    let summary = call(
        &app,
        "get_time_summary",
        json!({"from":"2026-11-01","to":"2026-11-01","group_by":"issue"}),
    )
    .await;
    assert_eq!(summary["rows"][0]["issue_subject"], json!("Tarea 42"));
    let users = call(
        &app,
        "get_time_summary",
        json!({"from":"2026-11-01","to":"2026-11-01","group_by":"user"}),
    )
    .await;
    assert_eq!(users["rows"][0]["user_name"], json!("Ana"));
}

#[tokio::test]
async fn status_ids_rejects_keywords_when_multiple() {
    let mock = MockRedmine::new(|_| MockResponse::json(500, "{}"));
    let app = test_app(&mock, false);
    for value in [json!([1, "open"]), json!([2, "*"]), json!([3, "closed"])] {
        assert!(
            tools::call(&app, "find_issues", json!({"status_ids":value}))
                .await
                .is_err()
        );
    }
    assert_eq!(mock.request_count(), 0);
}

#[tokio::test]
async fn issue_ids_use_their_count_as_default_limit_and_report_missing() {
    let mock = MockRedmine::new(|_| {
        MockResponse::json(
            200,
            r#"{"issues":[{"id":1,"subject":"A"}],"total_count":1,"offset":0,"limit":2}"#,
        )
    });
    let app = test_app(&mock, false);
    let result = call(
        &app,
        "find_issues",
        json!({"issue_ids":[1,2],"fields":["id"]}),
    )
    .await;
    assert_eq!(result["issues"][0]["id"], json!(1));
    assert_eq!(result["missing_ids"], json!([2]));
    assert_eq!(
        mock.last_request().query_value("limit").as_deref(),
        Some("2")
    );
}

#[tokio::test]
async fn update_description_hides_text_and_ignores_line_ending_difference() {
    let gets = Arc::new(AtomicUsize::new(0));
    let gets_router = Arc::clone(&gets);
    let mock =
        MockRedmine::new(
            move |request| match (request.method.as_str(), request.path.as_str()) {
                ("GET", "/issues/5.json") => {
                    let body = if gets_router.fetch_add(1, Ordering::SeqCst) == 0 {
                        r#"{"issue":{"id":5,"subject":"Issue","description":"viejo\r\ntexto"}}"#
                    } else {
                        r#"{"issue":{"id":5,"subject":"Issue","description":"nuevo\r\ntexto"}}"#
                    };
                    MockResponse::json(200, body)
                }
                ("PUT", "/issues/5.json") => MockResponse::empty(204),
                _ => MockResponse::json(404, "{}"),
            },
        );
    let app = test_app(&mock, false);
    let result = call(
        &app,
        "update_issue",
        json!({"issue_id":5,"description":"nuevo\ntexto"}),
    )
    .await;
    assert_eq!(result["changes"]["description"], json!({"changed":true}));
    assert!(result["warnings"].as_array().unwrap().is_empty());
    assert!(!result.to_string().contains("viejo"));
    assert!(!result.to_string().contains("nuevo"));
}

#[tokio::test]
async fn versions_status_is_filtered_client_side_and_count_adjusted() {
    let mock = MockRedmine::new(|_| {
        MockResponse::json(
            200,
            r#"{"versions":[{"id":1,"name":"open","status":"open"},{"id":2,"name":"closed","status":"closed"}],"total_count":2}"#,
        )
    });
    let app = test_app(&mock, false);
    let result = call(
        &app,
        "get_project_versions",
        json!({"project_id":11,"status":"open"}),
    )
    .await;
    assert_eq!(result["versions"].as_array().unwrap().len(), 1);
    assert_eq!(result["versions"][0]["name"], json!("open"));
    assert_eq!(result["total_count"], json!(1));
}

#[tokio::test]
async fn binary_attachment_omits_base64_and_long_text_is_truncated() {
    let long = "x".repeat(100_001);
    let mock = MockRedmine::new(move |request| match request.path.as_str() {
        "/attachments/10.json" => MockResponse::json(
            200,
            r#"{"attachment":{"id":10,"filename":"a.bin","content_type":"application/octet-stream","content_url":"/attachments/download/10/a.bin","filesize":4}}"#,
        ),
        "/attachments/download/10/a.bin" => MockResponse {
            status: 200,
            content_type: "application/octet-stream".into(),
            body: "DATA".into(),
            headers: vec![],
        },
        "/attachments/11.json" => MockResponse::json(
            200,
            r#"{"attachment":{"id":11,"filename":"a.txt","content_type":"text/plain","content_url":"/attachments/download/11/a.txt","filesize":100001}}"#,
        ),
        "/attachments/download/11/a.txt" => MockResponse {
            status: 200,
            content_type: "text/plain".into(),
            body: long.clone(),
            headers: vec![],
        },
        _ => MockResponse::json(404, "{}"),
    });
    let app = test_app(&mock, false);
    let binary = call(&app, "get_attachment", json!({"attachment_id":10})).await;
    assert!(binary.get("data_base64").is_none());
    assert_eq!(binary["attachment"]["filename"], json!("a.bin"));
    let text = call(&app, "get_attachment", json!({"attachment_id":11})).await;
    assert_eq!(text["__mcp_content"][0]["type"], json!("text"));
    assert!(
        text["__mcp_content"][1]["text"]
            .as_str()
            .unwrap()
            .contains("truncated at 100000")
    );
}

#[tokio::test]
async fn find_issues_warns_about_unknown_fields() {
    let mock = MockRedmine::new(|_| {
        MockResponse::json(
            200,
            r#"{"issues":[{"id":1,"subject":"A"}],"total_count":1,"offset":0,"limit":25}"#,
        )
    });
    let app = test_app(&mock, false);
    let result = call(
        &app,
        "find_issues",
        json!({"fields":["id","does_not_exist"]}),
    )
    .await;
    assert_eq!(result["issues"][0].get("subject"), None);
    assert!(
        result["warnings"][0]
            .as_str()
            .unwrap()
            .contains("does_not_exist")
    );
}
