//! GitHub tokens that `devkit auth github` stores per owner, and the one a run
//! sends. Every token here is made up.

#[path = "common/ghfake.rs"]
mod ghfake;

use std::{
    io::{ErrorKind, Write},
    process::{Child, Output, Stdio},
    time::{Duration, Instant},
};

use devkit_common::http::stub::{self, Route, Stub};

const API_ENV: &str = "DEVKIT_TEST_GITHUB_API";
const STDIN_DEADLINE: Duration = Duration::from_secs(20);
const STDIN_POLL: Duration = Duration::from_millis(20);
const REQUIRE_REVIEWER: &str = "require_pr_reviewer = true";
const GRAPHQL_REFUSED: &str = r#"{"message":"GitHub GraphQL is not available"}"#;
const ACME_APP: &str = "\n[forge]\nkind = \"github\"\nrepo = \"acme/app\"\n\n[github]\nissues_repo = \"track/issues\"\nstatus_source = \"issue\"\n\n[tracker]\nkind = \"github\"\n\n[ticket.events.start]\nto = \"In progress\"\n";
const PLANNING_STATUSES: &str = r#"[{"id":3,"name":"Todo","category":"planned"},{"id":4,"name":"In progress","category":"started"}]"#;
const ACME_BOARD: &str = "\n[forge]\nkind = \"github\"\nrepo = \"acme/app\"\n\n[github]\nissues_repo = \"acme/app\"\nproject = 3\nstatus_source = \"project\"\n\n[tracker]\nkind = \"github\"\n";
const ACME_FIELDS: &str = "\n[forge]\nkind = \"github\"\nrepo = \"acme/app\"\n\n[github]\nissues_repo = \"acme/app\"\nproject = 3\nstatus_source = \"issue\"\n\n[tracker]\nkind = \"github\"\n\n[ticket.fields.github.estimate]\ntype = \"number\"\nwhere = { project_field = \"F\", name = \"Estimate\" }\n";
const PAGE: &str = "https://github.com/settings/personal-access-tokens/new?";

#[test]
fn a_token_github_accepts_is_stored_for_the_projects_owner() {
    let fake = ghfake::Fake::without_pr("");
    let api = ok_user();
    let out = fake.devkit_here_with_env(&["auth", "github", "--token", "tok-o"], &[(
        API_ENV,
        &api.url(),
    )]);
    let output = text(&out);

    assert!(out.status.success(), "the token must be accepted: {output}");
    assert_eq!(
        last_user_auth(&api).as_deref(),
        Some("Bearer tok-o"),
        "the token must be checked against /user: {output}"
    );
    assert_eq!(
        stored(&fake, "github.com", "o").as_deref(),
        Some("tok-o"),
        "the token must be stored for the project's owner: {output}"
    );
    assert!(
        !output.contains("tok-o"),
        "the token must not be printed: {output}"
    );
    let stdout = String::from_utf8_lossy(&out.stdout);
    assert!(
        stdout.contains("repositories of o on github.com") && stdout.contains("me"),
        "stdout must name the owner and the login: {output}"
    );
}

#[test]
fn a_token_on_standard_input_is_stored() {
    let fake = ghfake::Fake::without_pr("");
    let api = ok_user();
    let out = run_with_stdin(
        &fake,
        &["auth", "github", "--token", "-"],
        &[(API_ENV, &api.url())],
        "tok-o\n",
    );
    let output = text(&out);

    assert!(out.status.success(), "the token must be accepted: {output}");
    assert_eq!(
        last_user_auth(&api).as_deref(),
        Some("Bearer tok-o"),
        "the token from standard input must be checked against /user: {output}"
    );
    assert_eq!(
        stored(&fake, "github.com", "o").as_deref(),
        Some("tok-o"),
        "the token from standard input must be stored for the owner: {output}"
    );
    assert!(
        !output.contains("tok-o"),
        "the token must not be printed: {output}"
    );
}

#[test]
fn an_open_standard_input_does_not_hold_the_report() {
    let fake = ghfake::Fake::without_pr("");
    fake.store_github_token("github.com", "o", "tok-stored");
    let api = ok_user();
    let out = run_with_open_stdin(&fake, &["auth", "github"], &[(API_ENV, &api.url())]);
    let output = text(&out);

    assert!(
        out.status.success(),
        "the stored token must verify: {output}"
    );
    let stdout = String::from_utf8_lossy(&out.stdout);
    assert!(
        stdout.contains("me") && stdout.contains("github.com/o"),
        "stdout must name the login and the host and owner: {output}"
    );
}

