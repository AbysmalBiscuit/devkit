//! `workspace status` and `ticket dashboard` show a GitHub issue's own status,
//! over GraphQL and where GraphQL is refused.

#[path = "common/ghfake.rs"]
mod ghfake;

use std::path::Path;

use serde_json::{Value, json};

/// Config naming GitHub Issues as the tracker, which detection alone does not.
const GITHUB_TRACKER: &str = "\n[tracker]\nkind = \"github\"";

/// What `gh` reports when the server's issues have no `status` field.
const NO_STATUS_FIELD: &str = "gh: Field 'status' doesn't exist on type 'Issue'";

/// An issue on the table every test drives: its number, its native status as
/// name and category key (`None` for no status), and whether it is closed.
struct Issue {
    number: u64,
    status: Option<(&'static str, &'static str)>,
    closed: bool,
}

const ISSUES: [Issue; 6] = [
    Issue {
        number: 11,
        status: Some(("Backlog", "backlog")),
        closed: false,
    },
    Issue {
        number: 12,
        status: Some(("Todo", "planned")),
        closed: false,
    },
    Issue {
        number: 13,
        status: Some(("In review", "started")),
        closed: false,
    },
    Issue {
        number: 14,
        status: None,
        closed: false,
    },
    Issue {
        number: 15,
        status: Some(("Parked", "added_later")),
        closed: false,
    },
    Issue {
        number: 16,
        status: Some(("Done", "completed")),
        closed: true,
    },
];

fn git(dir: &Path, args: &[&str]) -> String {
    devkit_git::Git::fixture(dir)
        .args(args.iter().copied())
        .output()
        .unwrap_or_else(|e| panic!("git {args:?}: {e:#}"))
}

/// A bare `origin` holding the project's commit as `main`.
fn origin_with_main(fake: &ghfake::Fake) -> tempfile::TempDir {
    let origin = tempfile::tempdir().unwrap();
    git(origin.path(), &["init", "-q", "--bare"]);
    git(fake.project(), &[
        "remote",
        "add",
        "origin",
        origin.path().to_str().unwrap(),
    ]);
    git(fake.project(), &["checkout", "-q", "-B", "main"]);
    git(fake.project(), &["push", "-q", "origin", "HEAD:main"]);
    git(fake.project(), &["fetch", "-q", "origin"]);
    git(fake.project(), &["remote", "set-head", "origin", "main"]);
    origin
}

/// A project with one worktree per issue in `issues`, each on branch
/// `lev/<number>` under `wts/`, and a record naming the issue.
fn status_project(issues: &[Issue]) -> (ghfake::Fake, tempfile::TempDir) {
    let fake = ghfake::Fake::without_pr(GITHUB_TRACKER);
    let origin = origin_with_main(&fake);
    for issue in issues {
        let dir = fake.project().join("wts").join(issue.number.to_string());
        let branch = format!("lev/{}", issue.number);
        git(fake.project(), &[
            "worktree",
            "add",
            "-q",
            "-b",
            branch.as_str(),
            dir.to_str().unwrap(),
        ]);
        devkit_common::record::write(&dir, &devkit_common::record::IssueRecord {
            issue: issue.number.to_string(),
            slug: "fix".into(),
            ..Default::default()
        })
        .expect("write issue record");
    }
    (fake, origin)
}

fn graphql_status(status: Option<(&str, &str)>) -> Value {
    match status {
        Some((name, key)) => json!({ "name": name, "category": { "key": key } }),
        None => Value::Null,
    }
}

fn rest_status(status: Option<(&str, &str)>) -> Value {
    match status {
        Some((name, key)) => json!({ "id": 1, "name": name, "category": key }),
        None => Value::Null,
    }
}

/// The GraphQL node for `issue` as the `issue(number:)` batch reads it.
fn graphql_state(issue: &Issue) -> Value {
    json!({
        "number": issue.number,
        "state": if issue.closed { "CLOSED" } else { "OPEN" },
        "stateReason": issue.closed.then_some("COMPLETED"),
        "status": graphql_status(issue.status),
    })
}

