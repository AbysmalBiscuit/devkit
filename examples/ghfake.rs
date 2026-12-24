//! A `gh` stand-in for the integration tests, copied into place as `gh` (or
//! `gh.exe`) on a test's `PATH`.
//!
//! A binary rather than a shell script because `Command::new("gh")` resolves
//! `.exe` and nothing else on Windows, so a `.cmd` or `.bat` on `PATH` is never
//! found and every test driving `gh` would be Unix-only.
//!
//! `GHFAKE_DIR` names a directory of canned answers. Each verb reads one file
//! from it, falling back to an empty answer when the file is absent, and every
//! argument vector is appended to `gh.log` there.
//!
//! Each call also appends a line to `gh_env.log` there: the argument vector, a
//! tab, `GH_TOKEN=` and its value or `-` when unset, a tab, then
//! `GH_ENTERPRISE_TOKEN=` and its value or `-`. An `auth_token.txt` there is
//! printed as the answer to `gh auth token`.
//!
//! A `refuse_graphql` file there makes every GraphQL-backed verb fail with
//! HTTP 403, as the Claude Code cloud proxy does, while `gh api` REST calls
//! still answer. A non-empty file is the stderr that failure prints. A
//! `create_error.txt` there makes `gh pr create` and the REST creates of a
//! pull request and an issue fail with its contents on stderr, and a
//! `list_error.txt` makes `gh pr list` fail the same way.
//!
//! A query answers from `graphql.json` and a mutation from
//! `graphql_mutation.json`, unless a `graphql_<n>.json` or
//! `graphql_mutation_<n>.json` answers the n-th call of its kind. A
//! `graphql_errors.txt` there makes every `gh api graphql` call also print its
//! contents on stderr and exit 1, as `gh` does for a response that lists
//! errors. The REST read of PR `<n>` answers from `rest_pull_<n>.json` the same
//! way, unless a `rest_pull_<n>_<k>.json` answers its k-th read. A PATCH of
//! issue `<n>` answers from `rest_issue_<n>_patch.json` when that file exists.
//! Otherwise a PATCH of its `status` is a 404, and any other PATCH answers with
//! the issue's number and URL. The REST create of an issue answers from
//! `rest_issue_create.json`, and the milestones from `rest_milestones.json`,
//! each with a default. The planning statuses answer from
//! `rest_planning_statuses.json`, a 404 when absent.
//!
//! A `no_issue_status` file there makes every query that asks for an issue's
//! own status fail with that text on stderr, as `gh` does on a server whose
//! issues have no such field.
//!
//! A `hang` file there makes every call, once logged, wait until the file is
//! removed, as a tracker that stops answering would; it gives up after a
//! minute so a test that forgets it leaves no process behind for long.
//!
//! `pr create`, `pr edit` and a REST `PATCH` of a pull request each keep the
//! argument vector they were handed in `pr_create.args`, `pr_edit.args` and
//! `rest_pull_patch.args`, since `gh.log` cannot hold a multi-line body whole.

use std::{
    io::Write,
    path::{Path, PathBuf},
};

/// The file a verb answers from, and what to say when the test did not write
/// one. `None` means the verb answers nothing and only reports an exit status.
fn canned(args: &str) -> Option<(&'static str, &'static str)> {
    if args.starts_with("pr list --search") {
        return Some(("pr_search.json", "[]"));
    }
    if args.starts_with("pr list") {
        return Some(("pr_list.json", "[]"));
    }
    if args.starts_with("pr create") {
        return Some(("pr_create.txt", ""));
    }
    None
}

/// Verbs that succeed silently. `auth token` is deliberately absent: it must
/// fail so a run resolves no bearer token and takes its `gh` fallback.
fn succeeds_silently(args: &str) -> bool {
    args.starts_with("pr ready") || args.starts_with("pr edit") || args.starts_with("pr checkout")
}

fn read_or(dir: &Path, file: &str, fallback: &str) -> String {
    std::fs::read_to_string(dir.join(file)).unwrap_or_else(|_| fallback.to_string())
}

/// The 1-based number of this `kind` of call, counted in a file beside the
/// answers.
fn next_count(dir: &Path, kind: &str) -> u64 {
    let counter = dir.join(format!("{kind}.count"));
    let n = read_or(dir, &format!("{kind}.count"), "0")
        .trim()
        .parse::<u64>()
        .unwrap_or(0)
        + 1;
    let _ = std::fs::write(counter, n.to_string());
    n
}

