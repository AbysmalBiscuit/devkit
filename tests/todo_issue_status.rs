//! `devkit todo sync` reading a GitHub issue's own status as the todo status
//! source, and the status push writing it back: a close with `todo done` or
//! `todo cancel` is one status write, and a refused or misplaced write
//! changes nothing.

#[path = "common/ghfake.rs"]
mod ghfake;
#[path = "common/tickets.rs"]
mod tickets;
#[path = "common/todoenv.rs"]
mod todoenv;

use devkit_todo::StatusKind;
use serde_json::{Value, json};
use tickets::*;
use todoenv::stderr;

const SOURCE: &str = "status_source = \"issue\"\n";

const PUSH: &str = "\n[ticket.sync]\npush = [\"status\"]\n";

const DONE_EVENT: &str = "\n[ticket.events.todo_done]\nto = \"Done\"\n";

const EMPTY_ONLY: &str = "\n[ticket.sync.statuses]\n\"\" = \"pending\"\n";

const AGENT: [(&str, &str); 1] = [("DEVKIT_CALLER", "agent")];

const PLANNING: &str = r#"[
  {"id":0,"name":"Draft","category":"backlog"},
  {"id":2,"name":"Backlog","category":"backlog"},
  {"id":3,"name":"Todo","category":"planned"},
  {"id":4,"name":"In progress","category":"started"},
  {"id":8,"name":"In review","category":"started"},
  {"id":5,"name":"Done","category":"completed"},
  {"id":6,"name":"Not planned","category":"not_planned"},
  {"id":7,"name":"Duplicate","category":"duplicate"}
]"#;

const DONE_PATCH: &str =
    r#"{"number":65,"state":"closed","status":{"id":5,"name":"Done","category":"completed"}}"#;

const REST_65_TODO: &str = r#"{"number":65,"title":"Issue 65","state":"open","state_reason":null,
    "repository_url":"https://api.github.com/repos/o/r",
    "status":{"id":3,"name":"Todo","category":"planned"}}"#;

/// An open issue `number` whose native status is `status`, given as its name
/// and category key, or no status when `None`.
fn at(number: u64, status: Option<(&str, &str)>) -> String {
    let status = match status {
        Some((name, key)) => json!({"name": name, "category": {"key": key, "state": "OPEN"}}),
        None => Value::Null,
    };
    issue_json(number, status).to_string()
}

/// The issue `number` as the sync query reads it, with `status` as its
/// native status.
fn issue_json(number: u64, status: Value) -> Value {
    let mut value: Value = serde_json::from_str(&issue(number, None, &[])).unwrap();
    value["status"] = status;
    value
}

/// Serves `i65` as issue 65 and issue 66 without a status.
fn tracker(s: &Synced, i65: String) {
    s.serve("graphql.json", &graphql(&[i65, at(66, None)], &OPTIONS));
}

/// A checkout synced with issue 65 at `Todo` and issue 66 with no status, its
/// status read from the issue and pushed with `events`.
fn pushing(events: &str) -> Synced {
    let s = Synced::new(&format!("{SOURCE}{PUSH}{RULES}{STATUSES}{events}"), false);
    s.serve("rest_planning_statuses.json", PLANNING);
    tracker(&s, at(65, Some(("Todo", "planned"))));
    let out = s.sync(&[]);
    assert!(out.status.success(), "{}", stderr(&out));
    s
}

/// The native status `patch` answers with after a status write to issue 65.
fn serve_patch(s: &Synced, patch: &str) {
    s.serve("rest_issue_65_patch.json", patch);
}

/// The REST status writes `gh` was sent.
fn patches(s: &Synced) -> Vec<String> {
    s.calls()
        .lines()
        .filter(|l| l.contains("--method PATCH"))
        .map(String::from)
        .collect()
}

fn ticket_id(s: &Synced) -> String {
    s.todo_for("o/r#65").id
}

