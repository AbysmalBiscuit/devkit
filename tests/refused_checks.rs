//! Commands that read check runs keep working with a token GitHub lets read
//! only their overall result.

#[path = "common/ghfake.rs"]
mod ghfake;

use std::process::Output;

use devkit_common::http::stub::{self, Route};
use serde_json::{Value, json};

const NOTE: &str = "token cannot read single checks";

fn pr(state: &str) -> Value {
    json!({
        "number": 7,
        "url": "https://github.com/o/r/pull/7",
        "title": "t",
        "headRefName": "lev/eng-1-fix",
        "isDraft": false,
        "reviewDecision": "APPROVED",
        "mergeable": "MERGEABLE",
        "author": {"login": "LevValle"},
        "commits": {"nodes": [{"commit": {"statusCheckRollup": {
            "state": state,
            "contexts": {"nodes": [null, null]}
        }}}]},
        "reviews": {"nodes": []},
        "reviewRequests": {"nodes": []}
    })
}

fn answer(state: &str, errors: &[Value]) -> String {
    json!({
        "data": {
            "viewer": {"login": "LevValle"},
            "search": {
                "pageInfo": {"hasNextPage": false, "endCursor": null},
                "nodes": [pr(state)]
            }
        },
        "errors": errors
    })
    .to_string()
}

fn refused_check(i: u64) -> Value {
    json!({
        "type": "FORBIDDEN",
        "path": ["search", "nodes", 0, "commits", "nodes", 0, "commit", "statusCheckRollup", "contexts", "nodes", i],
        "message": "Resource not accessible by personal access token"
    })
}

fn refused_checks() -> [Value; 2] {
    [refused_check(0), refused_check(1)]
}

fn assert_lists_overall_result(out: &Output) {
    let stdout = String::from_utf8_lossy(&out.stdout);
    let stderr = String::from_utf8_lossy(&out.stderr);
    assert!(out.status.success(), "{out:?}");
    assert!(stdout.contains("#7"), "{stdout}");
    assert!(stdout.contains("fail"), "{stdout}");
    assert!(stdout.contains(NOTE), "{stdout}");
    assert!(stdout.contains("fix CI -> merge"), "{stdout}");
    assert!(
        !stdout.contains("denied") && !stderr.contains("denied"),
        "{out:?}"
    );
}

#[test]
fn pr_list_shows_the_overall_result_over_the_api() {
    let fake = ghfake::Fake::without_pr("");
    fake.store_github_token("github.com", "o", "tok-o");
    let api = stub::serve(vec![Route::new(
        "POST",
        "/graphql",
        200,
        &answer("FAILURE", &refused_checks()),
    )]);
    let url = api.url();

    let out = fake.devkit_here_with_env(&["pr", "list", "--mine", "--no-cache"], &[
        ("COLUMNS", "200"),
        ("DEVKIT_TEST_GITHUB_API", url.as_str()),
    ]);

    assert_lists_overall_result(&out);
    assert!(!fake.calls().contains("api graphql"), "{}", fake.calls());
    assert!(
        api.requests()
            .iter()
            .any(|r| r.header("Authorization") == Some("Bearer tok-o")),
        "{:?}",
        api.requests()
    );
}

#[test]
fn pr_list_shows_the_overall_result_through_gh() {
    let fake = ghfake::Fake::without_pr("");
    fake.serve_graphql_with_errors(
        &answer("FAILURE", &refused_checks()),
        "gh: Resource not accessible by personal access token",
    );

    let out = fake.devkit_here_with_env(&["pr", "list", "--mine", "--no-cache"], &[(
        "COLUMNS", "200",
    )]);

    assert_lists_overall_result(&out);
}

#[test]
fn pr_list_reads_gh_when_the_api_fails() {
    let fake = ghfake::Fake::without_pr("");
    fake.store_github_token("github.com", "o", "tok-o");
    let api = stub::serve(vec![Route::new("POST", "/graphql", 502, "bad gateway")]);
    fake.serve_graphql_with_errors(
        &answer("FAILURE", &refused_checks()),
        "gh: Resource not accessible by personal access token",
    );
    let url = api.url();

    let out = fake.devkit_here_with_env(&["pr", "list", "--mine", "--no-cache"], &[
        ("COLUMNS", "200"),
        ("DEVKIT_TEST_GITHUB_API", url.as_str()),
    ]);

    assert_lists_overall_result(&out);
    assert!(fake.calls().contains("api graphql"), "{}", fake.calls());
}

