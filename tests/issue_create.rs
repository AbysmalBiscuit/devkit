//! `devkit ticket create` and `devkit ticket edit` render the issue templates
//! and write the result through GitHub's REST API: directly with a token, else
//! through `gh api`. `issue_create_linear.rs` covers Linear.

#[path = "common/ghfake.rs"]
mod ghfake;

/// How the fake `gh` logs the create of an issue, and an edit of issue 7.
const CREATE: &str = "--method POST repos/o/r/issues -f";
const EDIT: &str = "--method PATCH repos/o/r/issues/7 -";

const TEMPLATES: &str = r#"
[templates]
issue_body = """
{{ input }}
Title: {{ issue_title }}

## Acceptance criteria
{{ acceptance }}
"""

[templates.variables]
acceptance = { required = "agents", description = "observable outcomes that mean the issue is done" }
"#;

fn fake(kind: &str) -> ghfake::Fake {
    ghfake::Fake::without_pr(&format!("[tracker]\nkind = \"{kind}\"\n{TEMPLATES}"))
}

fn stderr(out: &std::process::Output) -> String {
    String::from_utf8_lossy(&out.stderr).into_owned()
}

#[test]
fn a_missing_required_arg_is_refused_before_gh_runs() {
    let fake = fake("github");
    let out = fake.issue(&["create", "--title", "T"]);
    assert!(!out.status.success());
    assert!(stderr(&out).contains("acceptance"), "{}", stderr(&out));
    assert!(
        !fake.calls().contains(CREATE),
        "gh must not run: {}",
        fake.calls()
    );
}

#[test]
fn create_passes_the_rendered_text_to_gh() {
    let fake = fake("github");
    let out = fake.issue(&["create", "--title", "T", "--arg", "acceptance=A"]);
    assert!(out.status.success(), "{}", stderr(&out));
    let stdout = String::from_utf8_lossy(&out.stdout);
    assert!(
        stdout.contains("https://github.com/o/r/issues/42"),
        "{stdout}"
    );
    let calls = fake.calls();
    assert!(calls.contains(CREATE), "{calls}");
    assert!(calls.contains("-f title=T"), "{calls}");
    assert!(calls.contains("## Acceptance criteria"), "{calls}");
}

#[test]
fn a_none_tracker_is_refused() {
    let fake = fake("none");
    for args in [
        &["create", "--title", "T", "--arg", "acceptance=A"][..],
        &["edit", "7", "--body", "B", "--arg", "acceptance=A"][..],
    ] {
        let out = fake.issue(args);
        assert!(!out.status.success(), "{args:?}");
        assert!(stderr(&out).contains("[tracker] kind"), "{}", stderr(&out));
    }
    assert!(fake.calls().is_empty(), "{}", fake.calls());
}

#[test]
fn edit_replaces_the_body_with_the_rendered_template() {
    let fake = fake("github");
    fake.serve_issue("the old body");
    let out = fake.issue(&["edit", "7", "--body", "B", "--arg", "acceptance=A"]);
    assert!(out.status.success(), "{}", stderr(&out));
    let calls = fake.calls();
    assert!(
        calls.contains("--method PATCH repos/o/r/issues/7 -f body=B\nTitle: An issue\n\n## Acceptance criteria\nA"),
        "{calls}"
    );
    assert!(!calls.contains("-f title="), "the title is kept: {calls}");
}

#[test]
fn edit_with_a_title_replaces_it_with_the_rendered_title() {
    let fake = fake("github");
    let out = fake.issue(&[
        "edit",
        "7",
        "--title",
        "T",
        "--body",
        "B",
        "--arg",
        "acceptance=A",
    ]);
    assert!(out.status.success(), "{}", stderr(&out));
    let calls = fake.calls();
    assert!(
        calls.contains("--method PATCH repos/o/r/issues/7 -f body=B\nTitle: T\n"),
        "{calls}"
    );
    assert!(calls.contains("-f title=T"), "{calls}");
}

#[test]
fn a_title_only_edit_asks_only_for_what_the_title_reads() {
    let fake = fake("github");
    let out = fake.issue(&["edit", "7", "--title", "T"]);
    assert!(out.status.success(), "{}", stderr(&out));
    let calls = fake.calls();
    assert!(
        calls.contains("--method PATCH repos/o/r/issues/7 -f title=T"),
        "{calls}"
    );
    assert!(!calls.contains("-f body="), "{calls}");
}

#[test]
fn edit_refuses_a_missing_required_arg_before_gh_runs() {
    let fake = fake("github");
    fake.serve_issue("the old body");
    let out = fake.issue(&["edit", "7", "--body", "B"]);
    assert!(!out.status.success());
    assert!(stderr(&out).contains("acceptance"), "{}", stderr(&out));
    assert!(!fake.calls().contains(EDIT), "{}", fake.calls());
}

/// The `ticket_title` of `references/templates.md`, which refuses an input
/// that already carries a type prefix and a `type` outside its list.
const REFUSING_TITLE: &str = r#"
[tracker]
kind = "github"

[templates]
ticket_title = """
{%- set head = input | split(":") | first -%}
{%- if ":" in input and " " not in head -%}
  {{ fail("--title starts with the prefix `" ~ head ~ ":`. Pass the description alone, and the type as --arg type=...") }}
{%- endif -%}
{%- if type not in ["feat", "fix", "docs", "refactor", "test", "chore"] -%}
  {{ fail("`" ~ type ~ "` is not a Conventional Commits type") }}
{%- endif -%}
{{ type }}: {{ input }}"""

[templates.variables]
type = { default = "fix" }
"#;

