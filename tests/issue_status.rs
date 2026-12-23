//! `devkit ticket event` and `devkit doctor` with a GitHub issue's own status
//! as the status source, driven end to end against the fake `gh`.

#[path = "common/ghfake.rs"]
mod ghfake;

const GITHUB: &str = "[tracker]\nkind = \"github\"\n";
const ISSUE_SOURCE: &str = "status_source = \"issue\"";

const PLANNING_STATUSES: &str = r#"[
  {"id":0,"name":"Draft","category":"backlog"},
  {"id":2,"name":"Backlog","category":"backlog"},
  {"id":3,"name":"Todo","category":"planned"},
  {"id":4,"name":"In progress","category":"started"},
  {"id":8,"name":"In review","category":"started"},
  {"id":5,"name":"Done","category":"completed"},
  {"id":6,"name":"Not planned","category":"not_planned"},
  {"id":7,"name":"Duplicate","category":"duplicate"}
]"#;

const BOARD: &str = r#"{"data":{"repositoryOwner":{"projectV2":{"id":"PVT_3","field":{"id":"F","options":[
  {"id":"a","name":"Todo"},{"id":"b","name":"In progress"},{"id":"c","name":"In review"}]}}}}}"#;

/// The body of issue 65 with `status` as its native status, in `state`.
fn issue_body(status: Option<&str>, state: &str, state_reason: Option<&str>) -> String {
    let status =
        status.map(|name| serde_json::json!({ "id": 4, "name": name, "category": "started" }));
    serde_json::json!({
        "number": 65,
        "title": "An issue",
        "state": state,
        "state_reason": state_reason,
        "status": status,
    })
    .to_string()
}

/// A `[tracker] kind = "github"` project with `events` configured, `keys`
/// under `[github]`, the planning statuses answered, and a worktree for 65.
fn issue_source(keys: &str, events: &str) -> ghfake::Fake {
    let gh = ghfake::Fake::without_pr(&format!("{GITHUB}{events}"));
    gh.github_keys(keys);
    gh.record_issue("65");
    gh.answer("rest_planning_statuses.json", PLANNING_STATUSES);
    gh
}

/// The status query's answer for issue 65 in project 3: its item there holds
/// `current`, or it has no item there when `current` is `None`.
fn status_answer(current: Option<&str>) -> String {
    let item = current.map(|name| {
        serde_json::json!({
            "id": "PVTI_3",
            "project": { "id": "PVT_3", "number": 3 },
            "fieldValueByName": { "name": name, "optionId": "opt" },
        })
    });
    serde_json::json!({ "data": {
        "repository": { "issue": { "id": "I_65", "projectItems": { "nodes": item.into_iter().collect::<Vec<_>>() } } },
        "repositoryOwner": { "projectV2": { "id": "PVT_3", "field": {
            "id": "PVTSSF_status",
            "options": [
                { "id": "opt_todo", "name": "Todo" },
                { "id": "opt_doing", "name": "In progress" },
                { "id": "opt_review", "name": "In review" },
            ],
        } } },
    } })
    .to_string()
}

fn stderr(out: &std::process::Output) -> String {
    String::from_utf8_lossy(&out.stderr).into_owned()
}

fn graphql_calls(gh: &ghfake::Fake) -> Vec<String> {
    gh.calls()
        .lines()
        .filter(|l| l.starts_with("api graphql"))
        .map(String::from)
        .collect()
}

fn patch_calls(gh: &ghfake::Fake) -> Vec<String> {
    gh.calls()
        .lines()
        .filter(|l| l.contains("PATCH"))
        .map(String::from)
        .collect()
}

/// The `ticket_events` or `status_source` row of `devkit doctor --json`, if
/// there is one with `key`.
fn row(gh: &ghfake::Fake, key: &str) -> Option<serde_json::Value> {
    let out = gh.devkit_here(&["doctor", "--json"]);
    let rows: serde_json::Value = serde_json::from_slice(&out.stdout).unwrap_or_else(|e| {
        panic!(
            "doctor --json: {e}\n{}",
            String::from_utf8_lossy(&out.stdout)
        )
    });
    rows.as_array()
        .unwrap()
        .iter()
        .find(|r| r["key"] == key)
        .cloned()
}

fn detail(row: &serde_json::Value) -> &str {
    row["detail"].as_str().unwrap_or_default()
}

