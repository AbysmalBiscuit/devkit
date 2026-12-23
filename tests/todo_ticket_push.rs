//! `[ticket.sync] push`: `devkit todo start`, `done` and `cancel` on a ticket
//! todo move the ticket before returning, and stop instead of writing over a
//! tracker change the last sync did not see; and `devkit todo sync --ticket`
//! syncing one ticket on its own.

#[path = "common/ghfake.rs"]
mod ghfake;
#[path = "common/linearfake.rs"]
mod linearfake;
#[path = "common/tickets.rs"]
mod tickets;
#[path = "common/todoenv.rs"]
mod todoenv;

use devkit_todo::{Edit, NewTodo, Status, StatusKind, TicketRef, TodoStore as _};
use tickets::*;
use todoenv::{Proj, stderr, stdout};

const PUSH: &str = "\n[ticket.sync]\npush = [\"status\"]\n";

const DONE_EVENT: &str = "\n[ticket.events.todo_done]\nto = \"Done\"\n";

const AGENT: [(&str, &str); 1] = [("DEVKIT_CALLER", "agent")];

/// How the fake `gh` logs the create of an issue.
const CREATE: &str = "--method POST repos/o/r/issues -f";

/// Issue 65 at `Todo` and issue 66, synced, in a repository pushing
/// statuses with `events`, with project 3 when `project`, whose writes `gh`
/// accepts. Without a project every open issue has the status `""`.
fn pushing(events: &str, project: bool) -> Synced {
    let statuses = match project {
        true => STATUSES,
        false => "\n[ticket.sync.statuses]\n\"\" = \"pending\"\n",
    };
    let s = Synced::new(&format!("{PUSH}{RULES}{statuses}{events}"), project);
    s.serve("graphql_mutation.json", r#"{"data":{}}"#);
    tracker_shows(&s, issue(65, Some("Todo"), &[66]));
    let out = s.sync(&[]);
    assert!(out.status.success(), "{}", stderr(&out));
    s
}

/// The tracker answering with `i65` as issue 65, and issue 66 as synced.
fn tracker_shows(s: &Synced, i65: String) {
    s.serve(
        "graphql.json",
        &graphql(&[i65, issue(66, None, &[])], &OPTIONS),
    );
}

/// Issue 65 at `option` on project 3.
fn at(option: &str) -> String {
    issue(65, Some(option), &[66])
}

/// Issue 65 closed for `reason`.
fn closed(reason: &str) -> String {
    issue(65, Some("Todo"), &[66]).replace(
        r#""state":"OPEN","stateReason":null"#,
        &format!(r#""state":"CLOSED","stateReason":"{reason}""#),
    )
}

/// Where among the mutations `gh` was sent the first holding `needle` is.
fn mutation_at(s: &Synced, needle: &str) -> Option<usize> {
    s.mutations().iter().position(|m| m.contains(needle))
}

fn ticket_id(s: &Synced) -> String {
    s.todo_for("o/r#65").id
}

fn synced_status(s: &Synced) -> Option<String> {
    s.todo_for("o/r#65").ticket.and_then(|t| t.synced_status)
}

#[test]
fn done_closes_then_moves_and_records_the_status() {
    let s = pushing(DONE_EVENT, true);
    let out = s.devkit(&["todo", "done", &ticket_id(&s)], &AGENT);
    assert!(out.status.success(), "{}", stderr(&out));
    let close = mutation_at(&s, "closeIssue").expect("closeIssue sent");
    assert!(s.mutations()[close].contains("stateReason: COMPLETED"));
    let moved = mutation_at(&s, "updateProjectV2ItemFieldValue").expect("status set");
    assert!(close < moved, "{:?}", s.mutations());
    assert!(
        s.mutations()[moved].contains("\"o2\""),
        "{:?}",
        s.mutations()
    );
    assert_eq!(s.todo_for("o/r#65").status.kind(), StatusKind::Completed);
    assert_eq!(synced_status(&s).as_deref(), Some("closed:completed"));
}

#[test]
fn done_closes_without_a_project() {
    let s = pushing("", false);
    let out = s.devkit(&["todo", "done", &ticket_id(&s)], &AGENT);
    assert!(out.status.success(), "{}", stderr(&out));
    let close = mutation_at(&s, "closeIssue").expect("closeIssue sent");
    assert!(s.mutations()[close].contains("stateReason: COMPLETED"));
    assert_eq!(mutation_at(&s, "updateProjectV2ItemFieldValue"), None);
    assert_eq!(s.todo_for("o/r#65").status.kind(), StatusKind::Completed);
}

#[test]
fn done_closes_when_an_event_has_no_project_to_move() {
    let s = pushing(DONE_EVENT, false);
    let out = s.devkit(&["todo", "done", &ticket_id(&s)], &AGENT);
    assert!(out.status.success(), "{}", stderr(&out));
    assert!(
        mutation_at(&s, "closeIssue").is_some(),
        "{:?}",
        s.mutations()
    );
    assert!(
        stderr(&out).contains("[ticket.events.todo_done] not moved")
            && stderr(&out).contains("[github] project"),
        "{}",
        stderr(&out)
    );
    assert_eq!(s.todo_for("o/r#65").status.kind(), StatusKind::Completed);
}

#[test]
fn cancel_closes_as_not_planned() {
    let s = pushing(DONE_EVENT, true);
    let out = s.devkit(&["todo", "cancel", &ticket_id(&s)], &AGENT);
    assert!(out.status.success(), "{}", stderr(&out));
    let close = mutation_at(&s, "closeIssue").expect("closeIssue sent");
    assert!(s.mutations()[close].contains("stateReason: NOT_PLANNED"));
    assert_eq!(
        mutation_at(&s, "updateProjectV2ItemFieldValue"),
        None,
        "no todo_cancel event moves the field"
    );
    assert_eq!(s.todo_for("o/r#65").status.kind(), StatusKind::Cancelled);
    assert_eq!(synced_status(&s).as_deref(), Some("closed:not_planned"));
}

#[test]
fn cancel_closes_without_a_project() {
    let s = pushing("", false);
    let out = s.devkit(&["todo", "cancel", &ticket_id(&s)], &AGENT);
    assert!(out.status.success(), "{}", stderr(&out));
    let close = mutation_at(&s, "closeIssue").expect("closeIssue sent");
    assert!(s.mutations()[close].contains("stateReason: NOT_PLANNED"));
    assert_eq!(mutation_at(&s, "updateProjectV2ItemFieldValue"), None);
    assert_eq!(s.todo_for("o/r#65").status.kind(), StatusKind::Cancelled);
}

#[test]
fn start_without_a_project_fails_naming_the_key() {
    let s = pushing(
        "\n[ticket.events.todo_start]\nto = \"In progress\"\n",
        false,
    );
    tracker_shows(&s, issue(65, Some("Todo"), &[]));
    assert!(s.sync(&[]).status.success());
    let out = s.devkit(&["todo", "start", &ticket_id(&s)], &AGENT);
    assert_eq!(out.status.code(), Some(1), "{}", stderr(&out));
    assert!(
        stderr(&out).contains("[github] project") && stderr(&out).contains("is unchanged"),
        "{}",
        stderr(&out)
    );
    assert!(s.mutations().is_empty(), "{:?}", s.mutations());
    assert_eq!(s.todo_for("o/r#65").status, Status::Pending);
}

#[test]
fn done_and_cancel_on_a_blocker_in_another_repository_stay_local() {
    for (verb, kind) in [
        ("done", StatusKind::Completed),
        ("cancel", StatusKind::Cancelled),
    ] {
        let s = blocked_from_workcell(&format!("{PUSH}{RULES}{STATUSES}{DONE_EVENT}"), "OPEN");
        s.serve("graphql_mutation.json", r#"{"data":{}}"#);
        assert!(s.sync(&[]).status.success());
        let id = s.todo_for("abysmalbiscuit/workcell#992").id;
        let out = s.devkit(&["todo", verb, &id], &AGENT);
        assert!(out.status.success(), "{verb}: {}", stderr(&out));
        assert!(s.mutations().is_empty(), "{verb}: {:?}", s.mutations());
        assert_eq!(
            s.todo_for("abysmalbiscuit/workcell#992").status.kind(),
            kind
        );
    }
}

#[test]
fn done_on_an_issue_already_closed_as_completed_closes_nothing() {
    let s = pushing(DONE_EVENT, true);
    tracker_shows(&s, closed("COMPLETED"));
    let out = s.devkit(&["todo", "done", &ticket_id(&s)], &AGENT);
    assert!(out.status.success(), "{}", stderr(&out));
    assert_eq!(mutation_at(&s, "closeIssue"), None, "{:?}", s.mutations());
    let moved = mutation_at(&s, "updateProjectV2ItemFieldValue").expect("status moved");
    assert!(
        s.mutations()[moved].contains("\"o2\""),
        "{:?}",
        s.mutations()
    );
    assert_eq!(s.todo_for("o/r#65").status.kind(), StatusKind::Completed);
    assert_eq!(synced_status(&s).as_deref(), Some("closed:completed"));
}

#[test]
fn a_move_failing_after_the_close_finishes_on_a_plain_rerun() {
    let s = pushing(DONE_EVENT, true);
    s.serve(
        "graphql_mutation_2.json",
        r#"{"errors":[{"message":"field write refused"}]}"#,
    );
    let out = s.devkit(&["todo", "done", &ticket_id(&s)], &AGENT);
    assert_eq!(out.status.code(), Some(1), "{}", stderr(&out));
    let err = stderr(&out);
    assert!(
        err.contains("ticket o/r#65 closed")
            && err.contains("Rerun `devkit todo done o/r#65`")
            && err.contains("needs no --overwrite-tracker"),
        "{err}"
    );
    assert_eq!(s.todo_for("o/r#65").status, Status::Pending);

    std::fs::remove_file(s.bin.path().join("graphql_mutation_2.json")).unwrap();
    tracker_shows(&s, closed("COMPLETED"));
    let out = s.devkit(&["todo", "done", "o/r#65"], &AGENT);
    assert!(out.status.success(), "{}", stderr(&out));
    let moves = s
        .mutations()
        .iter()
        .filter(|m| m.contains("updateProjectV2ItemFieldValue"))
        .count();
    assert_eq!(moves, 2, "{:?}", s.mutations());
    assert_eq!(s.todo_for("o/r#65").status.kind(), StatusKind::Completed);
}

#[test]
fn a_tracker_move_conflicts_for_an_agent() {
    let s = pushing(DONE_EVENT, true);
    tracker_shows(&s, at("Backlog"));
    let out = s.devkit(&["todo", "done", &ticket_id(&s)], &AGENT);
    assert_eq!(out.status.code(), Some(1), "{}", stderr(&out));
    let err = stderr(&out);
    assert!(
        err.contains("o/r#65")
            && err.contains("tracker \"Backlog\"")
            && err.contains("last synced \"Todo\"")
            && err.contains("local done")
            && err.contains("Ask the user")
            && err.contains("--overwrite-tracker"),
        "{err}"
    );
    assert!(s.mutations().is_empty(), "{:?}", s.mutations());
    assert_eq!(s.todo_for("o/r#65").status, Status::Pending);
    assert_eq!(synced_status(&s).as_deref(), Some("Todo"));
}

#[test]
fn a_tracker_move_inside_named_from_writes() {
    let s = pushing(
        "\n[ticket.events.todo_done]\nfrom = [\"Todo\", \"In review\"]\nto = \"Done\"\n",
        true,
    );
    tracker_shows(&s, at("In review"));
    let out = s.devkit(&["todo", "done", &ticket_id(&s)], &AGENT);
    assert!(out.status.success(), "{}", stderr(&out));
    assert!(
        mutation_at(&s, "closeIssue").is_some(),
        "{:?}",
        s.mutations()
    );
    assert!(mutation_at(&s, "updateProjectV2ItemFieldValue").is_some());
}

#[test]
fn overwrite_tracker_writes_over_a_conflict() {
    let s = pushing(DONE_EVENT, true);
    tracker_shows(&s, at("Backlog"));
    let out = s.devkit(
        &["todo", "done", "--overwrite-tracker", &ticket_id(&s)],
        &AGENT,
    );
    assert!(out.status.success(), "{}", stderr(&out));
    assert!(
        mutation_at(&s, "closeIssue").is_some(),
        "{:?}",
        s.mutations()
    );
    assert!(mutation_at(&s, "updateProjectV2ItemFieldValue").is_some());
    assert_eq!(s.todo_for("o/r#65").status.kind(), StatusKind::Completed);
}

#[test]
fn overwrite_recloses_an_issue_closed_as_not_planned_as_completed() {
    let s = pushing("", true);
    s.serve(
        "graphql_mutation.json",
        r#"{"data":{"closeIssue":{"issue":{"state":"CLOSED","stateReason":"COMPLETED"}}}}"#,
    );
    tracker_shows(&s, closed("NOT_PLANNED"));
    let out = s.devkit(
        &["todo", "done", "--overwrite-tracker", &ticket_id(&s)],
        &AGENT,
    );
    assert!(out.status.success(), "{}", stderr(&out));
    let close = mutation_at(&s, "closeIssue").expect("closeIssue sent");
    assert!(
        s.mutations()[close].contains("stateReason: COMPLETED"),
        "{:?}",
        s.mutations()
    );
    assert_eq!(s.todo_for("o/r#65").status.kind(), StatusKind::Completed);
    assert_eq!(synced_status(&s).as_deref(), Some("closed:completed"));
}

#[test]
fn a_conflict_without_a_terminal_fails_instead_of_prompting() {
    let s = pushing(DONE_EVENT, true);
    tracker_shows(&s, at("Backlog"));
    let human = [("DEVKIT_CALLER", "human")];
    let out = s.devkit_fed(&["todo", "done", &ticket_id(&s)], &human, "y\n");
    assert_eq!(out.status.code(), Some(1), "{}", stderr(&out));
    assert!(
        stderr(&out).contains("--overwrite-tracker"),
        "{}",
        stderr(&out)
    );
    assert!(s.mutations().is_empty(), "{:?}", s.mutations());
    assert_eq!(s.todo_for("o/r#65").status, Status::Pending);
}

#[cfg(target_os = "linux")]
#[test]
fn declining_before_the_replica_pulled_is_a_decline_not_an_error() {
    let dir = tempfile::tempdir().unwrap();
    let replica = dir.path().join("replica");
    let config = format!(
        "[todo]\nbackend = \"taskchampion\"\n[todo.taskchampion]\ndata_dir = {}\nserver_dir = {}\n",
        toml::Value::String(replica.display().to_string()),
        toml::Value::String(dir.path().join("server").display().to_string())
    );
    let s = Synced::in_proj(
        Proj::with_home_config(&config),
        &format!("{PUSH}{RULES}{STATUSES}{DONE_EVENT}"),
        true,
    );
    tracker_shows(&s, at("Todo"));
    let out = s.sync(&[]);
    assert!(out.status.success(), "{}", stderr(&out));
    let listed = |s: &Synced| -> serde_json::Value {
        let out = s.devkit(&["todo", "list", "--all", "--json"], &[]);
        assert!(out.status.success(), "{}", stderr(&out));
        let rows: Vec<serde_json::Value> = serde_json::from_str(&stdout(&out)).unwrap();
        rows.into_iter()
            .find(|row| row["description"].as_str().unwrap().contains("Issue 65"))
            .unwrap_or_else(|| panic!("no todo for 65: {}", stdout(&out)))
    };
    let id = listed(&s)["id"].as_str().unwrap().to_string();
    std::fs::remove_file(replica.join("sync.pulled")).unwrap();
    tracker_shows(&s, at("Backlog"));
    let human = [("DEVKIT_CALLER", "human")];
    let out = s.devkit_on_a_terminal(&["todo", "done", &id], &human, "n\n");
    let said = stdout(&out);
    assert!(out.status.success(), "{said}");
    assert!(
        said.contains("Write over the tracker?") && said.contains("declined"),
        "{said}"
    );
    assert!(s.mutations().is_empty(), "{:?}", s.mutations());
    assert_eq!(listed(&s)["status"], "pending");
}

#[test]
fn an_unreadable_ticket_fails_and_changes_nothing() {
    let s = pushing(DONE_EVENT, true);
    s.serve("graphql.json", &graphql(&[issue(66, None, &[])], &OPTIONS));
    let out = s.devkit(&["todo", "done", &ticket_id(&s)], &AGENT);
    assert_eq!(out.status.code(), Some(1), "{}", stderr(&out));
    assert!(stderr(&out).contains("o/r#65"), "{}", stderr(&out));
    assert!(s.mutations().is_empty(), "{:?}", s.mutations());
    assert_eq!(s.todo_for("o/r#65").status, Status::Pending);

    std::fs::remove_file(s.bin.path().join("graphql.json")).unwrap();
    let out = s.devkit(&["todo", "cancel", &ticket_id(&s)], &AGENT);
    assert_eq!(out.status.code(), Some(1), "{}", stderr(&out));
    assert!(stderr(&out).contains("o/r#65"), "{}", stderr(&out));
    assert_eq!(s.todo_for("o/r#65").status, Status::Pending);
}

#[test]
fn steps_commit_even_when_a_ticket_conflicts() {
    let s = pushing(DONE_EVENT, true);
    let out = s.devkit(&["todo", "add", "a step"], &AGENT);
    assert!(out.status.success(), "{}", stderr(&out));
    let step = stdout(&out).trim().to_string();
    tracker_shows(&s, at("Backlog"));
    let ticket = ticket_id(&s);
    let out = s.devkit(&["todo", "done", &ticket, &step], &AGENT);
    assert_eq!(out.status.code(), Some(1), "{}", stderr(&out));
    let err = stderr(&out);
    assert!(
        err.contains(&format!("done: {step}; not done: #65")),
        "{err}"
    );
    let step = s.proj.todos().into_iter().find(|t| t.id.starts_with(&step));
    assert_eq!(step.unwrap().status.kind(), StatusKind::Completed);
    assert_eq!(s.todo_for("o/r#65").status, Status::Pending);
}

#[test]
fn done_from_another_repository_commits_and_warns() {
    for (verb, kind) in [
        ("done", StatusKind::Completed),
        ("cancel", StatusKind::Cancelled),
    ] {
        let s = pushing(DONE_EVENT, true);
        let other = s.proj.outside().join("other");
        std::fs::create_dir(&other).unwrap();
        devkit_git::Git::fixture(&other)
            .args(["init", "-q", "-b", "main"])
            .output()
            .unwrap();
        std::fs::copy(s.proj.path.join("devkit.toml"), other.join("devkit.toml")).unwrap();
        let out = s.devkit_in(&other, &["todo", verb, &ticket_id(&s)], &AGENT, "");
        assert!(out.status.success(), "{verb}: {}", stderr(&out));
        assert!(
            stderr(&out).contains("ticket o/r#65 not moved: run from its repository"),
            "{verb}: {}",
            stderr(&out)
        );
        assert_eq!(s.todo_for("o/r#65").status.kind(), kind, "{verb}");
        settle();
        assert!(s.mutations().is_empty(), "{verb}: {:?}", s.mutations());
    }
}

#[test]
fn without_push_done_fires_the_background_event() {
    let s = Synced::new(&format!("{RULES}{STATUSES}{DONE_EVENT}"), true);
    s.serve("graphql_mutation.json", r#"{"data":{}}"#);
    tracker_shows(&s, at("Todo"));
    assert!(s.sync(&[]).status.success());
    tracker_shows(&s, at("Backlog"));
    let out = s.devkit(&["todo", "done", &ticket_id(&s)], &AGENT);
    assert!(out.status.success(), "{}", stderr(&out));
    poll("the background move to Done", || {
        mutation_at(&s, "updateProjectV2ItemFieldValue").is_some()
    });
    assert_eq!(mutation_at(&s, "closeIssue"), None);
}

#[test]
fn done_on_an_imported_blocker_of_another_repository_fires_no_event() {
    let s = blocked_from_workcell(&format!("{RULES}{STATUSES}{DONE_EVENT}"), "OPEN");
    s.serve("graphql_mutation.json", r#"{"data":{}}"#);
    assert!(s.sync(&[]).status.success());
    let blocker = s.todo_for("abysmalbiscuit/workcell#992").id;
    let out = s.devkit(&["todo", "done", &blocker], &AGENT);
    assert!(out.status.success(), "{}", stderr(&out));
    let out = s.devkit(&["todo", "done", &ticket_id(&s)], &AGENT);
    assert!(out.status.success(), "{}", stderr(&out));
    poll("the background move of o/r#65 to Done", || {
        mutation_at(&s, "updateProjectV2ItemFieldValue").is_some()
    });
    settle();
    let log = std::fs::read_to_string(s.proj.state().join("ticket-event.log")).unwrap_or_default();
    assert!(!log.contains("workcell"), "{log}");
}

#[test]
fn linear_done_sets_the_state_by_name() {
    let linear = linearfake::LinearFake::start();
    let proj = Proj::new();
    std::fs::write(
        proj.path.join("devkit.toml"),
        format!(
            "[tracker]\nkind = \"linear\"\n{PUSH}{RULES}\n[ticket.sync.statuses]\n\
             \"Todo\" = \"pending\"\n\"Done\" = \"completed\"\n{DONE_EVENT}"
        ),
    )
    .unwrap();
    let page = |state: &str| {
        serde_json::json!({ "data": { "issues": {
            "pageInfo": { "hasNextPage": false, "endCursor": null },
            "nodes": [{
                "identifier": "ENG-1", "title": "Fix it", "state": { "name": state },
                "parent": null, "inverseRelations": { "nodes": [] }
            }]
        }}})
        .to_string()
    };
    linear.answer("issues(first: 10", &page("Todo"));
    linear.answer(
        "teams(first: 10",
        r#"{"data":{"teams":{"pageInfo":{"hasNextPage":false},"nodes":[
            {"key":"ENG","states":{"nodes":[{"name":"Todo"},{"name":"Done"}]}}]}}}"#,
    );
    linear.answer(
        "issues(filter:",
        r#"{"data":{"issues":{"nodes":[{"id":"uuid-1","state":{"name":"Todo"},
            "team":{"states":{"nodes":[{"id":"st-todo","name":"Todo"},{"id":"st-done","name":"Done"}]}}}]}}}"#,
    );
    linear.answer(
        "issueUpdate",
        r#"{"data":{"issueUpdate":{"success":true}}}"#,
    );
    let mut env = linear.env().to_vec();
    env.push(("DEVKIT_CALLER", "agent"));
    let out = proj.devkit(&["todo", "sync"], &env);
    assert!(out.status.success(), "{}", stderr(&out));
    let todo = proj
        .todos()
        .into_iter()
        .find(|t| t.ticket.as_ref().is_some_and(|r| r.key == "ENG-1"))
        .expect("ENG-1 synced");

    let out = proj.devkit(&["todo", "done", &todo.id], &env);
    assert!(out.status.success(), "{}", stderr(&out));
    let updates = linear.sent("issueUpdate");
    assert_eq!(updates.len(), 1, "{updates:?}");
    let query = updates[0]["query"].as_str().unwrap();
    assert!(
        query.contains("\"uuid-1\"") && query.contains("stateId: \"st-done\""),
        "{query}"
    );
    let todo = proj.todo(&todo.id);
    assert_eq!(todo.status.kind(), StatusKind::Completed);
    let synced = todo.ticket.and_then(|t| t.synced_status);
    assert_eq!(synced.as_deref(), Some("Done"));
}