#[test]
fn a_template_that_calls_fail_refuses_the_create_before_gh_runs() {
    let fake = ghfake::Fake::without_pr(REFUSING_TITLE);
    for (args, message) in [
        (
            &["create", "--title", "fix(web): a thing"][..],
            "--title starts with the prefix `fix(web):`",
        ),
        (
            &["create", "--title", "a thing", "--arg", "type=bug"][..],
            "`bug` is not a Conventional Commits type",
        ),
    ] {
        let out = fake.issue(args);
        assert!(!out.status.success(), "{args:?}");
        assert!(stderr(&out).contains(message), "{}", stderr(&out));
    }
    assert!(
        !fake.calls().contains(CREATE),
        "gh must not run: {}",
        fake.calls()
    );
}

#[test]
fn render_reports_a_template_that_calls_fail() {
    let fake = ghfake::Fake::without_pr(REFUSING_TITLE);
    let out = fake.issue(&["render", "--title", "fix(web): a thing"]);
    assert!(!out.status.success());
    assert!(out.stdout.is_empty(), "nothing rendered");
    assert!(
        stderr(&out).contains("--title starts with the prefix `fix(web):`"),
        "{}",
        stderr(&out)
    );
}

#[test]
fn create_prints_the_title_it_wrote_beside_the_url() {
    let fake = ghfake::Fake::without_pr(REFUSING_TITLE);
    let out = fake.issue(&["create", "--title", "a thing"]);
    assert!(out.status.success(), "{}", stderr(&out));
    assert_eq!(
        String::from_utf8_lossy(&out.stdout).trim_end(),
        "https://github.com/o/r/issues/42\tfix: a thing"
    );
}

#[test]
fn edit_prints_the_title_it_wrote_beside_the_url() {
    let fake = ghfake::Fake::without_pr(REFUSING_TITLE);
    let out = fake.issue(&["edit", "7", "--title", "a thing"]);
    assert!(out.status.success(), "{}", stderr(&out));
    assert_eq!(
        String::from_utf8_lossy(&out.stdout).trim_end(),
        "https://github.com/o/r/issues/7\tfix: a thing"
    );
}

const FIELDS: &str = r#"
[tracker]
kind = "github"

[templates]
ticket_body = """
{{ input }}
Priority: {{ priority }}
"""

[ticket.fields.github.priority]
type   = "enum"
where  = { project_field = "PVTSSF_p", name = "Priority" }
values = [{ name = "P0", id = "opt_p0" }, { name = "P1", id = "opt_p1" }]
level  = "warning"
"#;

/// A project declaring [`FIELDS`] on `[github] project` 1.
fn fields_fake() -> ghfake::Fake {
    let fake = ghfake::Fake::without_pr(FIELDS);
    fake.github_keys("project = 1");
    fake
}

fn json_body(out: &std::process::Output) -> String {
    let v: serde_json::Value = serde_json::from_slice(&out.stdout).expect("render prints JSON");
    v["body"].as_str().expect("a body").to_string()
}

#[test]
fn a_field_the_body_reads_is_not_required_by_the_template() {
    let fake = fields_fake();
    let out = fake.issue_as("agent", &["render", "--title", "T"]);
    assert!(out.status.success(), "{}", stderr(&out));
    assert!(
        json_body(&out).contains("Priority: \n"),
        "{}",
        json_body(&out)
    );
}

#[test]
fn a_given_field_reaches_the_body() {
    let fake = fields_fake();
    let out = fake.issue_as("agent", &["render", "--title", "T", "--arg", "priority=p1"]);
    assert!(out.status.success(), "{}", stderr(&out));
    assert!(
        json_body(&out).contains("Priority: P1\n"),
        "{}",
        json_body(&out)
    );
}

#[test]
fn an_undeclared_arg_is_still_refused() {
    let fake = fields_fake();
    let out = fake.issue_as("agent", &["render", "--title", "T", "--arg", "nope=1"]);
    assert!(!out.status.success());
    assert!(stderr(&out).contains("nope"), "{}", stderr(&out));
}

#[test]
fn none_on_an_undeclared_field_is_refused() {
    let fake = fields_fake();
    let out = fake.issue_as("agent", &["create", "--title", "T", "--none", "nope"]);
    assert!(!out.status.success());
    assert!(stderr(&out).contains("--none nope"), "{}", stderr(&out));
    assert!(!fake.calls().contains(CREATE), "{}", fake.calls());
}

const WRITES: &str = r#"
[tracker]
kind = "github"

[ticket.fields.github.labels]
type   = "enum"
list   = true
where  = "labels"
values = [{ name = "bug", id = "bug" }, { name = "Enhancement", id = "enhancement" }, { name = "a", id = "a" }, { name = "b", id = "b" }]

[ticket.fields.github.assignee]
type  = "user"
where = "assignees"

[ticket.fields.github.milestone]
type   = "enum"
where  = "milestone"
values = [{ name = "v1", id = "v1.0" }]

[ticket.fields.github.priority]
type       = "enum"
where      = { project_field = "PVTSSF_p", name = "Priority" }
values     = [{ name = "P0", id = "opt_p0" }, { name = "P1", id = "opt_p1" }]
level      = "error"
allow_none = false

[ticket.fields.github.estimate]
type  = "number"
where = { project_field = "PVTF_e", name = "Estimate" }

[ticket.fields.github.type]
type   = "enum"
where  = "issue_type"
values = [{ name = "Bug", id = "IT_bug" }]

[ticket.fields.github.parent]
type  = "issue"
where = "parent"