/// The batched answer: `issues` under `i0`, `i1`, ... in order, and each
/// worktree's branch with no open PR under `b0`, `b1`, ...
fn status_graphql(issues: &[Issue]) -> String {
    let mut repository = serde_json::Map::new();
    for (k, issue) in issues.iter().enumerate() {
        repository.insert(format!("i{k}"), graphql_state(issue));
        repository.insert(format!("b{k}"), json!({ "totalCount": 0, "nodes": [] }));
    }
    json!({ "data": { "repository": repository } }).to_string()
}

/// The REST issue `issue` answers with, which carries its native status.
fn rest_issue(issue: &Issue) -> String {
    json!({
        "number": issue.number,
        "title": "An issue",
        "html_url": format!("https://github.com/o/r/issues/{}", issue.number),
        "body": "",
        "state": if issue.closed { "closed" } else { "open" },
        "state_reason": issue.closed.then_some("completed"),
        "assignees": [],
        "labels": [],
        "status": rest_status(issue.status),
    })
    .to_string()
}

/// The row of `workspace status` that names `branch`.
fn row<'a>(out: &'a str, branch: &str) -> &'a str {
    out.lines()
        .find(|line| line.contains(branch))
        .unwrap_or_else(|| panic!("no row for {branch} in:\n{out}"))
}

/// Each issue's row in `workspace status` names its native status, and an
/// issue with none reads as `Open`.
fn assert_status_rows(stdout: &str) {
    for (number, want) in [
        (11, "Backlog"),
        (12, "Todo"),
        (13, "In review"),
        (14, "Open"),
        (15, "Parked"),
        (16, "Done"),
    ] {
        let line = row(stdout, &format!("lev/{number}"));
        assert!(
            line.contains(want),
            "issue {number} should show {want}: {line}"
        );
    }
}

/// The chart legend names the statuses in band order, with the open count.
fn assert_stacked_statuses(stdout: &str) {
    let at = |name: &str| {
        stdout
            .find(name)
            .unwrap_or_else(|| panic!("{name} missing from:\n{stdout}"))
    };
    assert!(
        at("Backlog") < at("Todo") && at("Todo") < at("In review"),
        "statuses out of band order:\n{stdout}"
    );
    assert!(stdout.contains("open now: 3"), "{stdout}");
}

/// The dashboard's issue chart: from its heading through its `Total assigned:`
/// line. The PR tables before it differ between GraphQL and REST.
fn issue_chart(stdout: &str) -> &str {
    let from = stdout
        .find("My github issues by status")
        .unwrap_or_else(|| panic!("no issue chart in:\n{stdout}"));
    let at = stdout
        .find("Total assigned:")
        .unwrap_or_else(|| panic!("no Total assigned: line in:\n{stdout}"));
    let end = stdout[at..].find('\n').map_or(stdout.len(), |n| at + n + 1);
    &stdout[from..end]
}

/// One issue as the dashboard's assigned-issues query reads it.
fn dashboard_issue(number: u64, status: Option<(&str, &str)>, events: Value) -> Value {
    json!({
        "number": number,
        "createdAt": "2026-01-05T00:00:00Z",
        "state": "OPEN",
        "stateReason": null,
        "status": graphql_status(status),
        "timelineItems": {
            "pageInfo": { "hasNextPage": false, "endCursor": null },
            "nodes": events
        }
    })
}

fn dashboard_over_graphql(nodes: Vec<Value>) -> ghfake::Fake {
    let fake = ghfake::Fake::without_pr(GITHUB_TRACKER);
    fake.serve_graphql(
        &json!({ "data": { "viewer": { "login": "LevValle" }, "repository": { "issues": {
            "pageInfo": { "hasNextPage": false, "endCursor": null },
            "nodes": nodes
        } } } })
        .to_string(),
    );
    fake.answer("pr_search.json", "[]");
    fake
}

/// The assigned issues 11, 12 and 13 with their statuses, as GraphQL reports
/// them.
fn assigned_three_over_graphql() -> ghfake::Fake {
    dashboard_over_graphql(vec![
        dashboard_issue(11, Some(("Backlog", "backlog")), json!([])),
        dashboard_issue(12, Some(("Todo", "planned")), json!([])),
        dashboard_issue(13, Some(("In review", "started")), json!([])),
    ])
}