/// Issues 65 and 66 synced, then 65 moved to `In progress` on the tracker
/// and 67 added there as its sub-issue, which no sync has brought in.
fn with_sub_issue() -> Synced {
    let s = Synced::new(&format!("{RULES}{STATUSES}"), true);
    tracker_shows(&s, at("Todo"));
    assert!(s.sync(&[]).status.success());
    let i67 = issue(67, Some("In progress"), &[]).replace(
        r#""parent":null"#,
        r#""parent":{"number":65,"repository":{"nameWithOwner":"o/r"}}"#,
    );
    s.serve(
        "graphql.json",
        &graphql(&[at("In progress"), issue(66, None, &[]), i67], &OPTIONS),
    );
    s
}

#[test]
fn sync_one_adds_the_ticket_under_its_synced_parent() {
    let s = with_sub_issue();
    let searches = s.ticket_queries();
    let out = s.sync(&["--ticket", "o/r#67"]);
    assert!(out.status.success(), "{}", stderr(&out));
    let (t65, t67) = (s.todo_for("o/r#65"), s.todo_for("o/r#67"));
    assert_eq!(t67.parent.as_deref(), Some(t65.id.as_str()));
    assert_eq!(t67.node(), "proj");
    assert_eq!(t67.status.kind(), StatusKind::InProgress);
    assert_eq!(
        s.ticket_queries(),
        searches,
        "no rule search: {}",
        s.calls()
    );
}