#[test]
fn the_dashboard_shows_the_overall_result() {
    let fake = ghfake::Fake::without_pr("");
    fake.serve_graphql_with_errors(
        &answer("FAILURE", &refused_checks()),
        "gh: Resource not accessible by personal access token",
    );

    let out = fake.devkit_here_with_env(&["ticket", "dashboard", "--no-plots"], &[(
        "COLUMNS", "200",
    )]);

    let stdout = String::from_utf8_lossy(&out.stdout);
    assert!(stdout.contains("#7"), "{out:?}");
    assert!(stdout.contains(NOTE), "{out:?}");
}

#[test]
fn the_mcp_pr_action_shows_the_overall_result() {
    let fake = ghfake::Fake::without_pr("");
    fake.serve_graphql_with_errors(
        &answer("FAILURE", &refused_checks()),
        "gh: Resource not accessible by personal access token",
    );
    let request = json!({
        "jsonrpc": "2.0", "id": 1, "method": "tools/call",
        "params": { "name": "devkit_call", "arguments": {
            "action": "ticket.prs",
            "args": { "root": fake.project().to_str().unwrap(), "mine": true }
        } }
    });

    let out = fake.devkit_with_stdin(&["mcp"], format!("{request}\n").as_bytes());

    let stdout = String::from_utf8_lossy(&out.stdout);
    let line = stdout
        .lines()
        .find(|l| !l.trim().is_empty())
        .expect("an MCP response");
    let resp: Value = serde_json::from_str(line).unwrap();
    assert_eq!(resp["result"]["isError"], false, "{resp}");
    let payload: Value =
        serde_json::from_str(resp["result"]["content"][0]["text"].as_str().unwrap()).unwrap();
    assert_eq!(payload["mine"][0]["number"], 7, "{payload}");
    let check_state = payload["mine"][0]["check_state"]
        .as_str()
        .expect("check_state");
    assert!(check_state.contains(NOTE), "{payload}");
    assert!(check_state.starts_with("fail"), "{payload}");
}

#[test]
fn another_error_still_fails_pr_list_over_the_api() {
    let fake = ghfake::Fake::without_pr("");
    fake.store_github_token("github.com", "o", "tok-o");
    let errors = [refused_check(0), reviews_refused()];
    let api = stub::serve(vec![Route::new(
        "POST",
        "/graphql",
        200,
        &answer("FAILURE", &errors),
    )]);
    fake.serve_graphql_with_errors(&answer("FAILURE", &errors), "gh: Reviews are off limits");
    let url = api.url();

    let out = fake.devkit_here_with_env(&["pr", "list", "--mine", "--no-cache"], &[
        ("COLUMNS", "200"),
        ("DEVKIT_TEST_GITHUB_API", url.as_str()),
    ]);

    let stdout = String::from_utf8_lossy(&out.stdout);
    let stderr = String::from_utf8_lossy(&out.stderr);
    assert!(!out.status.success(), "{out:?}");
    assert!(stderr.contains("Reviews are off limits"), "{out:?}");
    assert!(!stdout.contains("#7"), "{stdout}");
}

#[test]
fn another_error_still_fails_pr_list_through_gh() {
    let fake = ghfake::Fake::without_pr("");
    let errors = [refused_check(0), reviews_refused()];
    fake.serve_graphql_with_errors(&answer("FAILURE", &errors), "gh: Reviews are off limits");

    let out = fake.devkit_here_with_env(&["pr", "list", "--mine", "--no-cache"], &[(
        "COLUMNS", "200",
    )]);

    let stdout = String::from_utf8_lossy(&out.stdout);
    let stderr = String::from_utf8_lossy(&out.stderr);
    assert!(!out.status.success(), "{out:?}");
    assert!(stderr.contains("Reviews are off limits"), "{out:?}");
    assert!(!stdout.contains("#7"), "{stdout}");
}

fn reviews_refused() -> Value {
    json!({
        "type": "FORBIDDEN",
        "path": ["search", "nodes", 0, "reviews"],
        "message": "Reviews are off limits"
    })
}