#[test]
fn text_on_standard_input_without_the_flag_is_not_a_token() {
    let fake = ghfake::Fake::without_pr("");
    fake.store_github_token("github.com", "o", "tok-stored");
    let before = std::fs::read_to_string(fake.secrets_file()).expect("read secrets file");
    let api = ok_user();
    let out = run_with_stdin(
        &fake,
        &["auth", "github"],
        &[(API_ENV, &api.url())],
        "unrelated line\n",
    );
    let output = text(&out);

    for r in api.requests() {
        assert!(
            !r.header("Authorization")
                .unwrap_or_default()
                .contains("unrelated"),
            "{} must not carry the stdin text: {output}",
            r.path
        );
    }
    assert_eq!(
        std::fs::read_to_string(fake.secrets_file()).expect("read secrets file"),
        before,
        "text on standard input must leave the secrets file unchanged: {output}"
    );
    assert!(
        !output.contains("unrelated"),
        "the stdin text must not be printed: {output}"
    );
    let stdout = String::from_utf8_lossy(&out.stdout);
    assert!(
        out.status.success() && stdout.contains("me") && stdout.contains("github.com/o"),
        "the stored token's identity must be reported: {output}"
    );
}

#[test]
fn an_owner_without_a_token_fails_at_once_off_a_terminal() {
    let fake = ghfake::Fake::without_pr("");
    let api = ok_user();
    let out = run_with_open_stdin(&fake, &["auth", "github", "--owner", "acme"], &[(
        API_ENV,
        &api.url(),
    )]);
    let output = text(&out);

    assert!(!out.status.success(), "no token must fail: {output}");
    let stderr = String::from_utf8_lossy(&out.stderr);
    assert!(
        stderr.contains("--token -"),
        "stderr must name the flag that reads a token from standard input: {output}"
    );
    assert!(
        api.requests().is_empty(),
        "no request may be sent without a token: {output}"
    );
    assert!(
        !fake.secrets_file().exists(),
        "no secrets file may be created without a token: {output}"
    );
}

#[test]
fn new_prints_the_page_and_the_store_command_off_a_terminal() {
    let fake = ghfake::Fake::without_pr("");
    let api = ok_user();
    let out = run_with_open_stdin(&fake, &["auth", "github", "--new"], &[(
        API_ENV,
        &api.url(),
    )]);
    let output = text(&out);
    let stdout = String::from_utf8_lossy(&out.stdout);

    assert!(
        out.status.success(),
        "--new must succeed off a terminal: {output}"
    );
    let page = page_in(&stdout);
    for part in [
        "target_name=o",
        "issues=write",
        "pull_requests=write",
        "contents=read",
        "statuses=read",
        "expires_in=",
    ] {
        assert!(page.contains(part), "the page must carry {part}: {page}");
    }
    assert!(
        !page.contains("organization_projects"),
        "a repository without a board must not ask for projects: {page}"
    );
    assert!(
        stdout.contains("devkit auth github --token - --owner o"),
        "stdout must name the command that stores the token: {output}"
    );
    assert!(
        !fake.secrets_file().exists(),
        "no secrets file may be created before a token is pasted: {output}"
    );
    assert!(
        api.requests().is_empty(),
        "no request may be sent before a token is pasted: {output}"
    );
}

#[test]
fn new_names_the_owner_given() {
    let fake = ghfake::Fake::without_pr("");
    let api = ok_user();
    let out = run_with_open_stdin(&fake, &["auth", "github", "--new", "--owner", "Acme"], &[(
        API_ENV,
        &api.url(),
    )]);
    let output = text(&out);
    let stdout = String::from_utf8_lossy(&out.stdout);

    assert!(
        out.status.success(),
        "--new must succeed off a terminal: {output}"
    );
    assert!(
        page_in(&stdout).contains("target_name=Acme"),
        "the page must name the owner given: {output}"
    );
    assert!(
        stdout.contains("--token - --owner Acme"),
        "stdout must store the token for the owner given: {output}"
    );
}

#[test]
fn new_asks_for_projects_when_an_organization_owns_the_board() {
    let fake = ghfake::Fake::with_origin_and(ACME_BOARD, "git@github.com:acme/app.git");
    let api = board_owner_is("Organization");
    let out = run_with_open_stdin(&fake, &["auth", "github", "--new"], &[(
        API_ENV,
        &api.url(),
    )]);
    let output = text(&out);
    let stdout = String::from_utf8_lossy(&out.stdout);

    assert!(
        out.status.success(),
        "--new must succeed off a terminal: {output}"
    );
    assert!(
        page_in(&stdout).contains("organization_projects=write"),
        "an organization's board needs project access on the page: {output}"
    );
}

#[test]
fn new_warns_that_no_token_reaches_a_users_board() {
    let fake = ghfake::Fake::with_origin_and(ACME_BOARD, "git@github.com:acme/app.git");
    let api = board_owner_is("User");
    let out = run_with_open_stdin(&fake, &["auth", "github", "--new"], &[(
        API_ENV,
        &api.url(),
    )]);
    let output = text(&out);
    let stdout = String::from_utf8_lossy(&out.stdout);

    assert!(
        out.status.success(),
        "--new must succeed off a terminal: {output}"
    );
    assert!(
        !page_in(&stdout).contains("organization_projects"),
        "a user's board takes no project access on the page: {output}"
    );
    let warning = stdout
        .find("status_source = \"issue\"")
        .expect("stdout must warn about the status source");
    let page = stdout.find(PAGE).expect("stdout must print the page");
    assert!(
        warning < page,
        "the warning must come before the page it applies to: {output}"
    );
}