#[test]
fn sync_one_leaves_other_tickets_alone() {
    let s = with_sub_issue();
    let out = s.sync(&["--ticket", "o/r#66"]);
    assert!(out.status.success(), "{}", stderr(&out));
    assert_eq!(
        s.todo_for("o/r#65").status,
        Status::Pending,
        "65 moved on the tracker, but only 66 synced"
    );
    assert!(
        !s.proj
            .todos()
            .iter()
            .any(|t| t.ticket.as_ref().is_some_and(|r| r.key == "o/r#67"))
    );
}

#[test]
fn sync_one_takes_the_key_in_any_spelling_the_tracker_reads() {
    for key in ["O/R#65", "#65", "65"] {
        let s = with_sub_issue();
        let out = s.sync(&["--ticket", key]);
        assert!(out.status.success(), "{key}: {}", stderr(&out));
        assert!(
            stdout(&out).contains("ticket o/r#65 synced"),
            "{key}: {}",
            stdout(&out)
        );
        assert_eq!(
            s.todo_for("o/r#65").status.kind(),
            StatusKind::InProgress,
            "{key}"
        );
    }
}

#[test]
fn sync_one_without_rules_does_nothing() {
    let s = Synced::new(STATUSES, true);
    let out = s.sync(&["--ticket", "o/r#65"]);
    assert!(out.status.success(), "{}", stderr(&out));
    assert!(!s.calls().contains("api graphql"), "{}", s.calls());
    assert!(s.proj.todos().is_empty());
}