#[test]
fn start_moves_the_issues_own_status_without_graphql() {
    let gh = issue_source(
        &format!("{ISSUE_SOURCE}\nno_graphql = true"),
        "[ticket.events.start]\nfrom = [\"Todo\"]\nto = \"in progress\"\n",
    );
    gh.answer(
        "rest_issue_65.json",
        &issue_body(Some("Todo"), "open", None),
    );
    gh.answer(
        "rest_issue_65_patch.json",
        &issue_body(Some("In progress"), "open", None),
    );
    let out = gh.issue(&["event", "start"]);
    assert!(out.status.success(), "{}", stderr(&out));
    assert!(
        stderr(&out).contains("moved 65: Todo -> "),
        "{}",
        stderr(&out)
    );
    let patches = patch_calls(&gh);
    assert_eq!(patches.len(), 1, "{}", gh.calls());
    assert!(
        patches[0].trim_end().ends_with("status=In progress"),
        "{}",
        patches[0]
    );
    assert!(!gh.calls().contains("graphql"), "{}", gh.calls());
}

#[test]
fn an_issue_with_no_status_matches_the_empty_name() {
    let gh = issue_source(
        ISSUE_SOURCE,
        "[ticket.events.start]\nfrom = [\"\"]\nto = \"In progress\"\n",
    );
    gh.answer("rest_issue_65.json", &issue_body(None, "open", None));
    gh.answer(
        "rest_issue_65_patch.json",
        &issue_body(Some("In progress"), "open", None),
    );
    let out = gh.issue(&["event", "start"]);
    assert!(out.status.success(), "{}", stderr(&out));
    assert!(stderr(&out).contains("(none)"), "{}", stderr(&out));
    assert_eq!(patch_calls(&gh).len(), 1, "{}", gh.calls());
}

#[test]
fn a_write_that_lands_on_another_status_fails_naming_both() {
    let gh = issue_source(
        ISSUE_SOURCE,
        "[ticket.events.start]\nfrom = [\"Todo\"]\nto = \"In progress\"\n",
    );
    gh.answer(
        "rest_issue_65.json",
        &issue_body(Some("Todo"), "open", None),
    );
    gh.answer(
        "rest_issue_65_patch.json",
        &issue_body(Some("Todo"), "open", None),
    );
    let out = gh.issue(&["event", "start"]);
    assert!(!out.status.success(), "{}", stderr(&out));
    assert!(
        stderr(&out).contains("In progress") && stderr(&out).contains("Todo"),
        "{}",
        stderr(&out)
    );
}

#[test]
fn star_leaves_a_closed_issue_closed() {
    let gh = issue_source(
        ISSUE_SOURCE,
        "[ticket.events.pr_open]\nfrom = [\"*\"]\nto = \"In review\"\n",
    );
    gh.answer(
        "rest_issue_65.json",
        &issue_body(Some("Done"), "closed", Some("completed")),
    );
    let out = gh.issue(&["event", "pr_open"]);
    assert!(out.status.success(), "{}", stderr(&out));
    assert!(
        stderr(&out).contains("65 is Done, not in [ticket.events.pr_open] from"),
        "{}",
        stderr(&out)
    );
    assert!(patch_calls(&gh).is_empty(), "{}", gh.calls());
}

#[test]
fn a_from_that_names_the_closed_status_reopens_it() {
    let gh = issue_source(
        ISSUE_SOURCE,
        "[ticket.events.pr_open]\nfrom = [\"Done\"]\nto = \"In review\"\n",
    );
    gh.answer(
        "rest_issue_65.json",
        &issue_body(Some("Done"), "closed", Some("completed")),
    );
    gh.answer(
        "rest_issue_65_patch.json",
        &issue_body(Some("In review"), "open", None),
    );
    let out = gh.issue(&["event", "pr_open"]);
    assert!(out.status.success(), "{}", stderr(&out));
    assert_eq!(patch_calls(&gh).len(), 1, "{}", gh.calls());
}

#[test]
fn duplicate_cannot_be_a_target() {
    let gh = issue_source(
        ISSUE_SOURCE,
        "[ticket.events.pr_open]\nto = \"Duplicate\"\n",
    );
    gh.answer(
        "rest_issue_65.json",
        &issue_body(Some("Todo"), "open", None),
    );
    let out = gh.issue(&["event", "pr_open"]);
    assert!(!out.status.success(), "{}", stderr(&out));
    assert!(
        stderr(&out).contains("[ticket.events.pr_open] to")
            && stderr(&out).contains("original issue"),
        "{}",
        stderr(&out)
    );
    assert!(patch_calls(&gh).is_empty(), "{}", gh.calls());
}

#[test]
fn an_unknown_target_lists_the_statuses() {
    let gh = issue_source(
        ISSUE_SOURCE,
        "[ticket.events.start]\nfrom = [\"Todo\"]\nto = \"Shipping\"\n",
    );
    gh.answer(
        "rest_issue_65.json",
        &issue_body(Some("Todo"), "open", None),
    );
    let out = gh.issue(&["event", "start"]);
    assert!(!out.status.success(), "{}", stderr(&out));
    assert!(
        stderr(&out).contains("Shipping") && stderr(&out).contains("Backlog, Todo"),
        "{}",
        stderr(&out)
    );
    assert!(patch_calls(&gh).is_empty(), "{}", gh.calls());
}