[ticket.fields.github.blocked_by]
type  = "issue"
list  = true
where = "blocked_by"
"#;

fn writes_fake() -> ghfake::Fake {
    let fake = ghfake::Fake::without_pr(WRITES);
    fake.github_keys("project = 3");
    fake
}

/// A read of issue `n` as GitHub answers it: `issue` holds the issue's own
/// fields, and `items` its project items.
fn issue_read(n: u64, issue: serde_json::Value, items: serde_json::Value) -> String {
    let mut i = serde_json::json!({
        "id": format!("I_{n}"),
        "labels": { "nodes": [] },
        "assignees": { "nodes": [] },
        "milestone": null,
        "issueType": null,
        "parent": null,
        "blockedBy": { "nodes": [] },
        "projectItems": { "nodes": items },
    });
    for (k, v) in issue.as_object().unwrap() {
        i[k] = v.clone();
    }
    serde_json::json!({ "data": {
        "repository": {
            "issue": i,
            "ref12": { "id": "I_12" },
            "ref13": { "id": "I_13" },
            "ref14": { "id": "I_14" },
        },
        "repositoryOwner": { "projectV2": { "id": "PVT_3" } },
    }})
    .to_string()
}

fn item(values: serde_json::Value) -> serde_json::Value {
    serde_json::json!([{
        "id": "PVTI_1",
        "project": { "id": "PVT_3", "number": 3 },
        "fieldValues": { "nodes": values },
    }])
}

const MUTATED: &str = r#"{"data":{
  "addProjectV2ItemById":{"item":{"id":"PVTI_1"}},
  "updateProjectV2ItemFieldValue":{"projectV2Item":{"id":"PVTI_1"}},
  "clearProjectV2ItemFieldValue":{"projectV2Item":{"id":"PVTI_1"}},
  "updateIssueIssueType":{"issue":{"id":"I_42"}},
  "addSubIssue":{"issue":{"id":"I_12"}},
  "addBlockedBy":{"issue":{"id":"I_42"}}
}}"#;

fn after_create() -> String {
    issue_read(
        42,
        serde_json::json!({
            "labels": { "nodes": [{ "name": "bug" }, { "name": "enhancement" }] },
            "assignees": { "nodes": [{ "login": "LevValle" }] },
            "milestone": { "title": "v1.0" },
            "issueType": { "id": "IT_bug", "name": "Bug" },
            "parent": { "id": "I_12", "number": 12 },
            "blockedBy": { "nodes": [{ "id": "I_13", "number": 13 }, { "id": "I_14", "number": 14 }] },
        }),
        item(serde_json::json!([
            { "optionId": "opt_p1", "field": { "id": "PVTSSF_p" } },
            { "number": 3.0, "field": { "id": "PVTF_e" } },
        ])),
    )
}

const CREATE_ALL: &[&str] = &[
    "create",
    "--title",
    "T",
    "--arg",
    "labels=bug, enhancement",
    "--arg",
    "assignee=lev",
    "--arg",
    "milestone=v1",
    "--arg",
    "priority=p1",
    "--arg",
    "estimate=3",
    "--arg",
    "type=bug",
    "--arg",
    "parent=12",
    "--arg",
    "blocked_by=13,#14",
];

#[test]
fn create_writes_every_field_and_reads_it_back() {
    let fake = writes_fake();
    fake.serve_graphql_nth(
        1,
        &issue_read(42, serde_json::json!({}), serde_json::json!([])),
    );
    fake.serve_graphql_nth(2, &after_create());
    fake.serve_mutation(MUTATED);
    let out = fake.issue_as("agent", CREATE_ALL);
    assert!(out.status.success(), "{}", stderr(&out));
    let stdout = String::from_utf8_lossy(&out.stdout);
    assert!(
        stdout.contains("https://github.com/o/r/issues/42"),
        "{stdout}"
    );
    let calls = fake.calls();
    for flag in [
        "-f assignees[]=LevValle",
        "-f labels[]=bug -f labels[]=enhancement",
        "-F milestone=1",
    ] {
        assert!(calls.contains(flag), "{flag}: {calls}");
    }
    for written in [
        "addProjectV2ItemById(input: {projectId: \"PVT_3\", contentId: \"I_42\"})",
        "singleSelectOptionId: \"opt_p1\"",
        "fieldId: \"PVTF_e\", value: {number: 3}",
        "updateIssueIssueType(input: {issueId: \"I_42\", issueTypeId: \"IT_bug\"})",
        "addSubIssue(input: {issueId: \"I_12\", subIssueId: \"I_42\", replaceParent: true})",
        "addBlockedBy(input: {issueId: \"I_42\", blockingIssueId: \"I_13\"})",
        "addBlockedBy(input: {issueId: \"I_42\", blockingIssueId: \"I_14\"})",
    ] {
        assert!(calls.contains(written), "missing {written}: {calls}");
    }
    assert_eq!(
        calls.matches("api graphql").count() - calls.matches("query=mutation").count(),
        2,
        "one read before the writes, one after: {calls}"
    );
}

#[test]
fn a_missing_error_field_refuses_before_gh_runs() {
    let fake = writes_fake();
    let out = fake.issue_as("agent", &["create", "--title", "T"]);
    assert!(!out.status.success());
    let err = stderr(&out);
    assert!(err.contains("priority") && err.contains("P0, P1"), "{err}");
    assert!(!fake.calls().contains(CREATE), "{}", fake.calls());
}