fn synced_status(s: &Synced, key: &str) -> Option<String> {
    s.todo_for(key).ticket.and_then(|t| t.synced_status)
}

#[test]
fn sync_reads_the_issues_own_status() {
    let s = Synced::new(&format!("{SOURCE}{RULES}{STATUSES}"), false);
    s.serve("rest_planning_statuses.json", PLANNING);
    tracker(&s, at(65, Some(("In progress", "started"))));
    let out = s.sync(&[]);
    assert!(out.status.success(), "{}", stderr(&out));
    let (t65, t66) = (s.todo_for("o/r#65"), s.todo_for("o/r#66"));
    assert_eq!(t65.status.kind(), StatusKind::InProgress);
    assert_eq!(synced_status(&s, "o/r#65").as_deref(), Some("In progress"));
    assert_eq!(t66.status.kind(), StatusKind::Pending);
    assert_eq!(synced_status(&s, "o/r#66").as_deref(), Some(""));
}

#[test]
fn only_the_empty_name_mapped_still_syncs_backlog() {
    let s = Synced::new(&format!("{RULES}{EMPTY_ONLY}"), false);
    s.serve("rest_planning_statuses.json", PLANNING);
    s.serve(
        "graphql.json",
        &graphql(
            &[
                at(65, Some(("Backlog", "backlog"))),
                at(66, Some(("In review", "started"))),
            ],
            &OPTIONS,
        ),
    );
    let out = s.sync(&[]);
    assert!(out.status.success(), "{}", stderr(&out));
    assert_eq!(s.todo_for("o/r#65").status.kind(), StatusKind::Pending);
    assert_eq!(s.todo_for("o/r#66").status.kind(), StatusKind::InProgress);
}

#[test]
fn an_unknown_category_on_an_open_issue_is_pending() {
    let s = Synced::new(&format!("{RULES}{EMPTY_ONLY}"), false);
    s.serve("rest_planning_statuses.json", PLANNING);
    tracker(&s, at(65, Some(("Triage", "triage"))));
    let out = s.sync(&[]);
    assert!(out.status.success(), "{}", stderr(&out));
    assert_eq!(s.todo_for("o/r#65").status.kind(), StatusKind::Pending);
}

#[test]
fn a_server_without_issue_statuses_reads_as_none() {
    let s = Synced::new(&format!("{RULES}{EMPTY_ONLY}"), false);
    s.serve(
        "graphql_1.json",
        r#"{"errors":[{"message":"Field 'status' doesn't exist on type 'Issue'","extensions":{"code":"undefinedField"}}]}"#,
    );
    s.serve(
        "graphql.json",
        &graphql(&[issue(65, None, &[]), issue(66, None, &[])], &OPTIONS),
    );
    let out = s.sync(&[]);
    assert!(out.status.success(), "{}", stderr(&out));
    assert_eq!(synced_status(&s, "o/r#65").as_deref(), Some(""));
}

#[test]
fn an_explicit_source_the_server_lacks_fails_naming_the_key() {
    let s = Synced::new(&format!("{SOURCE}{RULES}{STATUSES}"), false);
    s.serve(
        "graphql_1.json",
        r#"{"errors":[{"message":"Field 'status' doesn't exist on type 'Issue'","extensions":{"code":"undefinedField"}}]}"#,
    );
    s.serve(
        "graphql.json",
        &graphql(&[issue(65, None, &[]), issue(66, None, &[])], &OPTIONS),
    );
    let out = s.sync(&[]);
    assert!(!out.status.success(), "{}", stderr(&out));
    assert!(
        stderr(&out).contains("[github] status_source"),
        "{}",
        stderr(&out)
    );
    assert!(s.proj.todos().is_empty(), "{:?}", s.proj.todos());
}