/// Issues 65, 66 and 67, with 67 a sub-issue of `parent` when one is given
/// and 65 blocked by 66 when `blocked`, synced into a repository pushing
/// `push`, whose writes `gh` accepts.
fn linked(push: &str, parent: Option<u64>, blocked: bool) -> Synced {
    let s = Synced::new(
        &format!("\n[ticket.sync]\npush = [{push}]\n{RULES}{STATUSES}"),
        true,
    );
    s.serve("graphql_mutation.json", r#"{"data":{}}"#);
    links_show(&s, parent, blocked);
    let out = s.sync(&[]);
    assert!(out.status.success(), "{}", stderr(&out));
    s
}

/// The tracker answering with 67 under `parent` and 65 blocked by 66 when
/// `blocked`.
fn links_show(s: &Synced, parent: Option<u64>, blocked: bool) {
    let i67 = issue(67, Some("Todo"), &[]);
    let i67 = match parent {
        Some(p) => under(i67, p),
        None => i67,
    };
    let blockers: &[u64] = if blocked { &[66] } else { &[] };
    s.serve(
        "graphql.json",
        &graphql(
            &[
                issue(65, Some("Todo"), blockers),
                issue(66, Some("Todo"), &[]),
                i67,
            ],
            &OPTIONS,
        ),
    );
}

fn id_of(s: &Synced, n: u64) -> String {
    s.todo_for(&format!("o/r#{n}")).id
}

fn parent_of(s: &Synced, n: u64) -> Option<String> {
    s.todo_for(&format!("o/r#{n}")).parent
}

#[test]
fn move_under_a_ticket_makes_a_sub_issue() {
    let s = linked("\"parent\"", None, false);
    let out = s.devkit(
        &["todo", "move", &id_of(&s, 67), "--parent", &id_of(&s, 65)],
        &AGENT,
    );
    assert!(out.status.success(), "{}", stderr(&out));
    assert_eq!(s.mutations().len(), 1, "{:?}", s.mutations());
    assert!(
        s.mutations()[0].contains(
            "addSubIssue(input: {issueId: \"I_65\", subIssueId: \"I_67\", replaceParent: false})"
        ),
        "{:?}",
        s.mutations()
    );
    assert_eq!(parent_of(&s, 67), Some(id_of(&s, 65)));
}

#[test]
fn a_purged_parent_numbered_like_a_ticket_is_not_that_ticket() {
    let s = linked("\"parent\"", Some(65), false);
    let store = s.proj.store();
    let file = s.proj.state().join("todo/todos.json");
    let mut doc: serde_json::Value =
        serde_json::from_str(&std::fs::read_to_string(&file).unwrap()).unwrap();
    doc["next_id"] = 65.into();
    std::fs::write(&file, doc.to_string()).unwrap();
    let gone = store
        .add(NewTodo {
            description: "gone".into(),
            project: s.todo_for("o/r#67").project,
            parent: None,
            order: None,
            ticket: None,
        })
        .unwrap();
    assert_eq!(gone, "65");
    store
        .apply(&Edit::Move {
            id: id_of(&s, 67),
            parent: Some(gone.clone()),
            order: None,
        })
        .unwrap();
    store.apply(&Edit::Purge(gone)).unwrap();
    let out = s.devkit(&["todo", "move", &id_of(&s, 67), "--top"], &AGENT);
    assert!(out.status.success(), "{}", stderr(&out));
    assert!(s.mutations().is_empty(), "{:?}", s.mutations());
    assert_eq!(parent_of(&s, 67), None);
}

#[test]
fn move_top_removes_the_tracker_parent() {
    let s = linked("\"parent\"", Some(65), false);
    assert_eq!(parent_of(&s, 67), Some(id_of(&s, 65)));
    let out = s.devkit(&["todo", "move", &id_of(&s, 67), "--top"], &AGENT);
    assert!(out.status.success(), "{}", stderr(&out));
    assert_eq!(s.mutations().len(), 1, "{:?}", s.mutations());
    assert!(
        s.mutations()[0]
            .contains("removeSubIssue(input: {issueId: \"I_65\", subIssueId: \"I_67\"})"),
        "{:?}",
        s.mutations()
    );
    assert_eq!(parent_of(&s, 67), None);
}

#[test]
fn a_third_parent_on_the_tracker_conflicts() {
    let s = linked("\"parent\"", None, false);
    links_show(&s, Some(66), false);
    let out = s.devkit(
        &["todo", "move", &id_of(&s, 67), "--parent", &id_of(&s, 65)],
        &AGENT,
    );
    assert_eq!(out.status.code(), Some(1), "{}", stderr(&out));
    let err = stderr(&out);
    assert!(
        err.contains("o/r#67")
            && err.contains("tracker \"o/r#66\"")
            && err.contains("last synced \"(none)\"")
            && err.contains("local \"o/r#65\"")
            && err.contains("--overwrite-tracker"),
        "{err}"
    );
    assert!(s.mutations().is_empty(), "{:?}", s.mutations());
    assert_eq!(parent_of(&s, 67), None);
}

#[test]
fn overwrite_sends_replace_parent_true() {
    let s = linked("\"parent\"", None, false);
    links_show(&s, Some(66), false);
    let out = s.devkit(
        &[
            "todo",
            "move",
            &id_of(&s, 67),
            "--parent",
            &id_of(&s, 65),
            "--overwrite-tracker",
        ],
        &AGENT,
    );
    assert!(out.status.success(), "{}", stderr(&out));
    assert_eq!(s.mutations().len(), 1, "{:?}", s.mutations());
    assert!(
        s.mutations()[0].contains(
            "addSubIssue(input: {issueId: \"I_65\", subIssueId: \"I_67\", replaceParent: true})"
        ),
        "{:?}",
        s.mutations()
    );
    assert_eq!(parent_of(&s, 67), Some(id_of(&s, 65)));
}

#[test]
fn block_between_tickets_adds_blocked_by() {
    let s = linked("\"blocking\"", None, false);
    let out = s.devkit(
        &["todo", "block", &id_of(&s, 65), "--by", &id_of(&s, 66)],
        &AGENT,
    );
    assert!(out.status.success(), "{}", stderr(&out));
    assert_eq!(s.mutations().len(), 1, "{:?}", s.mutations());
    assert!(
        s.mutations()[0]
            .contains("addBlockedBy(input: {issueId: \"I_65\", blockingIssueId: \"I_66\"})"),
        "{:?}",
        s.mutations()
    );
    assert_eq!(s.todo_for("o/r#65").blocked_by, [id_of(&s, 66)]);

    let out = s.devkit(
        &["todo", "unblock", &id_of(&s, 65), "--by", &id_of(&s, 66)],
        &AGENT,
    );
    assert!(out.status.success(), "{}", stderr(&out));
    assert_eq!(
        s.mutations().len(),
        1,
        "the tracker never showed the link: {:?}",
        s.mutations()
    );
    assert!(s.todo_for("o/r#65").blocked_by.is_empty());
}

#[test]
fn unblock_of_a_link_the_tracker_lacks_is_already_there() {
    let s = linked("\"blocking\"", None, true);
    assert_eq!(s.todo_for("o/r#65").blocked_by, [id_of(&s, 66)]);
    links_show(&s, None, false);
    let out = s.devkit(
        &["todo", "unblock", &id_of(&s, 65), "--by", &id_of(&s, 66)],
        &AGENT,
    );
    assert!(out.status.success(), "{}", stderr(&out));
    assert!(s.mutations().is_empty(), "{:?}", s.mutations());
    assert!(s.todo_for("o/r#65").blocked_by.is_empty());

    let s = linked("\"parent\"", Some(65), false);
    links_show(&s, None, false);
    let out = s.devkit(&["todo", "move", &id_of(&s, 67), "--top"], &AGENT);
    assert!(out.status.success(), "{}", stderr(&out));
    assert!(s.mutations().is_empty(), "{:?}", s.mutations());
    assert_eq!(parent_of(&s, 67), None);
}

#[test]
fn a_relation_edit_outside_the_repository_is_refused() {
    let s = linked("\"parent\", \"blocking\"", None, false);
    let other = s.proj.outside().join("other");
    std::fs::create_dir(&other).unwrap();
    devkit_git::Git::fixture(&other)
        .args(["init", "-q", "-b", "main"])
        .output()
        .unwrap();
    std::fs::copy(s.proj.path.join("devkit.toml"), other.join("devkit.toml")).unwrap();
    let block = ["todo", "block", &id_of(&s, 65), "--by", &id_of(&s, 66)].map(String::from);
    let parent = ["todo", "move", &id_of(&s, 67), "--parent", &id_of(&s, 65)].map(String::from);
    for args in [block, parent] {
        let args: Vec<&str> = args.iter().map(String::as_str).collect();
        let out = s.devkit_in(&other, &args, &AGENT, "");
        assert_eq!(out.status.code(), Some(1), "{args:?}: {}", stderr(&out));
        assert!(
            stderr(&out).contains("from a checkout of it"),
            "{args:?}: {}",
            stderr(&out)
        );
    }
    assert!(s.mutations().is_empty(), "{:?}", s.mutations());
    assert!(s.todo_for("o/r#65").blocked_by.is_empty());
    assert_eq!(parent_of(&s, 67), None);
}

#[test]
fn a_relation_edit_without_the_opt_in_is_refused() {
    let s = linked("\"status\"", None, false);
    let block = ["todo", "block", &id_of(&s, 65), "--by", &id_of(&s, 66)].map(String::from);
    let parent = ["todo", "move", &id_of(&s, 67), "--parent", &id_of(&s, 65)].map(String::from);
    for (args, kind) in [(block, "\"blocking\""), (parent, "\"parent\"")] {
        let args: Vec<&str> = args.iter().map(String::as_str).collect();
        let out = s.devkit(&args, &AGENT);
        assert_eq!(out.status.code(), Some(1), "{args:?}: {}", stderr(&out));
        let err = stderr(&out);
        assert!(
            err.contains(&format!("{kind} in [ticket.sync] push")) && err.contains("next sync"),
            "{args:?}: {err}"
        );
    }
    assert!(s.mutations().is_empty(), "{:?}", s.mutations());
    assert!(s.todo_for("o/r#65").blocked_by.is_empty());
    assert_eq!(parent_of(&s, 67), None);
}

#[test]
fn add_under_a_ticket_is_refused_naming_promote() {
    let s = linked("\"parent\"", None, false);
    let before = s.proj.todos().len();
    let out = s.devkit(
        &["todo", "add", "a step", "--parent", &id_of(&s, 65)],
        &AGENT,
    );
    assert_eq!(out.status.code(), Some(1), "{}", stderr(&out));
    let err = stderr(&out);
    assert!(
        err.contains("ticket create") && err.contains("todo promote"),
        "{err}"
    );
    assert_eq!(s.proj.todos().len(), before);
}

#[test]
fn move_a_step_under_a_ticket_is_refused() {
    let s = linked("\"parent\"", None, false);
    let out = s.devkit(&["todo", "add", "a step"], &AGENT);
    assert!(out.status.success(), "{}", stderr(&out));
    let step = stdout(&out).trim().to_string();
    let out = s.devkit(&["todo", "move", &step, "--parent", &id_of(&s, 65)], &AGENT);
    assert_eq!(out.status.code(), Some(1), "{}", stderr(&out));
    let err = stderr(&out);
    assert!(
        err.contains("ticket create") && err.contains("todo promote"),
        "{err}"
    );
    let step = s.proj.todos().into_iter().find(|t| t.id.starts_with(&step));
    assert_eq!(step.unwrap().parent, None);

    let out = s.devkit(&["todo", "add", "another step"], &AGENT);
    let other = stdout(&out).trim().to_string();
    let out = s.devkit(
        &["todo", "move", &id_of(&s, 67), "--parent", &other],
        &AGENT,
    );
    assert_eq!(out.status.code(), Some(1), "{}", stderr(&out));
    let err = stderr(&out);
    assert!(
        err.contains("devkit ticket create") && err.contains("devkit todo promote"),
        "{err}"
    );
    assert_eq!(parent_of(&s, 67), None);
    assert!(s.mutations().is_empty(), "{:?}", s.mutations());
}

#[test]
fn a_step_blocked_by_a_ticket_stays_local() {
    let s = linked("\"parent\", \"blocking\"", None, false);
    let out = s.devkit(
        &["todo", "add", "a step", "--blocked-by", &id_of(&s, 65)],
        &AGENT,
    );
    assert!(out.status.success(), "{}", stderr(&out));
    let step = stdout(&out).trim().to_string();
    let out = s.devkit(&["todo", "block", &step, "--by", &id_of(&s, 66)], &AGENT);
    assert!(out.status.success(), "{}", stderr(&out));
    let out = s.devkit(&["todo", "block", &id_of(&s, 67), "--by", &step], &AGENT);
    assert!(out.status.success(), "{}", stderr(&out));
    let step = s
        .proj
        .todos()
        .into_iter()
        .find(|t| t.id.starts_with(&step))
        .unwrap();
    let mut blockers = step.blocked_by.clone();
    blockers.sort();
    let mut want = vec![id_of(&s, 65), id_of(&s, 66)];
    want.sort();
    assert_eq!(blockers, want);
    assert_eq!(s.todo_for("o/r#67").blocked_by, [step.id]);
    assert!(s.mutations().is_empty(), "{:?}", s.mutations());
}

#[test]
fn linear_block_with_a_related_pair_conflicts() {
    let linear = linearfake::LinearFake::start();
    let proj = Proj::new();
    std::fs::write(
        proj.path.join("devkit.toml"),
        format!(
            "[tracker]\nkind = \"linear\"\n\n[ticket.sync]\npush = [\"blocking\"]\n{RULES}\n\
             [ticket.sync.statuses]\n\"Todo\" = \"pending\"\n"
        ),
    )
    .unwrap();
    let node = |id: &str| {
        serde_json::json!({
            "identifier": id, "title": format!("Fix {id}"), "state": { "name": "Todo" },
            "parent": null, "inverseRelations": { "nodes": [] }
        })
    };
    let page = serde_json::json!({ "data": { "issues": {
        "pageInfo": { "hasNextPage": false, "endCursor": null },
        "nodes": [node("ENG-1"), node("ENG-2")]
    }}});
    linear.answer("issues(first: 10", &page.to_string());
    linear.answer(
        "teams(first: 10",
        r#"{"data":{"teams":{"pageInfo":{"hasNextPage":false},"nodes":[
            {"key":"ENG","states":{"nodes":[{"name":"Todo"}]}}]}}}"#,
    );
    linear.answer(
        "relations(first",
        r#"{"data":{
            "b":{"id":"uuid-2","identifier":"ENG-2",
                 "relations":{"nodes":[{"id":"rel-1","type":"related","relatedIssue":{"identifier":"ENG-1"}}]},
                 "inverseRelations":{"nodes":[]}},
            "r":{"id":"uuid-1","identifier":"ENG-1"}}}"#,
    );
    linear.answer(
        "issueRelationCreate",
        r#"{"data":{"issueRelationCreate":{"success":true}}}"#,
    );
    let mut env = linear.env().to_vec();
    env.push(("DEVKIT_CALLER", "agent"));
    let out = proj.devkit(&["todo", "sync"], &env);
    assert!(out.status.success(), "{}", stderr(&out));
    let id = |key: &str| {
        proj.todos()
            .into_iter()
            .find(|t| t.ticket.as_ref().is_some_and(|r| r.key == key))
            .unwrap_or_else(|| panic!("{key} synced"))
            .id
    };
    let (eng1, eng2) = (id("ENG-1"), id("ENG-2"));

    let out = proj.devkit(&["todo", "block", &eng2, "--by", &eng1], &env);
    assert_eq!(out.status.code(), Some(1), "{}", stderr(&out));
    let err = stderr(&out);
    assert!(
        err.contains("ENG-2")
            && err.contains("tracker \"related\"")
            && err.contains("--overwrite-tracker"),
        "{err}"
    );
    assert!(linear.sent("issueRelationCreate").is_empty());
    assert!(proj.todo(&eng2).blocked_by.is_empty());

    let out = proj.devkit(
        &["todo", "block", &eng2, "--by", &eng1, "--overwrite-tracker"],
        &env,
    );
    assert!(out.status.success(), "{}", stderr(&out));
    let created = linear.sent("issueRelationCreate");
    assert_eq!(created.len(), 1, "{created:?}");
    assert_eq!(
        created[0]["variables"]["input"],
        serde_json::json!({ "issueId": "uuid-1", "relatedIssueId": "uuid-2", "type": "blocks" })
    );
    assert_eq!(proj.todo(&eng2).blocked_by, [eng1]);
}