#[test]
fn a_failed_project_add_prints_the_url_and_the_field() {
    let fake = writes_fake();
    fake.fail_graphql(
        "gh: Your token has not been granted the required scopes to execute this query \
         (INSUFFICIENT_SCOPES)",
    );
    let out = fake.issue_as("agent", &[
        "create",
        "--title",
        "T",
        "--arg",
        "labels=bug",
        "--arg",
        "priority=P1",
    ]);
    assert!(!out.status.success());
    let stdout = String::from_utf8_lossy(&out.stdout);
    assert!(
        stdout.contains("https://github.com/o/r/issues/42"),
        "{stdout}"
    );
    let err = stderr(&out);
    assert!(
        err.contains("priority")
            && err.contains("gh auth refresh -s project")
            && err.contains("ticket edit 42"),
        "{err}"
    );
    assert_eq!(fake.calls().matches(CREATE).count(), 1);
}

#[test]
fn an_ambiguous_create_failure_says_to_search_before_retrying() {
    let fake = writes_fake();
    fake.create_fails("Post \"https://api.github.com/graphql\": net/http: timeout");
    let out = fake.issue_as("agent", &[
        "create",
        "--title",
        "Fix it",
        "--arg",
        "priority=P1",
    ]);
    assert!(!out.status.success());
    let err = stderr(&out);
    assert!(
        err.contains("may have been created") && err.contains("Fix it"),
        "{err}"
    );
}

#[test]
fn a_read_back_mismatch_names_the_field() {
    let fake = writes_fake();
    fake.serve_graphql_nth(
        1,
        &issue_read(42, serde_json::json!({}), serde_json::json!([])),
    );
    fake.serve_graphql_nth(
        2,
        &issue_read(
            42,
            serde_json::json!({}),
            item(serde_json::json!([{ "optionId": "opt_p0", "field": { "id": "PVTSSF_p" } }])),
        ),
    );
    fake.serve_mutation(MUTATED);
    let out = fake.issue_as("agent", &["create", "--title", "T", "--arg", "priority=P1"]);
    assert!(!out.status.success());
    let err = stderr(&out);
    assert!(err.contains("priority") && err.contains("P0"), "{err}");
}

#[test]
fn a_rejected_id_names_the_field_and_its_declaration() {
    let fake = writes_fake();
    fake.serve_graphql(&issue_read(
        42,
        serde_json::json!({}),
        serde_json::json!([]),
    ));
    fake.serve_mutation(MUTATED);
    fake.serve_mutation_nth(
        2,
        r#"{"data":{"updateProjectV2ItemFieldValue":null},
            "errors":[{"type":"NOT_FOUND","message":"Could not resolve to a node with the global id of 'opt_p1'"}]}"#,
    );
    let out = fake.issue_as("agent", &["create", "--title", "T", "--arg", "priority=P1"]);
    assert!(!out.status.success());
    let err = stderr(&out);
    assert!(
        err.contains("priority")
            && err.contains("P1")
            && err.contains("[ticket.fields.github.priority]"),
        "{err}"
    );
    assert_eq!(
        fake.calls()
            .matches("updateProjectV2ItemFieldValue")
            .count(),
        1,
        "not retried"
    );
}

#[test]
fn field_only_edit_leaves_title_and_body() {
    let fake = writes_fake();
    fake.serve_graphql_nth(
        1,
        &issue_read(
            7,
            serde_json::json!({}),
            item(serde_json::json!([{ "optionId": "opt_p0", "field": { "id": "PVTSSF_p" } }])),
        ),
    );
    fake.serve_graphql_nth(
        2,
        &issue_read(
            7,
            serde_json::json!({}),
            item(serde_json::json!([{ "optionId": "opt_p1", "field": { "id": "PVTSSF_p" } }])),
        ),
    );
    fake.serve_mutation(MUTATED);
    let out = fake.issue_as("agent", &["edit", "7", "--arg", "priority=P1"]);
    assert!(out.status.success(), "{}", stderr(&out));
    let calls = fake.calls();
    assert!(!calls.contains(EDIT), "{calls}");
    assert!(
        calls.contains(
            "itemId: \"PVTI_1\", fieldId: \"PVTSSF_p\", value: {singleSelectOptionId: \"opt_p1\"}"
        ),
        "{calls}"
    );
    assert!(
        !calls.contains("addProjectV2ItemById"),
        "already an item: {calls}"
    );
}

#[test]
fn edit_lists_replace() {
    let fake = writes_fake();
    let labels = |names: &[&str]| {
        let nodes: Vec<serde_json::Value> = names
            .iter()
            .map(|n| serde_json::json!({ "name": n }))
            .collect();
        issue_read(
            7,
            serde_json::json!({ "labels": { "nodes": nodes } }),
            serde_json::json!([]),
        )
    };
    fake.serve_graphql_nth(1, &labels(&["a", "b"]));
    fake.serve_graphql_nth(2, &labels(&["a"]));
    let out = fake.issue_as("agent", &["edit", "7", "--arg", "labels=a"]);
    assert!(out.status.success(), "{}", stderr(&out));
    let calls = fake.calls();
    assert!(
        calls.contains("--method DELETE repos/o/r/issues/7/labels/b"),
        "{calls}"
    );
    assert!(
        !calls.contains("--method POST repos/o/r/issues/7/labels"),
        "{calls}"
    );
}

/// [`issue_read`] of issue `n`, blocked by `blockers`, that also resolves
/// `AbysmalBiscuit/workcell#992` as the `xref0` alias.
fn read_with_workcell_992(n: u64, blockers: serde_json::Value) -> String {
    let mut read: serde_json::Value = serde_json::from_str(&issue_read(
        n,
        serde_json::json!({ "blockedBy": { "nodes": blockers } }),
        item(serde_json::json!([{ "optionId": "opt_p1", "field": { "id": "PVTSSF_p" } }])),
    ))
    .unwrap();
    read["data"]["xref0"] = workcell_992();
    read.to_string()
}