#[test]
fn a_project_without_a_source_reads_as_before() {
    let s = Synced::new(&format!("{RULES}{STATUSES}"), true);
    tracker(&s, issue(65, Some("Todo"), &[66]));
    let out = s.sync(&[]);
    assert!(out.status.success(), "{}", stderr(&out));
    let calls = s.calls();
    assert!(!calls.contains("planning-statuses"), "{calls}");
    assert!(!calls.contains("status {"), "{calls}");
}

#[test]
fn sync_reads_the_status_over_rest() {
    let s = Synced::new(
        &format!("{SOURCE}no_graphql = true\n{RULES}{STATUSES}"),
        false,
    );
    s.serve("rest_planning_statuses.json", PLANNING);
    s.serve(
        "rest_issues.json",
        r#"[{"number":65,"title":"Issue 65","state":"open","state_reason":null,
            "repository_url":"https://api.github.com/repos/o/r",
            "status":{"id":4,"name":"In progress","category":"started"}}]"#,
    );
    let out = s.sync(&[]);
    assert!(out.status.success(), "{}", stderr(&out));
    assert_eq!(s.todo_for("o/r#65").status.kind(), StatusKind::InProgress);
    assert!(!s.calls().contains("graphql"), "{}", s.calls());
}

#[test]
fn done_closes_with_one_status_write() {
    for events in ["", DONE_EVENT] {
        let s = pushing(events);
        serve_patch(&s, DONE_PATCH);
        let out = s.devkit(&["todo", "done", &ticket_id(&s)], &AGENT);
        assert!(out.status.success(), "{}", stderr(&out));
        let writes = patches(&s);
        assert_eq!(writes.len(), 1, "{writes:?}");
        assert!(writes[0].contains("-f status=Done"), "{writes:?}");
        assert!(s.mutations().is_empty(), "{:?}", s.mutations());
        assert_eq!(s.todo_for("o/r#65").status.kind(), StatusKind::Completed);
        assert_eq!(
            synced_status(&s, "o/r#65").as_deref(),
            Some("closed:completed")
        );
    }
}

#[test]
fn cancel_closes_as_not_planned() {
    let s = pushing(DONE_EVENT);
    serve_patch(
        &s,
        r#"{"number":65,"state":"closed","status":{"id":6,"name":"Not planned","category":"not_planned"}}"#,
    );
    let out = s.devkit(&["todo", "cancel", &ticket_id(&s)], &AGENT);
    assert!(out.status.success(), "{}", stderr(&out));
    let writes = patches(&s);
    assert_eq!(writes.len(), 1, "{writes:?}");
    assert!(writes[0].contains("-f status=Not planned"), "{writes:?}");
    assert_eq!(s.todo_for("o/r#65").status.kind(), StatusKind::Cancelled);
}

#[test]
fn an_open_todo_done_target_is_refused_before_any_write() {
    let s = pushing("\n[ticket.events.todo_done]\nto = \"In review\"\n");
    let out = s.devkit(&["todo", "done", &ticket_id(&s)], &AGENT);
    assert_eq!(out.status.code(), Some(1), "{}", stderr(&out));
    assert!(
        stderr(&out).contains("[ticket.events.todo_done] to") && stderr(&out).contains("In review"),
        "{}",
        stderr(&out)
    );
    assert!(patches(&s).is_empty(), "{:?}", s.calls());
    assert!(s.mutations().is_empty(), "{:?}", s.mutations());
    assert_eq!(s.todo_for("o/r#65").status.kind(), StatusKind::Pending);
}

#[test]
fn a_close_that_lands_elsewhere_changes_nothing() {
    let s = pushing(DONE_EVENT);
    serve_patch(
        &s,
        r#"{"number":65,"state":"open","status":{"id":3,"name":"Todo","category":"planned"}}"#,
    );
    let out = s.devkit(&["todo", "done", &ticket_id(&s)], &AGENT);
    assert_eq!(out.status.code(), Some(1), "{}", stderr(&out));
    assert!(
        stderr(&out).contains("Done") && stderr(&out).contains("Todo"),
        "{}",
        stderr(&out)
    );
    assert_eq!(s.todo_for("o/r#65").status.kind(), StatusKind::Pending);
}