/// A checkout of another repository, sharing the todo store and its
/// `devkit.toml`.
fn other_checkout(s: &Synced) -> std::path::PathBuf {
    let other = s.proj.outside().join("other");
    std::fs::create_dir(&other).unwrap();
    devkit_git::Git::fixture(&other)
        .args(["init", "-q", "-b", "main"])
        .output()
        .unwrap();
    std::fs::copy(s.proj.path.join("devkit.toml"), other.join("devkit.toml")).unwrap();
    other
}

#[test]
fn a_link_edit_the_store_already_holds_is_not_refused() {
    let s = linked("\"status\"", Some(65), true);
    let other = other_checkout(&s);
    let (i65, i66, i67) = (id_of(&s, 65), id_of(&s, 66), id_of(&s, 67));
    let edits = [
        vec!["todo", "move", &i67, "--parent", &i65, "--order", "2"],
        vec!["todo", "block", &i65, "--by", &i66],
        vec!["todo", "unblock", &i66, "--by", &i65],
    ];
    let calls = s.calls();
    for args in &edits {
        let out = s.devkit(args, &AGENT);
        assert!(out.status.success(), "{args:?}: {}", stderr(&out));
        let out = s.devkit_in(&other, args, &AGENT, "");
        assert!(out.status.success(), "{args:?} outside: {}", stderr(&out));
    }
    assert_eq!(s.calls(), calls, "the tracker was not asked");
    assert_eq!(parent_of(&s, 67), Some(i65.clone()));
    assert_eq!(s.todo_for("o/r#67").order, Some(2));
    assert_eq!(s.todo_for("o/r#65").blocked_by, [i66]);
    assert!(s.todo_for("o/r#66").blocked_by.is_empty());
}