fn workcell_992() -> serde_json::Value {
    serde_json::json!({ "issue": {
        "id": "I_992",
        "number": 992,
        "repository": { "nameWithOwner": "AbysmalBiscuit/workcell" },
    }})
}

#[test]
fn create_writes_a_blocker_in_another_repository_and_reads_it_back() {
    let fake = writes_fake();
    fake.serve_graphql_nth(1, &read_with_workcell_992(42, serde_json::json!([])));
    fake.serve_graphql_nth(
        2,
        &read_with_workcell_992(42, serde_json::json!([workcell_992()["issue"]])),
    );
    fake.serve_mutation(MUTATED);
    let out = fake.issue_as("agent", &[
        "create",
        "--title",
        "T",
        "--arg",
        "priority=P1",
        "--arg",
        "blocked_by=AbysmalBiscuit/workcell#992",
    ]);
    assert!(out.status.success(), "{}", stderr(&out));
    let calls = fake.calls();
    assert!(
        calls.contains("xref0: repository(owner: \"abysmalbiscuit\", name: \"workcell\")"),
        "{calls}"
    );
    assert!(
        calls.contains("addBlockedBy(input: {issueId: \"I_42\", blockingIssueId: \"I_992\"})"),
        "{calls}"
    );
}

#[test]
fn edit_writes_a_blocker_named_by_an_issue_url_in_another_repository() {
    let fake = writes_fake();
    fake.serve_graphql_nth(1, &read_with_workcell_992(7, serde_json::json!([])));
    fake.serve_graphql_nth(
        2,
        &read_with_workcell_992(7, serde_json::json!([workcell_992()["issue"]])),
    );
    fake.serve_mutation(MUTATED);
    let out = fake.issue_as("agent", &[
        "edit",
        "7",
        "--arg",
        "blocked_by=https://github.com/AbysmalBiscuit/workcell/issues/992",
    ]);
    assert!(out.status.success(), "{}", stderr(&out));
    assert!(
        fake.calls()
            .contains("addBlockedBy(input: {issueId: \"I_7\", blockingIssueId: \"I_992\"})"),
        "{}",
        fake.calls()
    );
}

#[test]
fn a_bare_number_names_the_issues_repository_beside_another_repository() {
    let fake = writes_fake();
    let blockers = serde_json::json!([
        { "id": "I_13", "number": 13, "repository": { "nameWithOwner": "o/r" } },
        workcell_992()["issue"],
    ]);
    fake.serve_graphql_nth(1, &read_with_workcell_992(7, serde_json::json!([])));
    fake.serve_graphql_nth(2, &read_with_workcell_992(7, blockers));
    fake.serve_mutation(MUTATED);
    let out = fake.issue_as("agent", &[
        "edit",
        "7",
        "--arg",
        "blocked_by=#13, AbysmalBiscuit/workcell#992",
    ]);
    assert!(out.status.success(), "{}", stderr(&out));
    let calls = fake.calls();
    assert!(calls.contains("ref13: issue(number: 13) { id }"), "{calls}");
    for blocker in ["I_13", "I_992"] {
        let written =
            format!("addBlockedBy(input: {{issueId: \"I_7\", blockingIssueId: \"{blocker}\"}})");
        assert!(calls.contains(&written), "missing {written}: {calls}");
    }
}

#[test]
fn a_parent_in_another_repository_is_still_refused() {
    let fake = writes_fake();
    let out = fake.issue_as("agent", &[
        "edit",
        "7",
        "--arg",
        "parent=AbysmalBiscuit/workcell#992",
    ]);
    assert!(!out.status.success());
    let err = stderr(&out);
    assert!(err.contains("is not an issue reference here"), "{err}");
}

#[test]
fn edit_lists_compare_labels_case_insensitively() {
    let fake = writes_fake();
    let labels = issue_read(
        7,
        serde_json::json!({ "labels": { "nodes": [{ "name": "Bug" }, { "name": "old" }] } }),
        serde_json::json!([]),
    );
    fake.serve_graphql_nth(1, &labels);
    fake.serve_graphql_nth(
        2,
        &issue_read(
            7,
            serde_json::json!({ "labels": { "nodes": [{ "name": "Bug" }] } }),
            serde_json::json!([]),
        ),
    );
    let out = fake.issue_as("agent", &["edit", "7", "--arg", "labels=bug"]);
    assert!(out.status.success(), "{}", stderr(&out));
    let calls = fake.calls();
    assert!(
        calls.contains("--method DELETE repos/o/r/issues/7/labels/old"),
        "{calls}"
    );
    assert!(
        !calls.contains("--method POST repos/o/r/issues/7/labels") && !calls.contains("labels/Bug"),
        "{calls}"
    );
}