#[test]
fn done_pushes_without_graphql() {
    let s = Synced::new(
        &format!("{SOURCE}no_graphql = true\n{PUSH}{RULES}{STATUSES}{DONE_EVENT}"),
        false,
    );
    s.serve("rest_planning_statuses.json", PLANNING);
    s.serve("rest_issues.json", &format!("[{REST_65_TODO}]"));
    s.serve("rest_issue_65.json", REST_65_TODO);
    let out = s.sync(&[]);
    assert!(out.status.success(), "{}", stderr(&out));
    serve_patch(&s, DONE_PATCH);
    let out = s.devkit(&["todo", "done", &ticket_id(&s)], &AGENT);
    assert!(out.status.success(), "{}", stderr(&out));
    assert_eq!(patches(&s).len(), 1, "{:?}", s.calls());
    assert!(!s.calls().contains("graphql"), "{}", s.calls());
    assert_eq!(s.todo_for("o/r#65").status.kind(), StatusKind::Completed);
}

/// Syncs issue 65, closed as completed, with `from` as the line in
/// `[ticket.events.todo_start]`.
fn closed_at_done(from: &str) -> Synced {
    let s = pushing(&format!(
        "\n[ticket.events.todo_start]\n{from}to = \"In progress\"\n"
    ));
    let mut closed = issue_json(
        65,
        json!({"name": "Done", "category": {"key": "completed", "state": "CLOSED"}}),
    );
    closed["state"] = json!("CLOSED");
    closed["stateReason"] = json!("COMPLETED");
    s.serve(
        "graphql.json",
        &graphql(&[closed.to_string(), at(66, None)], &OPTIONS),
    );
    let out = s.sync(&[]);
    assert!(out.status.success(), "{}", stderr(&out));
    s.serve(
        "rest_issue_65.json",
        r#"{"number":65,"title":"Issue 65","state":"closed","state_reason":"completed",
            "repository_url":"https://api.github.com/repos/o/r",
            "status":{"id":5,"name":"Done","category":"completed"}}"#,
    );
    serve_patch(
        &s,
        r#"{"number":65,"state":"open","status":{"id":4,"name":"In progress","category":"started"}}"#,
    );
    s
}

#[test]
fn an_overwriting_start_reopens_a_closed_issue() {
    let s = closed_at_done("");
    let out = s.devkit(
        &["todo", "start", "--overwrite-tracker", &ticket_id(&s)],
        &AGENT,
    );
    assert!(out.status.success(), "{}", stderr(&out));
    let writes = patches(&s);
    assert_eq!(writes.len(), 1, "{writes:?}");
    assert!(writes[0].contains("-f status=In progress"), "{writes:?}");
}

#[test]
fn a_plain_start_leaves_a_closed_issue_closed() {
    let s = closed_at_done("");
    let out = s.devkit(&["todo", "start", &ticket_id(&s)], &AGENT);
    assert!(out.status.success(), "{}", stderr(&out));
    assert!(patches(&s).is_empty(), "{:?}", s.calls());
    assert!(
        stderr(&out).contains("not in [ticket.events.todo_start] from"),
        "{}",
        stderr(&out)
    );
    assert_eq!(
        synced_status(&s, "o/r#65").as_deref(),
        Some("closed:completed")
    );
}

#[test]
fn a_start_from_the_closed_status_reopens_it() {
    let s = closed_at_done("from = [\"closed:completed\"]\n");
    let out = s.devkit(&["todo", "start", &ticket_id(&s)], &AGENT);
    assert!(out.status.success(), "{}", stderr(&out));
    let writes = patches(&s);
    assert_eq!(writes.len(), 1, "{writes:?}");
    assert!(writes[0].contains("-f status=In progress"), "{writes:?}");
}