#[test]
fn a_step_already_under_a_ticket_reorders_without_a_refusal() {
    let s = linked("\"status\"", None, false);
    let out = s.devkit(
        &["todo", "add", "a step", "--parent", &id_of(&s, 65)],
        &AGENT,
    );
    assert!(out.status.success(), "{}", stderr(&out));
    let step = stdout(&out).trim().to_string();
    let toml = s.proj.path.join("devkit.toml");
    let config = std::fs::read_to_string(&toml).unwrap();
    std::fs::write(
        &toml,
        config.replace("push = [\"status\"]", "push = [\"parent\"]"),
    )
    .unwrap();
    let out = s.devkit(
        &[
            "todo",
            "move",
            &step,
            "--parent",
            &id_of(&s, 65),
            "--order",
            "2",
        ],
        &AGENT,
    );
    assert!(out.status.success(), "{}", stderr(&out));
    let step = s
        .proj
        .todos()
        .into_iter()
        .find(|t| t.id.starts_with(&step))
        .unwrap();
    assert_eq!((step.parent, step.order), (Some(id_of(&s, 65)), Some(2)));
}

#[test]
fn a_step_under_a_ticket_of_another_repository_stays_local() {
    let s = linked("\"parent\"", None, false);
    let other = other_checkout(&s);
    let out = s.devkit_in(
        &other,
        &["todo", "add", "a step", "--parent", &id_of(&s, 65)],
        &AGENT,
        "",
    );
    assert!(out.status.success(), "{}", stderr(&out));
    let step = stdout(&out).trim().to_string();
    let out = s.devkit_in(&other, &["todo", "add", "another step"], &AGENT, "");
    assert!(out.status.success(), "{}", stderr(&out));
    let moved = stdout(&out).trim().to_string();
    let out = s.devkit_in(
        &other,
        &["todo", "move", &moved, "--parent", &id_of(&s, 66)],
        &AGENT,
        "",
    );
    assert!(out.status.success(), "{}", stderr(&out));
    let parent = |short: &str| {
        s.proj
            .todos()
            .into_iter()
            .find(|t| t.id.starts_with(short))
            .unwrap()
            .parent
    };
    assert_eq!(parent(&step), Some(id_of(&s, 65)));
    assert_eq!(parent(&moved), Some(id_of(&s, 66)));
    assert!(s.mutations().is_empty(), "{:?}", s.mutations());
}

#[test]
fn an_unreadable_issue_is_reported_as_a_read() {
    let s = linked("\"parent\"", None, false);
    s.serve(
        "graphql.json",
        r#"{"data":{"repository":{"i67":null,"i65":{"id":"I_65"}}},
            "errors":[{"type":"NOT_FOUND","message":"Could not resolve to an Issue with the number of 67."}]}"#,
    );
    let out = s.devkit(
        &["todo", "move", &id_of(&s, 67), "--parent", &id_of(&s, 65)],
        &AGENT,
    );
    assert_eq!(out.status.code(), Some(1), "{}", stderr(&out));
    let err = stderr(&out);
    assert!(
        err.contains("o/r#67 was not found") && !err.contains("refused the write"),
        "{err}"
    );
    assert!(s.mutations().is_empty(), "{:?}", s.mutations());
    assert_eq!(parent_of(&s, 67), None);
}

#[test]
fn a_block_stopping_partway_names_the_blockers_applied() {
    let s = linked("\"blocking\"", None, false);
    let out = s.devkit(&["todo", "add", "a step"], &AGENT);
    let step = stdout(&out).trim().to_string();
    s.serve(
        "graphql.json",
        &graphql(
            &[issue(65, Some("Todo"), &[]), issue(66, Some("Todo"), &[])],
            &OPTIONS,
        ),
    );
    let by = format!("{step},{},{}", id_of(&s, 66), id_of(&s, 67));
    let out = s.devkit(&["todo", "block", &id_of(&s, 65), "--by", &by], &AGENT);
    assert_eq!(out.status.code(), Some(1), "{}", stderr(&out));
    let err = stderr(&out);
    assert!(
        err.contains(&format!("done: {step} #66; not done: #67"))
            && err.contains("o/r#67 was not found"),
        "{err}"
    );
    let mut blockers = s.todo_for("o/r#65").blocked_by;
    blockers.sort();
    let mut want = vec![
        s.proj
            .todos()
            .into_iter()
            .find(|t| t.id.starts_with(&step))
            .unwrap()
            .id,
        id_of(&s, 66),
    ];
    want.sort();
    assert_eq!(blockers, want);
}

#[test]
fn a_link_with_a_ticket_of_another_repository_stays_local() {
    let s = linked("\"parent\", \"blocking\"", Some(65), false);
    let foreign = s
        .proj
        .store()
        .add(NewTodo {
            project: s.todo_for("o/r#65").project,
            description: "o/x#5".into(),
            parent: None,
            order: None,
            ticket: Some(TicketRef {
                tracker: "github".into(),
                key: "o/x#5".into(),
                synced_status: None,
            }),
        })
        .unwrap();
    let out = s.devkit(&["todo", "block", &id_of(&s, 65), "--by", &foreign], &AGENT);
    assert!(out.status.success(), "{}", stderr(&out));
    assert_eq!(
        s.todo_for("o/r#65").blocked_by,
        std::slice::from_ref(&foreign)
    );

    assert!(s.mutations().is_empty(), "{:?}", s.mutations());
}