#[test]
fn edit_none_clears_and_refuses_when_not_allowed() {
    let fake = writes_fake();
    let with_milestone = issue_read(
        7,
        serde_json::json!({ "milestone": { "title": "v1.0" } }),
        item(serde_json::json!([{ "optionId": "opt_p0", "field": { "id": "PVTSSF_p" } }])),
    );
    fake.serve_graphql_nth(1, &with_milestone);
    fake.serve_graphql_nth(
        2,
        &issue_read(
            7,
            serde_json::json!({}),
            item(serde_json::json!([{ "optionId": "opt_p0", "field": { "id": "PVTSSF_p" } }])),
        ),
    );
    let out = fake.issue_as("agent", &["edit", "7", "--none", "milestone"]);
    assert!(out.status.success(), "{}", stderr(&out));
    assert!(
        fake.calls()
            .contains("--method PATCH repos/o/r/issues/7 -F milestone=null"),
        "{}",
        fake.calls()
    );

    let fake = writes_fake();
    fake.serve_graphql(&with_milestone);
    let out = fake.issue_as("agent", &["edit", "7", "--none", "priority"]);
    assert!(!out.status.success());
    let err = stderr(&out);
    assert!(
        err.contains("priority") && err.contains("allow_none"),
        "{err}"
    );
    let calls = fake.calls();
    assert!(
        !calls.contains(EDIT) && !calls.contains("query=mutation"),
        "nothing written: {calls}"
    );
}

#[test]
fn edit_sees_a_current_assignee_as_its_people_alias() {
    let fake = ghfake::Fake::without_pr(
        r#"
[tracker]
kind = "github"

[templates]
ticket_body = "{{ input }}\nOwner: {{ assignee }}\n"

[ticket.fields.github.assignee]
type  = "user"
where = "assignees"

[ticket.fields.github.milestone]
type  = "string"
where = "milestone"
when  = [{ if = { assignee = "lev" }, level = "warning" }]
"#,
    );
    fake.serve_issue("the old body");
    fake.serve_graphql(&issue_read(
        7,
        serde_json::json!({ "assignees": { "nodes": [{ "login": "LevValle" }] } }),
        serde_json::json!([]),
    ));
    let out = fake.issue_as("agent", &[
        "edit",
        "7",
        "--body",
        "B",
        "--none",
        "milestone",
    ]);
    assert!(out.status.success(), "{}", stderr(&out));
    assert!(
        fake.calls()
            .contains("--method PATCH repos/o/r/issues/7 -f body=B\nOwner: lev\n"),
        "{}",
        fake.calls()
    );
    let err = stderr(&out);
    assert!(
        err.contains("warning") && err.contains("milestone"),
        "{err}"
    );
}

#[test]
fn a_text_only_edit_needs_no_field_read() {
    let fake = writes_fake();
    fake.serve_issue("the old body");
    fake.refuse_graphql();
    let out = fake.issue_as("agent", &["edit", "7", "--body", "B"]);
    assert!(out.status.success(), "{}", stderr(&out));
    let calls = fake.calls();
    assert!(
        calls.contains("--method PATCH repos/o/r/issues/7 -f body=B"),
        "{calls}"
    );
    assert!(!calls.contains("api graphql"), "{calls}");
}

#[test]
fn edit_with_nothing_to_write_is_refused() {
    let fake = writes_fake();
    let out = fake.issue_as("agent", &["edit", "7"]);
    assert!(!out.status.success());
    assert!(stderr(&out).contains("--body"), "{}", stderr(&out));
}

#[test]
fn without_a_kind_only_the_detected_trackers_table_is_checked() {
    let fake = ghfake::Fake::with_origin_and(
        "[ticket.fields.linear.team]\nlevel = \"error\"\n",
        "https://github.com/o/r.git",
    );
    let out = fake.issue(&["create", "--title", "T"]);
    assert!(out.status.success(), "{}", stderr(&out));

    let fake = ghfake::Fake::with_origin_and(
        "[ticket.fields.github.priority]\nlevel = \"error\"\n",
        "https://github.com/o/r.git",
    );
    let out = fake.issue(&["create", "--title", "T"]);
    assert!(!out.status.success());
    let err = stderr(&out);
    assert!(
        err.contains("[ticket.fields.github.priority]") && err.contains("`type` and `where`"),
        "{err}"
    );
    assert!(!fake.calls().contains(CREATE), "{}", fake.calls());
}

const MEMBERSHIP: &str = r#"
[tracker]
kind = "github"

[ticket.fields.github.project]
type  = "string"
where = "project"

[ticket.fields.github.priority]
type    = "enum"
where   = { project_field = "PVTSSF_p", name = "Priority" }
values  = [{ name = "P0", id = "opt_p0" }, { name = "P1", id = "opt_p1" }]
default = "P1"
"#;

fn membership_fake() -> ghfake::Fake {
    let fake = ghfake::Fake::without_pr(MEMBERSHIP);
    fake.github_keys("project = 3");
    fake.serve_graphql(&issue_read(
        42,
        serde_json::json!({}),
        serde_json::json!([]),
    ));
    fake.serve_mutation(MUTATED);
    fake
}

#[test]
fn none_project_drops_defaulted_project_fields_on_create() {
    let fake = membership_fake();
    let out = fake.issue_as("agent", &["create", "--title", "T", "--none", "project"]);
    assert!(out.status.success(), "{}", stderr(&out));
    let calls = fake.calls();
    assert!(calls.contains(CREATE), "{calls}");
    assert!(
        !calls.contains("addProjectV2ItemById") && !calls.contains("updateProjectV2ItemFieldValue"),
        "the issue stays out of the project: {calls}"
    );
}

#[test]
fn none_project_refuses_a_given_project_field_on_create_and_edit() {
    for args in [
        &[
            "create",
            "--title",
            "T",
            "--none",
            "project",
            "--arg",
            "priority=P0",
        ][..],
        &["edit", "42", "--none", "project", "--arg", "priority=P0"][..],
    ] {
        let fake = membership_fake();
        let out = fake.issue_as("agent", args);
        assert!(!out.status.success(), "{args:?}");
        let err = stderr(&out);
        assert!(
            err.contains("`priority`") && err.contains("--none project"),
            "{args:?}: {err}"
        );
        let calls = fake.calls();
        assert!(
            !calls.contains(CREATE)
                && !calls.contains("--method PATCH")
                && !calls.contains("query=mutation"),
            "{args:?}: nothing written: {calls}"
        );
    }
}