/// The file that answers this call of `kind`: `<kind>_<n>.json` for its
/// n-th call when the test wrote one, else `<kind>.json`.
fn answer_for(dir: &Path, kind: &str) -> String {
    let nth = format!("{kind}_{}.json", next_count(dir, kind));
    if dir.join(&nth).exists() {
        nth
    } else {
        format!("{kind}.json")
    }
}

fn uses_graphql(args: &str) -> bool {
    args.starts_with("api graphql") || args.starts_with("pr ")
}

/// Exit 1 with `create_error.txt` on stderr, when the test wrote one.
fn fail_create(dir: &Path) {
    if let Ok(stderr) = std::fs::read_to_string(dir.join("create_error.txt")) {
        eprintln!("{stderr}");
        std::process::exit(1);
    }
}

/// Print `file`, or fail the way `gh api` reports a 404.
fn serve_or_404(dir: &Path, file: &str) {
    match std::fs::read_to_string(dir.join(file)) {
        Ok(body) => print!("{body}"),
        Err(_) => {
            print!(r#"{{"message":"Not Found","status":"404"}}"#);
            eprintln!("gh: Not Found (HTTP 404)");
            std::process::exit(1);
        }
    }
}

/// Answer `gh api [--hostname H] [--method M] PATH [-f k=v]...` from the
/// REST fixtures.
fn rest(dir: &Path, args: &[String]) {
    let method = args
        .iter()
        .position(|a| a == "--method" || a == "-X")
        .and_then(|i| args.get(i + 1))
        .map_or("GET", String::as_str);
    let Some(path) = args
        .iter()
        .find(|a| a.starts_with("repos/") || a.starts_with("search/") || a.as_str() == "user")
    else {
        std::process::exit(1);
    };
    let path = path.split('?').next().unwrap_or_default();
    let segments: Vec<&str> = path.split('/').collect();
    match (method, segments.as_slice()) {
        ("GET", ["user"]) => print!(r#"{{"login":"LevValle"}}"#),
        ("GET", ["repos", _, _, "pulls"]) => print!("{}", read_or(dir, "rest_pulls.json", "[]")),
        ("POST", ["repos", _, _, "pulls"]) => {
            fail_create(dir);
            serve_or_404(dir, "rest_pull_create.json")
        }
        ("GET", ["repos", _, _, "pulls", n]) => {
            serve_or_404(dir, &answer_for(dir, &format!("rest_pull_{n}")))
        }
        ("PATCH", ["repos", _, _, "pulls", n]) => {
            let _ = std::fs::write(dir.join("rest_pull_patch.args"), args.join("\0"));
            serve_or_404(dir, &format!("rest_pull_{n}.json"))
        }
        ("GET", ["search", "issues"]) => print!(
            "{}",
            read_or(dir, "rest_search_issues.json", r#"{"items":[]}"#)
        ),
        ("GET", ["repos", _, _, "issues"]) => print!("{}", read_or(dir, "rest_issues.json", "[]")),
        ("GET", ["repos", _, _, "issues", n]) => serve_or_404(dir, &format!("rest_issue_{n}.json")),
        ("POST", ["repos", _, _, "issues"]) => {
            fail_create(dir);
            print!(
                "{}",
                read_or(
                    dir,
                    "rest_issue_create.json",
                    r#"{"number":42,"html_url":"https://github.com/o/r/issues/42"}"#
                )
            )
        }
        ("PATCH", ["repos", _, _, "issues", n]) => {
            let file = format!("rest_issue_{n}_patch.json");
            if args.iter().any(|a| a.starts_with("status=")) {
                serve_or_404(dir, &file)
            } else {
                let edited =
                    format!(r#"{{"number":{n},"html_url":"https://github.com/o/r/issues/{n}"}}"#);
                print!("{}", read_or(dir, &file, &edited))
            }
        }
        ("POST" | "DELETE", ["repos", _, _, "issues", _, "labels" | "assignees", ..]) => {
            print!("[]")
        }
        ("GET", ["repos", _, _, "labels", name]) => print!(r#"{{"name":"{name}"}}"#),
        ("GET", ["repos", _, _, "milestones"]) => print!(
            "{}",
            read_or(
                dir,
                "rest_milestones.json",
                r#"[{"number":1,"title":"v1.0"}]"#
            )
        ),
        ("GET", ["repos", _, _, "planning-statuses"]) => {
            serve_or_404(dir, "rest_planning_statuses.json")
        }
        ("GET", ["repos", _, _, "issues", n, "dependencies", "blocked_by"]) => print!(
            "{}",
            read_or(dir, &format!("rest_issue_{n}_blocked_by.json"), "[]")
        ),
        ("GET", ["repos", _, _, "issues", n, "parent"]) => {
            serve_or_404(dir, &format!("rest_issue_{n}_parent.json"))
        }
        ("GET", ["repos", _, _, "issues", n, "events"]) => {
            print!(
                "{}",
                read_or(dir, &format!("rest_issue_{n}_events.json"), "[]")
            )
        }
        ("GET", ["repos", _, _, "pulls", _, "requested_reviewers"]) => print!(
            "{}",
            read_or(
                dir,
                "rest_requested_reviewers.json",
                r#"{"users":[],"teams":[]}"#
            )
        ),
        ("POST", ["repos", _, _, "pulls", _, "requested_reviewers"]) => print!("{{}}"),
        ("GET", ["repos", _, _, "pulls", _, "reviews"]) => {
            print!("{}", read_or(dir, "rest_reviews.json", "[]"))
        }
        _ => std::process::exit(1),
    }
}

fn main() {
    let dir = PathBuf::from(std::env::var("GHFAKE_DIR").expect("GHFAKE_DIR"));
    let args: Vec<String> = std::env::args().skip(1).collect();
    let joined = args.join(" ");

    if let Ok(mut log) = std::fs::OpenOptions::new()
        .create(true)
        .append(true)
        .open(dir.join("gh.log"))
    {
        // One write per line: concurrent fakes append to the same log, and
        // `writeln!` on an unbuffered `File` writes the newline separately.
        let _ = log.write_all(format!("{joined}\n").as_bytes());
    }
    if let Ok(mut log) = std::fs::OpenOptions::new()
        .create(true)
        .append(true)
        .open(dir.join("gh_env.log"))
    {
        let token = |name: &str| std::env::var(name).unwrap_or_else(|_| "-".into());
        let line = format!(
            "{joined}\tGH_TOKEN={}\tGH_ENTERPRISE_TOKEN={}\n",
            token("GH_TOKEN"),
            token("GH_ENTERPRISE_TOKEN"),
        );
        let _ = log.write_all(line.as_bytes());
    }
    if joined.starts_with("auth token")
        && let Ok(token) = std::fs::read_to_string(dir.join("auth_token.txt"))
    {
        print!("{token}");
        return;
    }

    let hang = dir.join("hang");
    let hung_at = std::time::Instant::now();
    while hang.exists() && hung_at.elapsed() < std::time::Duration::from_secs(60) {
        std::thread::sleep(std::time::Duration::from_millis(50));
    }

    // `gh.log` joins with spaces and newlines, which a multi-line body also
    // contains, so the argument vector each PR write was handed is kept whole.
    for verb in ["create", "edit"] {
        if joined.starts_with(&format!("pr {verb}")) {
            let _ = std::fs::write(dir.join(format!("pr_{verb}.args")), args.join("\0"));
        }
    }

    if uses_graphql(&joined)
        && let Ok(stderr) = std::fs::read_to_string(dir.join("refuse_graphql"))
    {
        match stderr.as_str() {
            "" => eprintln!(
                "HTTP 403: GitHub GraphQL is not available from Claude Code sessions; use the \
                 REST API (https://api.github.com/graphql)"
            ),
            stderr => eprintln!("{stderr}"),
        }
        std::process::exit(1);
    }
    if joined.starts_with("pr create") {
        fail_create(&dir);
    }
    if joined.starts_with("pr list")
        && let Ok(stderr) = std::fs::read_to_string(dir.join("list_error.txt"))
    {
        eprintln!("{stderr}");
        std::process::exit(1);
    }
    if let Some((file, fallback)) = canned(&joined) {
        print!("{}", read_or(&dir, file, fallback));
        return;
    }
    if joined.contains("status { name category")
        && let Ok(stderr) = std::fs::read_to_string(dir.join("no_issue_status"))
    {
        eprintln!("{stderr}");
        std::process::exit(1);
    }
    if joined.starts_with("api graphql") {
        let kind = if joined.contains("query=mutation") {
            "graphql_mutation"
        } else {
            "graphql"
        };
        match std::fs::read_to_string(dir.join(answer_for(&dir, kind))) {
            Ok(answer) => print!("{answer}"),
            Err(_) => std::process::exit(1),
        }
        if let Ok(stderr) = std::fs::read_to_string(dir.join("graphql_errors.txt")) {
            eprintln!("{stderr}");
            std::process::exit(1);
        }
        return;
    }
    if joined.starts_with("api ") {
        rest(&dir, &args);
        return;
    }
    if succeeds_silently(&joined) {
        return;
    }
    std::process::exit(1);
}