/// `abysmalbiscuit/workcell#992`, imported as the blocker of issue 65, in a
/// repository pushing parents and blocking links; returns its todo id.
fn imported_blocker() -> (Synced, String) {
    let s = blocked_from_workcell(
        &format!("\n[ticket.sync]\npush = [\"parent\", \"blocking\"]\n{RULES}{STATUSES}"),
        "OPEN",
    );
    s.serve("graphql_mutation.json", r#"{"data":{}}"#);
    let out = s.sync(&[]);
    assert!(out.status.success(), "{}", stderr(&out));
    let id = s.todo_for("abysmalbiscuit/workcell#992").id;
    (s, id)
}

#[test]
fn parent_edits_on_an_imported_blocker_of_another_repository_stay_local() {
    let (s, blocker) = imported_blocker();
    let step = add(&s, &["write the parser"]);
    let under = s.devkit(&["todo", "move", &step, "--parent", &blocker], &AGENT);
    assert!(under.status.success(), "{}", stderr(&under));
    let other = add(&s, &["plan the API"]);
    let over = s.devkit(&["todo", "move", &blocker, "--parent", &other], &AGENT);
    assert!(over.status.success(), "{}", stderr(&over));
    assert_eq!(
        s.todo_for("abysmalbiscuit/workcell#992").parent.as_deref(),
        Some(s.proj.todo(&other).id.as_str())
    );
    assert!(s.mutations().is_empty(), "{:?}", s.mutations());
}

#[test]
fn a_block_between_two_tickets_of_one_other_repository_stays_local() {
    let (s, blocker) = imported_blocker();
    let sibling = s
        .proj
        .store()
        .add(NewTodo {
            project: s.todo_for("o/r#65").project,
            description: "abysmalbiscuit/workcell#993".into(),
            parent: None,
            order: None,
            ticket: Some(TicketRef {
                tracker: "github".into(),
                key: "abysmalbiscuit/workcell#993".into(),
                synced_status: None,
            }),
        })
        .unwrap();
    let out = s.devkit(&["todo", "block", &blocker, "--by", &sibling], &AGENT);
    assert!(out.status.success(), "{}", stderr(&out));
    assert_eq!(
        s.todo_for("abysmalbiscuit/workcell#992").blocked_by,
        std::slice::from_ref(&sibling)
    );
    assert!(s.mutations().is_empty(), "{:?}", s.mutations());
}

#[test]
fn a_move_from_a_ticket_parent_to_another_repositorys_ticket_is_refused() {
    for push in ["\"parent\"", "\"status\""] {
        let s = linked(push, Some(65), false);
        let foreign = s
            .proj
            .store()
            .add(NewTodo {
                project: s.todo_for("o/r#65").project,
                description: "o/x#5".into(),
                parent: None,
                order: None,
                ticket: Some(TicketRef {
                    tracker: "github".into(),
                    key: "o/x#5".into(),
                    synced_status: None,
                }),
            })
            .unwrap();
        let out = s.devkit(
            &["todo", "move", &id_of(&s, 67), "--parent", &foreign],
            &AGENT,
        );
        assert_eq!(out.status.code(), Some(1), "{push}: {}", stderr(&out));
        let err = stderr(&out);
        assert!(
            err.contains("o/r#67")
                && err.contains("o/r#65")
                && err.contains("o/x#5 is a ticket of another tracker or repository")
                && err.contains("next sync"),
            "{push}: {err}"
        );
        assert_eq!(parent_of(&s, 67), Some(id_of(&s, 65)), "{push}");
        assert!(s.mutations().is_empty(), "{push}: {:?}", s.mutations());
    }
}

#[test]
fn a_failed_link_read_names_the_tracker_error() {
    let s = linked("\"parent\"", None, false);
    s.serve(
        "graphql.json",
        r#"{"data":null,"errors":[{"type":"RATE_LIMITED","message":"API rate limit exceeded for user"}]}"#,
    );
    let out = s.devkit(
        &["todo", "move", &id_of(&s, 67), "--parent", &id_of(&s, 65)],
        &AGENT,
    );
    assert_eq!(out.status.code(), Some(1), "{}", stderr(&out));
    let err = stderr(&out);
    assert!(
        err.contains("API rate limit exceeded") && !err.contains("not found"),
        "{err}"
    );
    assert!(s.mutations().is_empty(), "{:?}", s.mutations());
    assert_eq!(parent_of(&s, 67), None);
}

/// `s`'s tracker answering with 65, 66 and 67 unlinked and issue 68, the
/// one a create files, at `option`.
fn files_68(s: &Synced, option: &str) {
    s.serve(
        "rest_issue_create.json",
        r#"{"number":68,"html_url":"https://github.com/o/r/issues/68"}"#,
    );
    s.serve(
        "graphql.json",
        &graphql(
            &[
                issue(65, Some("Todo"), &[]),
                issue(66, Some("Todo"), &[]),
                issue(67, Some("Todo"), &[]),
                issue(68, Some(option), &[]),
            ],
            &OPTIONS,
        ),
    );
}

/// Adds a todo with `args` and returns its full id.
fn add(s: &Synced, args: &[&str]) -> String {
    let mut all = vec!["todo", "add"];
    all.extend_from_slice(args);
    let out = s.devkit(&all, &AGENT);
    assert!(out.status.success(), "{}", stderr(&out));
    let short = stdout(&out).trim().to_string();
    s.proj
        .todos()
        .into_iter()
        .find(|t| t.id.starts_with(&short))
        .unwrap()
        .id
}

fn todos_for(s: &Synced, key: &str) -> usize {
    s.proj
        .todos()
        .iter()
        .filter(|t| t.ticket.as_ref().is_some_and(|r| r.key == key))
        .count()
}

#[test]
fn promote_creates_the_ticket_and_rewires_edges() {
    let s = linked("\"blocking\"", None, false);
    let step = add(&s, &["write the parser"]);
    let after = add(&s, &["ship it", "--blocked-by", &step]);
    for (blocked, by) in [(id_of(&s, 65), step.clone()), (step.clone(), id_of(&s, 66))] {
        let out = s.devkit(&["todo", "block", &blocked, "--by", &by], &AGENT);
        assert!(out.status.success(), "{}", stderr(&out));
    }
    files_68(&s, "Todo");
    let out = s.devkit(&["todo", "promote", &step], &AGENT);
    assert!(out.status.success(), "{}", stderr(&out));
    assert!(
        stdout(&out).contains("https://github.com/o/r/issues/68"),
        "{}",
        stdout(&out)
    );
    assert!(
        s.calls().contains(CREATE) && s.calls().contains("-f title=write the parser"),
        "{}",
        s.calls()
    );
    let new = id_of(&s, 68);
    assert_eq!(s.proj.todo(&after).blocked_by, std::slice::from_ref(&new));
    assert_eq!(s.todo_for("o/r#65").blocked_by, [new]);
    assert_eq!(s.todo_for("o/r#68").blocked_by, [id_of(&s, 66)]);
    let mutations = s.mutations();
    assert_eq!(mutations.len(), 2, "{mutations:?}");
    for written in [
        "addBlockedBy(input: {issueId: \"I_65\", blockingIssueId: \"I_68\"})",
        "addBlockedBy(input: {issueId: \"I_68\", blockingIssueId: \"I_66\"})",
    ] {
        assert!(
            mutations.iter().any(|m| m.contains(written)),
            "{written}: {mutations:?}"
        );
    }
}

#[test]
fn promote_keeps_the_old_todos_children_in_place() {
    let s = linked("\"parent\"", None, false);
    let step = add(&s, &["write the parser"]);
    let child = add(&s, &["lex", "--parent", &step]);
    let node = s.proj.todo(&child).project;
    files_68(&s, "Todo");
    let out = s.devkit(&["todo", "promote", &step], &AGENT);
    assert!(out.status.success(), "{}", stderr(&out));
    let child = s.proj.todo(&child);
    assert_eq!(child.parent.as_deref(), Some(step.as_str()));
    assert_eq!(child.project, node);
    assert_eq!(s.todo_for("o/r#68").parent, None);
    assert!(s.mutations().is_empty(), "{:?}", s.mutations());
}

#[test]
fn promote_cancels_the_old_todo_naming_the_key() {
    let s = linked("", None, false);
    let step = add(&s, &["write the parser"]);
    files_68(&s, "Todo");
    let out = s.devkit(&["todo", "promote", &step], &AGENT);
    assert!(out.status.success(), "{}", stderr(&out));
    let old = s.proj.todo(&step);
    assert_eq!(old.status.kind(), StatusKind::Cancelled);
    assert_eq!(old.description, "o/r#68");
    assert_eq!(old.ticket, None);
    assert_eq!(todos_for(&s, "o/r#68"), 1);
    let new = s.todo_for("o/r#68");
    assert_eq!(
        (new.node(), new.status.kind()),
        ("proj", StatusKind::Pending)
    );
}

#[test]
fn promote_ticket_links_an_existing_ticket_without_creating() {
    let s = linked("\"blocking\"", None, false);
    let step = add(&s, &["write the parser"]);
    let after = add(&s, &["ship it", "--blocked-by", &step]);
    let out = s.devkit(&["todo", "promote", &step, "--ticket", "#67"], &AGENT);
    assert!(out.status.success(), "{}", stderr(&out));
    assert!(!s.calls().contains(CREATE), "{}", s.calls());
    let old = s.proj.todo(&step);
    assert_eq!(old.status.kind(), StatusKind::Cancelled);
    assert_eq!(old.description, "o/r#67");
    assert_eq!(s.proj.todo(&after).blocked_by, [id_of(&s, 67)]);
    assert_eq!(todos_for(&s, "o/r#67"), 1);
}

#[test]
fn promote_of_a_ticket_todo_is_refused() {
    let s = linked("", None, false);
    files_68(&s, "Todo");
    let before = s.todo_for("o/r#65");
    let out = s.devkit(&["todo", "promote", &id_of(&s, 65)], &AGENT);
    assert_eq!(out.status.code(), Some(1), "{}", stderr(&out));
    let err = stderr(&out);
    assert!(err.contains("o/r#65") && err.contains("already"), "{err}");
    assert!(!s.calls().contains(CREATE), "{}", s.calls());
    assert_eq!(s.todo_for("o/r#65"), before);
}

#[test]
fn promote_without_blocking_pushed_warns_the_ticket_edge_is_lost_at_sync() {
    let s = linked("", None, false);
    let step = add(&s, &["write the parser"]);
    let out = s.devkit(&["todo", "block", &id_of(&s, 65), "--by", &step], &AGENT);
    assert!(out.status.success(), "{}", stderr(&out));
    files_68(&s, "Todo");
    let out = s.devkit(&["todo", "promote", &step], &AGENT);
    assert!(out.status.success(), "{}", stderr(&out));
    let err = stderr(&out);
    assert!(
        err.contains("o/r#68 blocks o/r#65") && err.contains("lost at the next sync"),
        "{err}"
    );
    assert_eq!(s.todo_for("o/r#65").blocked_by, [id_of(&s, 68)]);
    assert!(s.mutations().is_empty(), "{:?}", s.mutations());
}

#[test]
fn promote_filed_under_another_repository_names_the_issue_and_the_recovery() {
    let s = linked("", None, false);
    let step = add(&s, &["write the parser"]);
    files_68(&s, "Todo");
    s.serve(
        "rest_issue_create.json",
        r#"{"number":68,"html_url":"https://github.com/o/renamed/issues/68"}"#,
    );
    let out = s.devkit(&["todo", "promote", &step], &AGENT);
    assert_eq!(out.status.code(), Some(1), "{}", stderr(&out));
    let err = stderr(&out);
    assert!(
        err.contains("https://github.com/o/renamed/issues/68")
            && err.contains("second")
            && err.contains(&format!(
                "devkit todo promote {} --ticket",
                devkit_todo::short_id(&step)
            )),
        "{err}"
    );
    assert_eq!(s.proj.todo(&step).status.kind(), StatusKind::Pending);
}

#[test]
fn promote_of_a_closed_todo_is_refused() {
    let s = linked("", None, false);
    files_68(&s, "Todo");
    for verb in ["done", "cancel"] {
        let step = add(&s, &["write the parser"]);
        let out = s.devkit(&["todo", verb, &step], &AGENT);
        assert!(out.status.success(), "{verb}: {}", stderr(&out));
        let before = s.proj.todo(&step);
        let out = s.devkit(&["todo", "promote", &step], &AGENT);
        assert_eq!(out.status.code(), Some(1), "{verb}: {}", stderr(&out));
        let err = stderr(&out);
        assert!(
            err.contains("not promoted") && err.contains("closed"),
            "{verb}: {err}"
        );
        assert!(!s.calls().contains(CREATE), "{verb}: {}", s.calls());
        assert_eq!(s.proj.todo(&step), before, "{verb}");
    }
}

#[test]
fn promote_without_a_required_parent_names_the_likely_parents() {
    let s = Synced::new(
        &format!(
            "{RULES}{STATUSES}\n[ticket.fields.github.parent]\ntype = \"issue\"\nwhere = \
             \"parent\"\nlevel = \"error\"\n"
        ),
        true,
    );
    links_show(&s, Some(65), false);
    assert!(s.sync(&[]).status.success());
    devkit_common::record::write(&s.proj.path, &devkit_common::record::IssueRecord {
        issue: "67".into(),
        slug: "fix".into(),
        origin: Some(devkit_common::record::RecordOrigin::Setup),
        ..Default::default()
    })
    .unwrap();
    let step = add(&s, &["write the parser"]);
    files_68(&s, "Todo");
    let out = s.devkit(&["todo", "promote", &step], &AGENT);
    assert_eq!(out.status.code(), Some(1), "{}", stderr(&out));
    let err = stderr(&out);
    assert!(
        err.contains("--arg parent=o/r#67") && err.contains("--arg parent=o/r#65"),
        "{err}"
    );
    assert!(!s.calls().contains(CREATE), "{}", s.calls());
    assert_eq!(s.proj.todo(&step).status, Status::Pending);
}

#[test]
fn ticket_create_adds_its_todo_when_the_repository_syncs() {
    let s = linked("", None, false);
    files_68(&s, "Todo");
    let out = s.devkit(&["ticket", "create", "--title", "Issue 68"], &AGENT);
    assert!(out.status.success(), "{}", stderr(&out));
    assert!(
        stdout(&out).contains("https://github.com/o/r/issues/68"),
        "{}",
        stdout(&out)
    );
    let new = s.todo_for("o/r#68");
    assert_eq!(
        (new.node(), new.status.kind()),
        ("proj", StatusKind::Pending)
    );
}

#[test]
fn ticket_create_prints_the_url_when_the_sync_fails() {
    let s = linked("", None, false);
    files_68(&s, "Backlog");
    let out = s.devkit(&["ticket", "create", "--title", "Issue 68"], &AGENT);
    assert!(
        stdout(&out).contains("https://github.com/o/r/issues/68"),
        "{}",
        stdout(&out)
    );
    let err = stderr(&out);
    assert!(
        err.contains("Backlog") && err.contains("devkit todo sync --ticket o/r#68"),
        "{err}"
    );
    assert!(out.status.success(), "the ticket stands: {err}");
    assert_eq!(todos_for(&s, "o/r#68"), 0);
}

#[test]
fn a_promote_whose_sync_fails_finishes_with_ticket() {
    let s = linked("", None, false);
    let step = add(&s, &["write the parser"]);
    let after = add(&s, &["ship it", "--blocked-by", &step]);
    files_68(&s, "Backlog");
    let out = s.devkit(&["todo", "promote", &step], &AGENT);
    assert_eq!(out.status.code(), Some(1), "{}", stderr(&out));
    let short = devkit_todo::short_id(&step);
    let finish = format!("devkit todo promote {short} --ticket o/r#68");
    assert!(stderr(&out).contains(&finish), "{}", stderr(&out));
    assert_eq!(s.proj.todo(&step).status, Status::Pending);
    assert_eq!(s.proj.todo(&after).blocked_by, std::slice::from_ref(&step));

    files_68(&s, "Todo");
    let out = s.devkit(&["todo", "promote", &step, "--ticket", "o/r#68"], &AGENT);
    assert!(out.status.success(), "{}", stderr(&out));
    assert_eq!(s.calls().matches(CREATE).count(), 1, "{}", s.calls());
    assert_eq!(s.proj.todo(&after).blocked_by, [id_of(&s, 68)]);
    assert_eq!(s.proj.todo(&step).status.kind(), StatusKind::Cancelled);
}

#[test]
fn promote_skips_an_edge_that_would_close_a_cycle() {
    let s = linked("\"blocking\"", None, true);
    let step = add(&s, &["write the parser"]);
    let after = add(&s, &["ship it", "--blocked-by", &step]);
    let out = s.devkit(&["todo", "block", &id_of(&s, 66), "--by", &step], &AGENT);
    assert!(out.status.success(), "{}", stderr(&out));
    let out = s.devkit(&["todo", "promote", &step, "--ticket", "#65"], &AGENT);
    assert!(out.status.success(), "{}", stderr(&out));
    let err = stderr(&out);
    assert!(
        err.contains("#65 blocks #66 skipped: it would close the cycle #66 -> #65 -> #66"),
        "{err}"
    );
    assert!(s.todo_for("o/r#66").blocked_by.is_empty());
    assert_eq!(s.todo_for("o/r#65").blocked_by, [id_of(&s, 66)]);
    assert_eq!(s.proj.todo(&after).blocked_by, [id_of(&s, 65)]);
    assert_eq!(s.proj.todo(&step).status.kind(), StatusKind::Cancelled);
    assert!(s.mutations().is_empty(), "{:?}", s.mutations());
}