/// The assigned issues 11, 12 and 13 with their statuses, as REST reports them.
fn assigned_three_over_rest() -> ghfake::Fake {
    let fake = ghfake::Fake::without_pr(GITHUB_TRACKER);
    fake.refuse_graphql();
    fake.answer(
        "rest_issues.json",
        &json!([
            { "number": 11, "created_at": "2026-01-05T00:00:00Z", "state": "open",
              "state_reason": null, "status": rest_status(Some(("Backlog", "backlog"))) },
            { "number": 12, "created_at": "2026-01-05T00:00:00Z", "state": "open",
              "state_reason": null, "status": rest_status(Some(("Todo", "planned"))) },
            { "number": 13, "created_at": "2026-01-05T00:00:00Z", "state": "open",
              "state_reason": null, "status": rest_status(Some(("In review", "started"))) }
        ])
        .to_string(),
    );
    for n in [11, 12, 13] {
        fake.answer(&format!("rest_issue_{n}_events.json"), "[]");
    }
    fake.answer(
        "rest_search_issues.json",
        &json!({ "total_count": 0, "items": [] }).to_string(),
    );
    fake
}

#[test]
fn workspace_status_names_each_open_issues_own_status() {
    let (fake, _origin) = status_project(&ISSUES);
    fake.github_keys("status_source = \"issue\"");
    fake.serve_graphql(&status_graphql(&ISSUES));

    let out = fake.issue(&["status"]);
    let stdout = String::from_utf8_lossy(&out.stdout);

    assert!(out.status.success(), "{out:?}\n{}", fake.calls());
    assert_status_rows(&stdout);
}

#[test]
fn workspace_status_reads_the_same_statuses_over_rest() {
    let (graphql, _graphql_origin) = status_project(&ISSUES);
    graphql.github_keys("status_source = \"issue\"");
    graphql.serve_graphql(&status_graphql(&ISSUES));
    let (refused, _refused_origin) = status_project(&ISSUES);
    refused.github_keys("status_source = \"issue\"");
    refused.refuse_graphql();
    for issue in &ISSUES {
        refused.answer(
            &format!("rest_issue_{}.json", issue.number),
            &rest_issue(issue),
        );
    }

    let want = graphql.issue(&["status"]);
    let got = refused.issue(&["status"]);

    assert!(want.status.success(), "{want:?}\n{}", graphql.calls());
    assert!(got.status.success(), "{got:?}\n{}", refused.calls());
    let got_out = String::from_utf8_lossy(&got.stdout);
    assert_status_rows(&got_out);
    assert_eq!(
        got_out,
        String::from_utf8_lossy(&want.stdout),
        "{}",
        refused.calls()
    );
}

#[test]
fn workspace_status_keeps_open_under_the_project_source() {
    let (fake, _origin) = status_project(&ISSUES);
    fake.github_keys("status_source = \"project\"\nproject = \"o/3\"");
    fake.refuse_graphql();
    for issue in &ISSUES {
        fake.answer(
            &format!("rest_issue_{}.json", issue.number),
            &rest_issue(issue),
        );
    }

    let out = fake.issue(&["status"]);
    let stdout = String::from_utf8_lossy(&out.stdout);

    assert!(out.status.success(), "{out:?}\n{}", fake.calls());
    for number in [11, 12, 13, 14, 15] {
        let line = row(&stdout, &format!("lev/{number}"));
        assert!(
            line.contains("Open"),
            "issue {number} should show Open: {line}"
        );
    }
    assert!(!stdout.contains("Backlog"), "{stdout}");
}

#[test]
fn dashboard_stacks_the_statuses_in_their_bands() {
    let fake = assigned_three_over_graphql();

    let out = fake.issue(&["dashboard", "--no-cache"]);
    let stdout = String::from_utf8_lossy(&out.stdout);

    assert!(out.status.success(), "{out:?}\n{}", fake.calls());
    assert_stacked_statuses(&stdout);
}