#[cfg(unix)]
const DIRECT: &str = r#"
[tracker]
kind = "github"

[ticket.fields.github.labels]
type  = "string"
list  = true
where = "labels"

[ticket.fields.github.assignee]
type  = "user"
where = "assignees"

[ticket.fields.github.milestone]
type  = "string"
where = "milestone"
"#;

#[cfg(unix)]
const MILESTONES: &str = r#"[{"number":4,"title":"v1.0"},{"number":5,"title":"v2.0"}]"#;

/// `devkit issue ARGS` with a token, GitHub answering from `api`, and a
/// `PATH` that holds `git` alone.
#[cfg(unix)]
fn direct(
    fake: &ghfake::Fake,
    api: &devkit_common::http::stub::Stub,
    args: &[&str],
) -> std::process::Output {
    let only_git = tempfile::tempdir().unwrap();
    let git = std::process::Command::new("sh")
        .args(["-c", "command -v git"])
        .output()
        .unwrap();
    let git = String::from_utf8(git.stdout).unwrap();
    std::os::unix::fs::symlink(git.trim(), only_git.path().join("git")).unwrap();
    let out = fake.issue_with_env(args, &[
        ("GH_TOKEN", "t0k"),
        ("DEVKIT_TEST_GITHUB_API", &api.url()),
        ("PATH", &only_git.path().to_string_lossy()),
    ]);
    assert_eq!(fake.calls(), "", "gh ran though it is not on PATH");
    out
}

/// Each write `api` received, as its method, its path and its JSON body.
#[cfg(unix)]
fn writes(api: &devkit_common::http::stub::Stub) -> Vec<(String, String, serde_json::Value)> {
    api.requests()
        .into_iter()
        .filter(|r| r.method != "GET" && r.path != "/graphql")
        .map(|r| {
            let body = serde_json::from_str(&r.body).unwrap_or_default();
            (r.method, r.path, body)
        })
        .collect()
}

/// A read of issue `n` with these labels, assignee logins and milestone.
#[cfg(unix)]
fn holding(n: u64, labels: &[&str], assignees: &[&str], milestone: Option<&str>) -> String {
    let nodes = |key: &str, names: &[&str]| {
        let nodes: Vec<_> = names
            .iter()
            .map(|v| serde_json::json!({ key: v }))
            .collect();
        serde_json::json!({ "nodes": nodes })
    };
    issue_read(
        n,
        serde_json::json!({
            "labels": nodes("name", labels),
            "assignees": nodes("login", assignees),
            "milestone": milestone.map(|t| serde_json::json!({ "title": t })),
        }),
        serde_json::json!([]),
    )
}