#[test]
fn a_failure_on_the_issue_source_leaves_the_project_alone() {
    let gh = ghfake::Fake::without_pr(&format!(
        "{GITHUB}[ticket.events.start]\nfrom = [\"Todo\"]\nto = \"In progress\"\n"
    ));
    gh.github_keys("project = 3\nstatus_source = \"issue\"");
    gh.record_issue("65");
    gh.answer(
        "rest_issue_65.json",
        &issue_body(Some("Todo"), "open", None),
    );
    let out = gh.issue(&["event", "start"]);
    assert!(!out.status.success(), "{}", stderr(&out));
    assert!(stderr(&out).contains("status_source"), "{}", stderr(&out));
    assert!(!gh.calls().contains("graphql"), "{}", gh.calls());
    assert!(patch_calls(&gh).is_empty(), "{}", gh.calls());
}

#[test]
fn a_project_without_a_source_asks_nothing_of_the_issue() {
    let gh = ghfake::Fake::without_pr(&format!(
        "{GITHUB}[ticket.events.start]\nfrom = [\"Todo\"]\nto = \"In progress\"\n"
    ));
    gh.github_keys("project = 3");
    gh.record_issue("65");
    gh.serve_graphql(&status_answer(Some("Todo")));
    gh.serve_mutation("{\"data\":{}}");
    let out = gh.issue(&["event", "start"]);
    assert!(out.status.success(), "{}", stderr(&out));
    let calls = gh.calls();
    assert!(!calls.contains("planning-statuses"), "{calls}");
    assert!(!calls.contains("PATCH"), "{calls}");
    assert!(
        graphql_calls(&gh).iter().all(|c| !c.contains("status {")),
        "{calls}"
    );
}

#[test]
fn the_project_source_without_a_project_names_the_key() {
    let gh = ghfake::Fake::without_pr(&format!(
        "{GITHUB}[ticket.events.start]\nto = \"In progress\"\n"
    ));
    gh.github_keys("status_source = \"project\"");
    gh.record_issue("65");
    let out = gh.issue(&["event", "start"]);
    assert!(!out.status.success(), "{}", stderr(&out));
    assert!(
        stderr(&out).contains("[github] project"),
        "{}",
        stderr(&out)
    );
    assert!(gh.calls().is_empty(), "{}", gh.calls());
}

#[test]
fn doctor_names_the_issue_source() {
    let gh = issue_source(
        ISSUE_SOURCE,
        "[ticket.events.start]\nfrom = [\"\", \"Todo\"]\nto = \"In progress\"\n",
    );
    let source = row(&gh, "status_source").expect("a status_source row");
    assert_eq!(source["status"], "ok", "{source}");
    assert!(detail(&source).contains("issue"), "{source}");
    let events = row(&gh, "ticket_events").expect("a ticket_events row");
    assert_eq!(events["status"], "ok", "{events}");

    let gh = ghfake::Fake::without_pr(&format!(
        "{GITHUB}[ticket.events.start]\nfrom = [\"\", \"Todo\"]\nto = \"In progress\"\n"
    ));
    gh.github_keys("project = 3");
    gh.serve_graphql(BOARD);
    let source = row(&gh, "status_source").expect("a status_source row");
    assert!(detail(&source).contains("project"), "{source}");
}

#[test]
fn doctor_reports_a_status_the_source_lacks() {
    let gh = issue_source(ISSUE_SOURCE, "[ticket.events.start]\nto = \"Shipping\"\n");
    let events = row(&gh, "ticket_events").expect("a ticket_events row");
    assert_eq!(events["status"], "invalid", "{events}");
    assert!(
        detail(&events).contains("Shipping")
            && detail(&events).contains("[ticket.events.start] to"),
        "{events}"
    );

    let gh = issue_source(
        ISSUE_SOURCE,
        "[ticket.events.start]\nfrom = [\"Shipping\"]\nto = \"In progress\"\n",
    );
    let events = row(&gh, "ticket_events").expect("a ticket_events row");
    assert_eq!(events["status"], "invalid", "{events}");
    assert!(
        detail(&events).contains("[ticket.events.start] from"),
        "{events}"
    );
}

#[test]
fn doctor_reports_a_target_no_event_can_reach() {
    let gh = issue_source(
        ISSUE_SOURCE,
        "[ticket.events.pr_open]\nto = \"Duplicate\"\n",
    );
    let events = row(&gh, "ticket_events").expect("a ticket_events row");
    assert_eq!(events["status"], "invalid", "{events}");
    assert!(detail(&events).contains("original issue"), "{events}");
}