#[test]
fn dashboard_reads_the_same_statuses_over_rest() {
    let graphql = assigned_three_over_graphql();
    let refused = assigned_three_over_rest();

    let want = graphql.issue(&["dashboard", "--no-cache"]);
    let got = refused.issue(&["dashboard", "--no-cache"]);

    assert!(want.status.success(), "{want:?}\n{}", graphql.calls());
    assert!(got.status.success(), "{got:?}\n{}", refused.calls());
    let got_out = String::from_utf8_lossy(&got.stdout);
    let want_out = String::from_utf8_lossy(&want.stdout);
    assert_stacked_statuses(&got_out);
    assert_eq!(
        issue_chart(&got_out),
        issue_chart(&want_out),
        "{}",
        refused.calls()
    );
}

#[test]
fn a_reopened_issue_sits_in_its_current_status() {
    let fake = dashboard_over_graphql(vec![dashboard_issue(
        13,
        Some(("In review", "started")),
        json!([
            { "__typename": "ClosedEvent", "createdAt": "2026-02-01T00:00:00Z",
              "stateReason": "COMPLETED" },
            { "__typename": "ReopenedEvent", "createdAt": "2026-03-01T00:00:00Z" }
        ]),
    )]);

    let out = fake.issue(&["dashboard", "--no-cache"]);
    let stdout = String::from_utf8_lossy(&out.stdout);

    assert!(out.status.success(), "{out:?}\n{}", fake.calls());
    assert!(stdout.contains("In review"), "{stdout}");
}

/// The dashboard over one unstatused issue, on a server that rejects the
/// status field: the query that asks for statuses fails, and the retry without
/// them reads the served answer.
fn dashboard_without_status_field() -> ghfake::Fake {
    let fake = dashboard_over_graphql(vec![dashboard_issue(11, None, json!([]))]);
    fake.answer("no_issue_status", NO_STATUS_FIELD);
    fake
}

#[test]
fn a_server_without_issue_statuses_shows_open() {
    let fake = dashboard_without_status_field();

    let out = fake.issue(&["dashboard", "--no-cache"]);
    let stdout = String::from_utf8_lossy(&out.stdout);
    let calls = fake.calls();

    assert!(out.status.success(), "{out:?}\n{calls}");
    assert!(stdout.contains("Open"), "{stdout}");
    assert!(stdout.contains("open now: 1"), "{stdout}");
    assert_eq!(calls.matches("filterBy: { assignee").count(), 2, "{calls}");
    assert_eq!(calls.matches("status { name").count(), 1, "{calls}");
}

#[test]
fn the_missing_status_field_is_reported_for_an_explicit_source() {
    let fake = dashboard_without_status_field();
    fake.github_keys("status_source = \"issue\"");

    let out = fake.issue(&["dashboard", "--no-cache"]);
    let stdout = String::from_utf8_lossy(&out.stdout);
    let stderr = String::from_utf8_lossy(&out.stderr);

    assert!(stderr.contains("[github] status_source"), "{stderr}");
    assert!(stdout.contains("open now: 1"), "{stdout}");
}

#[test]
fn the_missing_status_field_is_reported_over_rest() {
    let issues = &ISSUES[..2];
    let (fake, _origin) = status_project(issues);
    fake.github_keys("status_source = \"issue\"");
    fake.refuse_graphql();
    for issue in issues {
        let mut body: Value = serde_json::from_str(&rest_issue(issue)).unwrap();
        body.as_object_mut().unwrap().remove("status");
        fake.answer(
            &format!("rest_issue_{}.json", issue.number),
            &body.to_string(),
        );
    }

    let out = fake.issue(&["status"]);
    let stdout = String::from_utf8_lossy(&out.stdout);
    let stderr = String::from_utf8_lossy(&out.stderr);

    assert!(out.status.success(), "{out:?}\n{}", fake.calls());
    assert_eq!(
        stderr.matches("[github] status_source").count(),
        1,
        "{stderr}"
    );
    for issue in issues {
        let line = row(&stdout, &format!("lev/{}", issue.number));
        assert!(line.contains("Open"), "{line}");
    }
}