#[test]
fn new_asks_for_projects_when_a_ticket_field_is_on_an_organizations_board() {
    let fake = ghfake::Fake::with_origin_and(ACME_FIELDS, "git@github.com:acme/app.git");
    let api = board_owner_is("Organization");
    let out = run_with_open_stdin(&fake, &["auth", "github", "--new"], &[(
        API_ENV,
        &api.url(),
    )]);
    let output = text(&out);
    let stdout = String::from_utf8_lossy(&out.stdout);

    assert!(
        out.status.success(),
        "--new must succeed off a terminal: {output}"
    );
    assert!(
        page_in(&stdout).contains("organization_projects=write"),
        "a ticket field on an organization's board needs project access on the page: {output}"
    );
}

#[test]
fn new_warns_that_no_token_reaches_ticket_fields_on_a_users_board() {
    let fake = ghfake::Fake::with_origin_and(ACME_FIELDS, "git@github.com:acme/app.git");
    let api = board_owner_is("User");
    let out = run_with_open_stdin(&fake, &["auth", "github", "--new"], &[(
        API_ENV,
        &api.url(),
    )]);
    let output = text(&out);
    let stdout = String::from_utf8_lossy(&out.stdout);

    assert!(
        out.status.success(),
        "--new must succeed off a terminal: {output}"
    );
    assert!(
        !page_in(&stdout).contains("organization_projects"),
        "a user's board takes no project access on the page: {output}"
    );
    let warning = stdout
        .find("Ticket fields on that project do not work with this token")
        .expect("stdout must warn that ticket fields do not work with this token");
    let page = stdout.find(PAGE).expect("stdout must print the page");
    assert!(
        warning < page,
        "the warning must come before the page it applies to: {output}"
    );
}