#[cfg(unix)]
#[test]
fn a_token_without_gh_files_an_issue_with_its_fields() {
    use devkit_common::http::stub::{self, Route};

    let fake = ghfake::Fake::without_pr(DIRECT);
    let api = stub::serve(vec![
        Route::new("GET", "/repos/o/r/labels/", 200, r#"{"name":"x"}"#),
        Route::new("GET", "/repos/o/r/milestones", 200, MILESTONES),
        Route::new(
            "POST",
            "/repos/o/r/issues",
            201,
            r#"{"number":42,"html_url":"https://github.com/o/r/issues/42"}"#,
        ),
        Route::new(
            "POST",
            "/graphql",
            200,
            &holding(
                42,
                &["bug", "good first issue"],
                &["LevValle"],
                Some("v1.0"),
            ),
        ),
    ]);
    let out = direct(&fake, &api, &[
        "create",
        "--title",
        "T",
        "--body",
        "B",
        "--arg",
        "labels=bug,good first issue",
        "--arg",
        "assignee=lev",
        "--arg",
        "milestone=v1.0",
    ]);
    assert!(
        out.status.success(),
        "{}\n{:#?}",
        stderr(&out),
        api.requests()
    );
    assert_eq!(
        String::from_utf8_lossy(&out.stdout),
        "https://github.com/o/r/issues/42\tT\n"
    );
    let writes = writes(&api);
    assert_eq!(writes.len(), 1, "{writes:#?}");
    let (method, path, body) = &writes[0];
    assert_eq!(
        (method.as_str(), path.as_str()),
        ("POST", "/repos/o/r/issues")
    );
    assert_eq!(body["title"], "T");
    assert!(body["body"].as_str().unwrap().starts_with('B'), "{body}");
    assert_eq!(
        body["labels"],
        serde_json::json!(["bug", "good first issue"])
    );
    assert_eq!(body["assignees"], serde_json::json!(["LevValle"]));
    assert_eq!(body["milestone"], 4);
}

#[cfg(unix)]
#[test]
fn a_token_without_gh_edits_the_text_and_the_fields() {
    use devkit_common::http::stub::{self, Route};

    let fake = ghfake::Fake::without_pr(DIRECT);
    let api = stub::serve(vec![
        Route::new(
            "POST",
            "/graphql",
            200,
            &holding(7, &["old", "kept"], &["sweeper[bot]"], Some("v1.0")),
        )
        .once(),
        Route::new(
            "POST",
            "/graphql",
            200,
            &holding(7, &["kept", "new"], &["LevValle"], Some("v2.0")),
        ),
        Route::new("GET", "/repos/o/r/labels/", 200, r#"{"name":"x"}"#),
        Route::new("GET", "/repos/o/r/milestones", 200, MILESTONES),
        Route::new(
            "PATCH",
            "/repos/o/r/issues/7",
            200,
            r#"{"number":7,"html_url":"https://github.com/o/r/issues/7"}"#,
        ),
        Route::new("POST", "/repos/o/r/issues/7/", 200, "[]"),
        Route::new("DELETE", "/repos/o/r/issues/7/", 200, "[]"),
    ]);
    let out = direct(&fake, &api, &[
        "edit",
        "7",
        "--title",
        "T",
        "--body",
        "B",
        "--arg",
        "labels=kept,new",
        "--arg",
        "assignee=lev",
        "--arg",
        "milestone=v2.0",
    ]);
    assert!(
        out.status.success(),
        "{}\n{:#?}",
        stderr(&out),
        api.requests()
    );
    let writes = writes(&api);
    let sent = |method: &str, path: &str| -> Vec<&serde_json::Value> {
        writes
            .iter()
            .filter(|(m, p, _)| m == method && p == path)
            .map(|(.., body)| body)
            .collect()
    };
    let patches = sent("PATCH", "/repos/o/r/issues/7");
    let text = patches
        .iter()
        .find(|b| b["title"] == "T")
        .expect("a text edit");
    assert!(text["body"].as_str().unwrap().starts_with('B'), "{text}");
    assert!(patches.iter().any(|b| b["milestone"] == 5), "{writes:#?}");
    assert_eq!(sent("POST", "/repos/o/r/issues/7/labels"), [
        &serde_json::json!({ "labels": ["new"] })
    ]);
    assert_eq!(sent("DELETE", "/repos/o/r/issues/7/labels/old").len(), 1);
    assert_eq!(sent("POST", "/repos/o/r/issues/7/assignees"), [
        &serde_json::json!({ "assignees": ["LevValle"] })
    ]);
    assert_eq!(sent("DELETE", "/repos/o/r/issues/7/assignees"), [
        &serde_json::json!({ "assignees": ["sweeper[bot]"] })
    ]);
}

#[cfg(unix)]
#[test]
fn a_token_without_gh_clears_the_milestone() {
    use devkit_common::http::stub::{self, Route};

    let fake = ghfake::Fake::without_pr(DIRECT);
    let api = stub::serve(vec![
        Route::new("POST", "/graphql", 200, &holding(7, &[], &[], Some("v1.0"))).once(),
        Route::new("POST", "/graphql", 200, &holding(7, &[], &[], None)),
        Route::new("PATCH", "/repos/o/r/issues/7", 200, "{}"),
    ]);
    let out = direct(&fake, &api, &["edit", "7", "--none", "milestone"]);
    assert!(
        out.status.success(),
        "{}\n{:#?}",
        stderr(&out),
        api.requests()
    );
    assert_eq!(writes(&api), [(
        "PATCH".to_string(),
        "/repos/o/r/issues/7".to_string(),
        serde_json::json!({ "milestone": null })
    )]);
}

#[cfg(unix)]
#[test]
fn a_create_whose_response_is_lost_is_sent_once_and_names_the_title_to_search_for() {
    use devkit_common::http::stub::{self, Route};

    let fake = ghfake::Fake::without_pr(DIRECT);
    let api = stub::serve(vec![Route::hang_up("POST", "/repos/o/r/issues")]);
    let out = direct(&fake, &api, &["create", "--title", "Fix it"]);
    assert!(!out.status.success());
    let err = stderr(&out);
    assert!(
        err.contains("may have been created") && err.contains("search o/r for the title `Fix it`"),
        "{err}"
    );
    assert_eq!(writes(&api).len(), 1, "{:#?}", api.requests());
}

#[cfg(unix)]
#[test]
fn a_create_github_refuses_shows_its_reason_and_asks_for_no_search() {
    use devkit_common::http::stub::{self, Route};

    let fake = ghfake::Fake::without_pr(DIRECT);
    let api = stub::serve(vec![Route::new(
        "POST",
        "/repos/o/r/issues",
        422,
        r#"{"message":"Validation Failed","errors":[{"resource":"Issue","field":"assignees","code":"invalid"}]}"#,
    )]);
    let out = direct(&fake, &api, &[
        "create",
        "--title",
        "T",
        "--arg",
        "assignee=lev",
    ]);
    assert!(!out.status.success());
    let err = stderr(&out);
    assert!(
        err.contains("Validation Failed") && err.contains("assignees invalid"),
        "{err}"
    );
    assert!(!err.contains("may have been created"), "{err}");
}

/// GitHub's REST API creates a label a write names and the repository lacks,
/// so a misspelled one is refused before the write.
#[cfg(unix)]
#[test]
fn a_label_or_milestone_the_repository_lacks_is_refused_before_the_create() {
    use devkit_common::http::stub::{self, Route};

    let fake = ghfake::Fake::without_pr(DIRECT);
    for (field, name) in [("labels", "bgu"), ("milestone", "v9")] {
        let api = stub::serve(vec![Route::new(
            "GET",
            "/repos/o/r/milestones",
            200,
            MILESTONES,
        )]);
        let given = format!("{field}={name}");
        let out = direct(&fake, &api, &["create", "--title", "T", "--arg", &given]);
        assert!(!out.status.success(), "{field}");
        let err = stderr(&out);
        assert!(
            err.contains(&format!("`{name}` was not found in o/r"))
                && !err.contains("may have been created"),
            "{err}"
        );
        assert!(writes(&api).is_empty(), "{:#?}", api.requests());
    }
}