#[test]
fn a_refused_token_does_not_stop_the_owner_read() {
    let fake = ghfake::Fake::with_origin_and(ACME_BOARD, "git@github.com:acme/app.git");
    fake.store_github_token("github.com", "acme", "tok-old");
    let api = stub::serve(vec![
        Route::new(
            "GET",
            "/users/acme",
            401,
            r#"{"message":"Bad credentials"}"#,
        )
        .once(),
        Route::new("GET", "/users/acme", 200, r#"{"type":"Organization"}"#),
    ]);
    let out = run_with_open_stdin(&fake, &["auth", "github", "--new"], &[(
        API_ENV,
        &api.url(),
    )]);
    let output = text(&out);
    let stdout = String::from_utf8_lossy(&out.stdout);

    assert!(
        out.status.success(),
        "--new must succeed off a terminal: {output}"
    );
    assert!(
        page_in(&stdout).contains("organization_projects=write"),
        "the owner read must still decide the page after a refused token: {output}"
    );
    let owner_read = api
        .requests()
        .into_iter()
        .rev()
        .find(|r| r.path.starts_with("/users/acme"))
        .expect("the owner must be read");
    assert!(
        owner_read.header("Authorization").is_none(),
        "the owner read after a refusal must send no token: {output}"
    );
    assert!(
        !output.contains("tok-old"),
        "a refused token must not be printed: {output}"
    );
}

#[test]
fn new_takes_no_token_value() {
    let fake = ghfake::Fake::without_pr("");
    let out = run_with_open_stdin(&fake, &["auth", "github", "--new", "--token", "tok-o"], &[]);
    let output = text(&out);

    assert!(
        !out.status.success(),
        "--new must not take a token value: {output}"
    );
    assert!(
        !fake.secrets_file().exists(),
        "no secrets file may be created by a rejected --new: {output}"
    );
    let stderr = String::from_utf8_lossy(&out.stderr);
    assert!(
        stderr.contains("--new"),
        "stderr must name the rejected flag: {output}"
    );
}

/// The hidden prompt reads the controlling terminal, so `setsid --ctty` gives
/// the run one of its own.
#[cfg(target_os = "linux")]
#[test]
fn a_pasted_token_is_checked_and_stored_for_the_owner_in_the_url() {
    use std::{fs::File, io::Read};

    let fake = ghfake::Fake::with_origin_and(ACME_BOARD, "git@github.com:acme/app.git");
    fake.record_browser();
    let api = board_owner_is("User");
    let size = nix::pty::Winsize {
        ws_row: 24,
        ws_col: 80,
        ws_xpixel: 0,
        ws_ypixel: 0,
    };
    let pair = nix::pty::openpty(&size, None).expect("open a pseudoterminal");
    let base = fake.devkit_cmd();
    let mut cmd = std::process::Command::new("setsid");
    cmd.args(["--ctty", "--wait"])
        .arg(base.get_program())
        .args(["auth", "github", "--new"])
        .current_dir(fake.project())
        .env(API_ENV, api.url())
        .stdin(pair.slave)
        .stdout(File::create(fake.state().join("stdout.txt")).expect("create stdout.txt"))
        .stderr(File::create(fake.state().join("stderr.txt")).expect("create stderr.txt"));
    for (key, value) in base.get_envs() {
        match value {
            Some(value) => cmd.env(key, value),
            None => cmd.env_remove(key),
        };
    }
    let mut child = cmd.spawn().expect("spawn devkit under setsid");
    drop(cmd);

    let shown = || {
        format!(
            "stdout.txt:\n{}\nstderr.txt:\n{}",
            std::fs::read_to_string(fake.state().join("stdout.txt")).unwrap_or_default(),
            std::fs::read_to_string(fake.state().join("stderr.txt")).unwrap_or_default(),
        )
    };
    let mut master = File::from(pair.master);
    let mut seen = Vec::new();
    let mut buf = [0_u8; 1024];
    while !String::from_utf8_lossy(&seen).contains("Paste your GitHub token") {
        let n = match master.read(&mut buf) {
            Ok(n) if n > 0 => n,
            Ok(_) => panic!("the terminal closed before the prompt:\n{}", shown()),
            Err(e) => panic!("read the terminal: {e}\n{}", shown()),
        };
        seen.extend_from_slice(&buf[..n]);
    }
    // devkit leads the terminal's session, so its exit can kill an opener that
    // still runs.
    let deadline = Instant::now() + STDIN_DEADLINE;
    while fake.opened_page().is_none() {
        assert!(
            Instant::now() < deadline,
            "no browser page opened:\n{}",
            shown()
        );
        std::thread::sleep(STDIN_POLL);
    }
    master
        .write_all(b"tok-new\n")
        .expect("type the token at the prompt");
    let status = child.wait().expect("wait for devkit");

    assert!(
        status.success(),
        "a pasted token must be accepted:\n{}",
        shown()
    );
    assert_eq!(
        stored(&fake, "github.com", "acme").as_deref(),
        Some("tok-new"),
        "the pasted token must be stored for the owner in the URL:\n{}",
        shown()
    );
    assert_eq!(
        last_user_auth(&api).as_deref(),
        Some("Bearer tok-new"),
        "the pasted token must be the one checked:\n{}",
        shown()
    );

    let stdout = std::fs::read_to_string(fake.state().join("stdout.txt")).expect("read stdout");
    let stderr = std::fs::read_to_string(fake.state().join("stderr.txt")).expect("read stderr");
    let opened = fake.opened_page().expect("a page was opened");
    assert_eq!(
        opened.as_str(),
        page_in(&stdout),
        "the browser must get the page that stdout printed"
    );
    assert!(
        opened.contains("target_name=acme"),
        "the page must name the owner in the URL: {opened}"
    );
    let at_open = std::fs::read_to_string(fake.state().join("stdout_when_opened.txt"))
        .expect("read the stdout copy taken when the page opened");
    assert!(
        at_open.contains("status_source = \"issue\""),
        "the warning must be printed before the page opens: {at_open}"
    );
    assert!(
        !stdout.contains("tok-new") && !stderr.contains("tok-new"),
        "the pasted token must not be printed:\n{}",
        shown()
    );
}

#[test]
fn owner_names_another_owner() {
    let fake = ghfake::Fake::without_pr("");
    let api = ok_user();
    let out = fake.devkit_here_with_env(
        &["auth", "github", "--token", "tok-o", "--owner", "Acme"],
        &[(API_ENV, &api.url())],
    );
    let output = text(&out);

    assert!(out.status.success(), "the token must be accepted: {output}");
    assert_eq!(
        stored(&fake, "github.com", "acme").as_deref(),
        Some("tok-o"),
        "--owner must store the token under that owner: {output}"
    );
    assert_eq!(
        stored(&fake, "github.com", "o"),
        None,
        "the project's owner must not receive the token: {output}"
    );
}

#[test]
fn a_token_github_refuses_is_not_stored() {
    let fake = ghfake::Fake::without_pr("");
    let api = user_answers(401, r#"{"message":"Bad credentials"}"#);
    let out = fake.devkit_here_with_env(&["auth", "github", "--token", "tok-o"], &[(
        API_ENV,
        &api.url(),
    )]);
    let output = text(&out);

    assert!(!out.status.success(), "a refused token must fail: {output}");
    assert!(
        output.contains("Bad credentials"),
        "the refusal must reach the output: {output}"
    );
    assert!(
        !fake.secrets_file().exists(),
        "a refused token must not create the secrets file: {output}"
    );
    assert!(
        !output.contains("tok-o"),
        "the token must not be printed: {output}"
    );
}

#[test]
fn no_token_and_no_flag_reports_the_identity() {
    let fake = ghfake::Fake::without_pr("");
    fake.store_github_token("github.com", "o", "tok-stored");
    let before = std::fs::read_to_string(fake.secrets_file()).expect("read secrets file");
    let api = ok_user();
    let out = fake.devkit_here_with_env(&["auth", "github"], &[(API_ENV, &api.url())]);
    let output = text(&out);

    assert!(
        out.status.success(),
        "the stored token must verify: {output}"
    );
    let stdout = String::from_utf8_lossy(&out.stdout);
    assert!(
        stdout.contains("me") && stdout.contains("github.com/o"),
        "stdout must name the login and the host and owner: {output}"
    );
    assert!(
        !output.contains("tok-stored"),
        "the stored token must not be printed: {output}"
    );
    assert_eq!(
        std::fs::read_to_string(fake.secrets_file()).expect("read secrets file"),
        before,
        "reporting the identity must leave the secrets file unchanged: {output}"
    );
}

#[test]
fn the_environment_wins_over_a_stored_token_and_a_stored_token_wins_over_gh() {
    let fake = ghfake::Fake::without_pr("");
    fake.store_github_token("github.com", "o", "tok-stored");
    fake.gh_is_logged_in("tok-gh");
    let api = ok_user();
    let url = api.url();

    let with_env = fake.devkit_here_with_env(&["auth", "github"], &[
        (API_ENV, &url),
        ("GH_TOKEN", "tok-env"),
    ]);
    let output = text(&with_env);
    assert_eq!(
        last_user_auth(&api).as_deref(),
        Some("Bearer tok-env"),
        "GH_TOKEN must win over the stored token: {output}"
    );
    assert!(
        String::from_utf8_lossy(&with_env.stdout).contains("GH_TOKEN"),
        "stdout must say the token came from GH_TOKEN: {output}"
    );

    let stored_out = fake.devkit_here_with_env(&["auth", "github"], &[(API_ENV, &url)]);
    let output = text(&stored_out);
    assert_eq!(
        last_user_auth(&api).as_deref(),
        Some("Bearer tok-stored"),
        "the stored token must win over gh: {output}"
    );

    let gh_only = ghfake::Fake::without_pr("");
    gh_only.gh_is_logged_in("tok-gh");
    let gh_out = gh_only.devkit_here_with_env(&["auth", "github"], &[(API_ENV, &url)]);
    let output = text(&gh_out);
    assert_eq!(
        last_user_auth(&api).as_deref(),
        Some("Bearer tok-gh"),
        "with no stored token, gh's token must be used: {output}"
    );
    assert!(
        String::from_utf8_lossy(&gh_out.stdout).contains("gh auth token"),
        "stdout must say the token came from gh auth token: {output}"
    );
}

#[test]
fn a_stored_token_stays_with_its_host_and_owner() {
    let fake = ghfake::Fake::without_pr("");
    fake.store_github_token("github.com", "other", "tok-other");
    fake.store_github_token("ghe.acme.test", "o", "tok-ghe");
    fake.gh_is_logged_in("tok-gh");
    let api = ok_user();
    let out = fake.devkit_here_with_env(&["auth", "github"], &[(API_ENV, &api.url())]);
    let output = text(&out);

    assert_eq!(
        last_user_auth(&api).as_deref(),
        Some("Bearer tok-gh"),
        "tokens for another owner or host must not be sent to github.com/o: {output}"
    );
}

#[test]
fn gh_gets_the_stored_token_in_the_variable_it_reads() {
    let fake = ghfake::Fake::new("", &ghfake::Pr {
        number: 1,
        state: "OPEN",
        is_draft: true,
        author: "someone-else",
    });
    fake.store_github_token("github.com", "o", "tok-stored");
    let pr = serde_json::json!({
        "number": 1, "state": "open", "merged_at": null,
        "html_url": "https://github.com/o/r/pull/1", "title": "fix it", "body": "",
        "head": { "ref": "lev/eng-1-fix", "sha": fake.head(), "repo": { "owner": { "login": "o" } } },
        "draft": true, "user": { "login": "someone-else" }
    });
    let api = stub::serve(vec![
        Route::new(
            "POST",
            "/graphql",
            403,
            r#"{"message":"GitHub GraphQL is not available"}"#,
        ),
        Route::new("GET", "/repos/o/r/pulls?", 200, &format!("[{pr}]")),
        Route::new("GET", "/repos/o/r/pulls/1", 200, &pr.to_string()),
    ]);
    let out = fake.issue_with_env(&["pr", "ready", "--no-push"], &[(API_ENV, &api.url())]);
    let output = text(&out);

    let gh_env = fake.gh_env();
    let line = gh_env
        .lines()
        .find(|l| l.starts_with("pr ready"))
        .unwrap_or("");
    let fields: Vec<&str> = line.split('\t').collect();
    assert!(
        fields.contains(&"GH_TOKEN=tok-stored") && fields.contains(&"GH_ENTERPRISE_TOKEN=-"),
        "gh must get the stored token in GH_TOKEN: {gh_env}\n{output}"
    );
}

#[test]
fn gh_keeps_its_environment_without_a_stored_token() {
    let fake = ghfake::Fake::new(REQUIRE_REVIEWER, &ghfake::Pr {
        number: 1,
        state: "OPEN",
        is_draft: true,
        author: "someone-else",
    });
    let out = fake.issue(&["pr", "ready", "--no-push", "--to", "lev"]);
    let gh_env = fake.gh_env();

    assert!(!gh_env.is_empty(), "gh must run: {}", text(&out));
    for line in gh_env.lines() {
        let fields: Vec<&str> = line.split('\t').collect();
        assert!(
            fields.contains(&"GH_TOKEN=-") && fields.contains(&"GH_ENTERPRISE_TOKEN=-"),
            "gh must keep an unset environment without a stored token: {gh_env}"
        );
    }
}

#[test]
fn a_denied_stored_token_is_named() {
    let fake = ghfake::Fake::without_pr("");
    fake.store_github_token("github.com", "o", "tok-stored");
    let api = user_answers(
        403,
        r#"{"message":"Resource not accessible by personal access token"}"#,
    );
    let out = fake.devkit_here_with_env(&["auth", "github"], &[(API_ENV, &api.url())]);
    let output = text(&out);

    assert!(
        output.contains("github.com/o"),
        "the denied token's host and owner must be named: {output}"
    );
    assert!(
        !output.contains("tok-stored"),
        "the denied token must not be printed: {output}"
    );
}

#[test]
fn issues_and_pull_requests_each_carry_their_owners_token() {
    let fake = ghfake::Fake::with_origin_and(ACME_APP, "git@github.com:acme/app.git");
    store_owner_tokens(&fake, "github.com", &[
        ("acme", "tok-acme"),
        ("track", "tok-track"),
    ]);
    fake.gh_is_logged_in("tok-gh");
    let pr = pr_payload(fake.head(), "github.com", "acme", "app");
    let api = stub::serve(vec![
        Route::new("POST", "/graphql", 403, GRAPHQL_REFUSED),
        Route::new("GET", "/repos/acme/app/pulls?", 200, &format!("[{pr}]")),
        Route::new("GET", "/repos/acme/app/pulls/1", 200, &pr),
        Route::new(
            "GET",
            "/repos/track/issues/issues/65",
            200,
            &issue_body("Todo"),
        ),
        Route::new(
            "PATCH",
            "/repos/track/issues/issues/65",
            200,
            &issue_body("In progress"),
        ),
        Route::new(
            "GET",
            "/repos/track/issues/planning-statuses",
            200,
            PLANNING_STATUSES,
        ),
    ]);
    let started = fake.issue_with_env(&["event", "start", "65"], &[(API_ENV, &api.url())]);
    let ready = fake.issue_with_env(&["pr", "ready", "--no-push"], &[(API_ENV, &api.url())]);
    let output = format!("{}{}", text(&started), text(&ready));

    let requests = api.requests();
    let acme: Vec<_> = requests
        .iter()
        .filter(|r| r.path.starts_with("/repos/acme/"))
        .collect();
    let track: Vec<_> = requests
        .iter()
        .filter(|r| r.path.starts_with("/repos/track/"))
        .collect();
    assert!(!acme.is_empty() && !track.is_empty(), "{output}");
    for r in &acme {
        assert_eq!(
            r.header("Authorization"),
            Some("Bearer tok-acme"),
            "{} {output}",
            r.path
        );
    }
    for r in &track {
        assert_eq!(
            r.header("Authorization"),
            Some("Bearer tok-track"),
            "{} {output}",
            r.path
        );
    }
    for r in &requests {
        if r.method == "POST" && r.path.starts_with("/graphql") {
            if r.body.contains("acme") {
                assert_eq!(
                    r.header("Authorization"),
                    Some("Bearer tok-acme"),
                    "{output}"
                );
            } else if r.body.contains("track") {
                assert_eq!(
                    r.header("Authorization"),
                    Some("Bearer tok-track"),
                    "{output}"
                );
            }
        }
        assert!(
            !r.header("Authorization")
                .unwrap_or_default()
                .contains("tok-gh"),
            "{} must not carry gh's token: {output}",
            r.path
        );
    }

    let gh_env = fake.gh_env();
    let line = gh_env
        .lines()
        .find(|l| l.starts_with("pr ready"))
        .unwrap_or("");
    assert!(
        line.split('\t').any(|field| field == "GH_TOKEN=tok-acme"),
        "gh must get the acme token: {gh_env}\n{output}"
    );
}

#[test]
fn auth_github_reports_each_owners_identity() {
    let fake = ghfake::Fake::with_origin_and(ACME_APP, "git@github.com:acme/app.git");
    store_owner_tokens(&fake, "github.com", &[
        ("acme", "tok-acme"),
        ("track", "tok-track"),
    ]);
    fake.gh_is_logged_in("tok-gh");
    let api = ok_user();
    let out = fake.devkit_here_with_env(&["auth", "github"], &[(API_ENV, &api.url())]);
    let output = text(&out);

    assert!(
        out.status.success(),
        "both stored tokens must verify: {output}"
    );
    let users: Vec<_> = api
        .requests()
        .into_iter()
        .filter(|r| r.path.starts_with("/user"))
        .collect();
    assert_eq!(users.len(), 2, "one /user check per owner: {output}");
    for token in ["tok-acme", "tok-track"] {
        let want = format!("Bearer {token}");
        assert!(
            users
                .iter()
                .any(|r| r.header("Authorization") == Some(want.as_str())),
            "{token} must be checked against /user: {output}"
        );
    }
    let stdout = String::from_utf8_lossy(&out.stdout);
    assert!(
        stdout.contains("github.com/acme") && stdout.contains("github.com/track"),
        "stdout must name each owner's host and owner: {output}"
    );
    assert!(
        !output.contains("tok-acme") && !output.contains("tok-track"),
        "no stored token may be printed: {output}"
    );
}

#[test]
fn gh_reads_an_enterprise_token_for_an_enterprise_host() {
    let fake = ghfake::Fake::with_origin_and(
        "\n[forge]\nkind = \"github\"\nhost = \"ghe.acme.test\"\nrepo = \"o/r\"\n\n[github]\nissues_repo = \"o/r\"\n",
        "git@ghe.acme.test:o/r.git",
    );
    fake.store_github_token("ghe.acme.test", "o", "tok-ghe");
    let pr = pr_payload(fake.head(), "ghe.acme.test", "o", "r");
    let api = stub::serve(vec![
        Route::new("POST", "/graphql", 403, GRAPHQL_REFUSED),
        Route::new("GET", "/repos/o/r/pulls?", 200, &format!("[{pr}]")),
        Route::new("GET", "/repos/o/r/pulls/1", 200, &pr),
    ]);
    let out = fake.issue_with_env(&["pr", "ready", "--no-push"], &[(API_ENV, &api.url())]);
    let output = text(&out);

    let gh_env = fake.gh_env();
    let line = gh_env
        .lines()
        .find(|l| l.starts_with("pr ready"))
        .unwrap_or("");
    let fields: Vec<&str> = line.split('\t').collect();
    assert!(
        fields.contains(&"GH_ENTERPRISE_TOKEN=tok-ghe") && fields.contains(&"GH_TOKEN=-"),
        "gh must get the enterprise token in GH_ENTERPRISE_TOKEN: {gh_env}\n{output}"
    );
}

#[test]
fn gh_denying_the_stored_token_names_it() {
    let fake = ghfake::Fake::new("", &ghfake::Pr {
        number: 1,
        state: "OPEN",
        is_draft: true,
        author: "someone-else",
    });
    fake.store_github_token("github.com", "o", "tok-stored");
    fake.fail_graphql(
        "GraphQL: Resource not accessible by personal access token (markPullRequestReadyForReview)",
    );
    let pr = pr_payload(fake.head(), "github.com", "o", "r");
    let api = stub::serve(vec![
        Route::new("POST", "/graphql", 403, GRAPHQL_REFUSED),
        Route::new("GET", "/repos/o/r/pulls?", 200, &format!("[{pr}]")),
        Route::new("GET", "/repos/o/r/pulls/1", 200, &pr),
    ]);
    let out = fake.issue_with_env(&["pr", "ready", "--no-push"], &[(API_ENV, &api.url())]);
    let stderr = String::from_utf8_lossy(&out.stderr);

    assert!(
        !out.status.success(),
        "a denied token must fail the ready: {}",
        text(&out)
    );
    assert!(
        stderr.contains("github.com/o"),
        "the denied token's host and owner must be named: {stderr}"
    );
    assert!(
        !stderr.contains("tok-stored"),
        "the denied token must not be printed: {stderr}"
    );
}

#[test]
fn a_project_status_request_carries_the_projects_owner_token() {
    const PROJECT_APP: &str = "\n[forge]\nkind = \"github\"\nrepo = \"acme/app\"\n\n[github]\nissues_repo = \"track/issues\"\nstatus_source = \"project\"\nproject = \"planning/3\"\n\n[tracker]\nkind = \"github\"\n\n[ticket.events.start]\nto = \"In progress\"\n";
    let fake = ghfake::Fake::with_origin_and(PROJECT_APP, "git@github.com:acme/app.git");
    store_owner_tokens(&fake, "github.com", &[
        ("track", "tok-track"),
        ("planning", "tok-planning"),
    ]);
    fake.gh_is_logged_in("tok-gh");
    let api = stub::serve(vec![Route::new("POST", "/graphql", 403, GRAPHQL_REFUSED)]);
    let started = fake.issue_with_env(&["event", "start", "65"], &[(API_ENV, &api.url())]);
    let output = text(&started);

    let board: Vec<_> = api
        .requests()
        .into_iter()
        .filter(|r| r.path.starts_with("/graphql") && r.body.contains("projectV2"))
        .collect();
    assert!(
        !board.is_empty(),
        "no request read the project board: {output}"
    );
    for r in &board {
        assert_eq!(
            r.header("Authorization"),
            Some("Bearer tok-planning"),
            "{output}"
        );
    }
}

fn store_owner_tokens(fake: &ghfake::Fake, host: &str, tokens: &[(&str, &str)]) {
    let path = fake.secrets_file();
    std::fs::create_dir_all(path.parent().expect("secrets dir")).expect("create secrets dir");
    let lines: Vec<String> = tokens
        .iter()
        .map(|(owner, token)| format!("{owner} = \"{token}\""))
        .collect();
    std::fs::write(
        &path,
        format!("[github_tokens.\"{host}\"]\n{}\n", lines.join("\n")),
    )
    .expect("write secrets file");
}

fn pr_payload(head: &str, host: &str, owner: &str, repo: &str) -> String {
    serde_json::json!({
        "number": 1, "state": "open", "merged_at": null,
        "html_url": format!("https://{host}/{owner}/{repo}/pull/1"),
        "title": "fix it", "body": "",
        "head": { "ref": "lev/eng-1-fix", "sha": head, "repo": { "owner": { "login": owner } } },
        "draft": true, "user": { "login": "someone-else" }
    })
    .to_string()
}

fn issue_body(status: &str) -> String {
    serde_json::json!({
        "number": 65,
        "title": "An issue",
        "state": "open",
        "state_reason": null,
        "status": { "id": 4, "name": status, "category": "started" },
    })
    .to_string()
}

fn user_answers(status: u16, body: &str) -> Stub {
    stub::serve(vec![Route::new("GET", "/user", status, body)])
}

fn ok_user() -> Stub {
    user_answers(200, r#"{"login":"me"}"#)
}

fn board_owner_is(kind: &str) -> Stub {
    let owner = format!(r#"{{"login":"acme","type":"{kind}"}}"#);
    stub::serve(vec![
        Route::new("GET", "/users/acme", 200, &owner),
        Route::new("GET", "/user", 200, r#"{"login":"me"}"#),
    ])
}

fn page_in(stdout: &str) -> &str {
    stdout
        .lines()
        .map(str::trim)
        .find(|line| line.starts_with(PAGE))
        .unwrap_or_else(|| panic!("stdout must print the token page: {stdout}"))
}

fn last_user_auth(api: &Stub) -> Option<String> {
    api.requests()
        .iter()
        .rev()
        .find(|r| r.path.starts_with("/user"))
        .and_then(|r| r.header("Authorization"))
        .map(str::to_string)
}

fn stored(fake: &ghfake::Fake, host: &str, owner: &str) -> Option<String> {
    let text = std::fs::read_to_string(fake.secrets_file()).ok()?;
    let table: toml::Table = toml::from_str(&text).expect("the secrets file is TOML");
    table
        .get("github_tokens")?
        .get(host)?
        .get(owner)?
        .as_str()
        .map(str::to_string)
}

fn text(out: &Output) -> String {
    format!(
        "{}{}",
        String::from_utf8_lossy(&out.stdout),
        String::from_utf8_lossy(&out.stderr)
    )
}

fn spawn_piped(fake: &ghfake::Fake, args: &[&str], env: &[(&str, &str)]) -> Child {
    fake.devkit_cmd()
        .current_dir(fake.project())
        .args(args)
        .envs(env.iter().copied())
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .spawn()
        .expect("spawn devkit")
}

fn run_with_stdin(fake: &ghfake::Fake, args: &[&str], env: &[(&str, &str)], stdin: &str) -> Output {
    let mut child = spawn_piped(fake, args, env);
    match child
        .stdin
        .take()
        .expect("piped stdin")
        .write_all(stdin.as_bytes())
    {
        Ok(()) => {}
        Err(e) if e.kind() == ErrorKind::BrokenPipe => {}
        Err(e) => panic!("write stdin: {e}"),
    }
    child.wait_with_output().expect("wait for devkit")
}

/// Runs devkit with its standard input held open, as an idle pipe is, and
/// fails the test if it has not exited by [`STDIN_DEADLINE`].
fn run_with_open_stdin(fake: &ghfake::Fake, args: &[&str], env: &[(&str, &str)]) -> Output {
    let mut child = spawn_piped(fake, args, env);
    let stdin = child.stdin.take().expect("piped stdin");
    let deadline = Instant::now() + STDIN_DEADLINE;
    while child.try_wait().expect("poll devkit").is_none() {
        if Instant::now() >= deadline {
            child.kill().expect("kill devkit");
            child.wait().expect("reap devkit");
            panic!(
                "devkit {args:?} waited for standard input past {STDIN_DEADLINE:?}; it must not read standard input without --token -"
            );
        }
        std::thread::sleep(STDIN_POLL);
    }
    let out = child.wait_with_output().expect("collect devkit output");
    drop(stdin);
    out
}
