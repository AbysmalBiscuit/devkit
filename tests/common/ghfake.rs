//! A `gh` stand-in on `PATH`, for driving the PR commands end to end without a
//! GitHub account.
//!
//! The stand-in is the `ghfake` example binary, copied in under the name `gh`.
//! It answers each verb from a file in the same directory, so a test that wants
//! a different answer writes one before the run.
//!
//! It is a compiled binary rather than a script because a Windows spawn of
//! `gh` looks for `gh.exe` and consults no PATHEXT, so a `.cmd` would never be
//! found. It is an example rather than a workspace member because
//! `cargo test --no-run` builds examples but skips the bins of a member crate
//! with no tests of its own.
//!
//! Compile-time unused helpers are expected: different test binaries include
//! this module via `#[path]` and use different subsets of it.
#![allow(dead_code)]

use std::{path::Path, process::Command};

use devkit_git::template::{Step, Template};

/// A project the PR commands can run in, wired to a `gh` that answers from
/// fixtures and logs every argument vector it is handed.
pub struct Fake {
    project: tempfile::TempDir,
    bin: tempfile::TempDir,
    state: tempfile::TempDir,
    head: String,
}

/// One PR the fake `gh pr list` answers with.
pub struct Pr {
    pub number: u64,
    pub state: &'static str,
    pub is_draft: bool,
    /// The login that opened it. The reviewer gate reads this, so a test about
    /// self-review sets it to the same person it puts in the reviews payload.
    pub author: &'static str,
}

impl Fake {
    /// A repo on a feature branch with one commit, a `devkit.toml` carrying
    /// `extra` under `[defaults]`, and a `gh` on `PATH` reporting `pr`.
    ///
    /// `extra` lands at the end of `[defaults]`, so a caller that needs another
    /// table (`[templates]`, say) opens one there.
    pub fn new(extra: &str, pr: &Pr) -> Self {
        Self::build(extra, std::slice::from_ref(pr), None)
    }

    /// The same project, with `gh pr list` reporting every one of `prs` for
    /// the branch.
    pub fn with_prs(extra: &str, prs: &[Pr]) -> Self {
        Self::build(extra, prs, None)
    }

    /// The same project, with `gh pr list` reporting no PR at all.
    pub fn without_pr(extra: &str) -> Self {
        Self::build(extra, &[], None)
    }

    /// A project with no `[forge]` table and `origin` set to `url`, so the
    /// forge and every repository it acts on are detected from the remote.
    pub fn with_origin(url: &str) -> Self {
        Self::build("", &[], Some(url))
    }

    /// [`Fake::with_origin`] with `extra` appended to the config, which may
    /// open tables of its own (`[forge]`, say).
    pub fn with_origin_and(extra: &str, url: &str) -> Self {
        Self::build(extra, &[], Some(url))
    }

    fn build(extra_defaults: &str, prs: &[Pr], origin: Option<&str>) -> Self {
        let project = tempfile::tempdir().expect("project dir");
        let git = || devkit_git::Git::fixture(project.path());
        let template = Template::of(Path::new(env!("CARGO_TARGET_TMPDIR")), &TEMPLATE);
        template.copy_to(project.path());
        let head = template.head();
        let github = match origin {
            Some(url) => {
                git()
                    .args(["remote", "add", "origin", url])
                    .output()
                    .expect("git remote add");
                ""
            }
            None => "[forge]\nkind = \"github\"\nrepo = \"o/r\"\n\n[github]\nissues_repo = \"o/r\"",
        };

        std::fs::write(
            project.path().join("devkit.toml"),
            format!(
                r#"
[defaults]
worktree_root = "wts"
branch_prefix = "lev/"
baseline_ref = "origin/main"
baseline_dir = "b"
{extra_defaults}

{github}

[people.lev]
slack = "U_LEV"
github = "LevValle"

[people.bot]
slack = "U_BOT"
github = "sweeper[bot]"
"#
            ),
        )
        .expect("write devkit.toml");

        let bin = tempfile::tempdir().expect("fake bin dir");
        let listed: Vec<String> = prs.iter().map(|pr| pr_json(pr, &head)).collect();
        std::fs::write(
            bin.path().join("pr_list.json"),
            format!("[{}]", listed.join(",")),
        )
        .expect("write pr list payload");
        let listed: Vec<String> = prs.iter().map(|pr| rest_pr_json(pr, &head)).collect();
        std::fs::write(
            bin.path().join("rest_pulls.json"),
            format!("[{}]", listed.join(",")),
        )
        .expect("write REST pr list payload");
        install_fake_gh(bin.path());

        let state = tempfile::tempdir().expect("state dir");
        Fake {
            project,
            bin,
            state,
            head,
        }
    }

    /// Answer the REST read of PR `pr.number` with `pr`, at this project's
    /// head. Without one the fake reports that the PR does not exist.
    pub fn serve_pr(&self, pr: &Pr) {
        std::fs::write(
            self.bin
                .path()
                .join(format!("rest_pull_{}.json", pr.number)),
            rest_pr_json(pr, &self.head),
        )
        .expect("write REST pr");
    }

    /// Answer the REST read of PR `pr.number` with `pr` at commit `head`
    /// rather than this project's, as a PR carrying other work would read.
    pub fn serve_pr_at(&self, pr: &Pr, head: &str) {
        std::fs::write(
            self.bin
                .path()
                .join(format!("rest_pull_{}.json", pr.number)),
            rest_pr_json(pr, head),
        )
        .expect("write REST pr");
    }

    /// Answer the `n`-th REST read of PR `pr.number` (from 1) with `pr` at
    /// commit `head`, ahead of [`Fake::serve_pr`], as a forge that has not
    /// yet seen a push would.
    pub fn serve_pr_nth_at(&self, n: u64, pr: &Pr, head: &str) {
        std::fs::write(
            self.bin
                .path()
                .join(format!("rest_pull_{}_{n}.json", pr.number)),
            rest_pr_json(pr, head),
        )
        .expect("write REST pr");
    }

    /// [`Fake::serve_pr`] with `body` as the PR's description.
    pub fn serve_pr_body(&self, pr: &Pr, body: &str) {
        let mut json: serde_json::Value =
            serde_json::from_str(&rest_pr_json(pr, &self.head)).expect("REST pr json");
        json["body"] = body.into();
        std::fs::write(
            self.bin
                .path()
                .join(format!("rest_pull_{}.json", pr.number)),
            json.to_string(),
        )
        .expect("write REST pr");
    }

    /// Have `gh pr create`, and the REST create, open `pr`, which the REST
    /// read then serves.
    pub fn create_opens(&self, pr: &Pr) {
        std::fs::write(
            self.bin.path().join("pr_create.txt"),
            format!("https://github.com/o/r/pull/{}\n", pr.number),
        )
        .expect("write pr create answer");
        std::fs::write(
            self.bin.path().join("rest_pull_create.json"),
            rest_pr_json(pr, &self.head),
        )
        .expect("write REST pr create answer");
        self.serve_pr(pr);
    }

    /// Make `gh pr create` and the REST creates of a pull request and an issue
    /// fail with `stderr`.
    pub fn create_fails(&self, stderr: &str) {
        std::fs::write(self.bin.path().join("create_error.txt"), stderr)
            .expect("write create error");
    }

    /// Make `gh pr list` fail with `stderr`.
    pub fn list_fails(&self, stderr: &str) {
        std::fs::write(self.bin.path().join("list_error.txt"), stderr).expect("write list error");
    }

    /// Make every GraphQL-backed `gh` verb fail with HTTP 403, as the Claude
    /// Code cloud proxy does. `gh api` REST calls keep answering.
    pub fn refuse_graphql(&self) {
        std::fs::write(self.bin.path().join("refuse_graphql"), "").expect("write marker");
    }

    /// Make every GraphQL-backed `gh` verb fail with `stderr`, such as
    /// GitHub's rate-limit message. `gh api` REST calls keep answering.
    pub fn fail_graphql(&self, stderr: &str) {
        std::fs::write(self.bin.path().join("refuse_graphql"), stderr).expect("write marker");
    }

    /// Answer the REST read of a PR's reviews with `payload`, a JSON array of
    /// `{"user":{"login":...},"state":...}`. Without one the fake reports no
    /// reviews at all.
    pub fn set_reviews(&self, payload: &str) {
        std::fs::write(self.bin.path().join("rest_reviews.json"), payload).expect("write reviews");
    }

    /// Answer the REST read of issue 7 with an open issue whose body is
    /// `body`. Without one the fake reports that the issue does not exist.
    pub fn serve_issue(&self, body: &str) {
        self.serve_rest_issue(7, "open", None, body);
    }

    /// Answer the REST read of issue `n` with `state` (`open` or `closed`),
    /// `reason` as its `state_reason`, and `body`.
    pub fn serve_rest_issue(&self, n: u64, state: &str, reason: Option<&str>, body: &str) {
        let payload = serde_json::json!({
            "number": n,
            "title": "An issue",
            "html_url": format!("https://github.com/o/r/issues/{n}"),
            "body": body,
            "state": state,
            "state_reason": reason,
            "assignees": [],
            "labels": [],
        });
        std::fs::write(
            self.bin.path().join(format!("rest_issue_{n}.json")),
            payload.to_string(),
        )
        .expect("write REST issue");
    }

    /// Answer from `file`, one of the canned answers `examples/ghfake.rs`
    /// names (`pr_search.json`, `rest_issues.json`, ...), with `body`.
    pub fn answer(&self, file: &str, body: &str) {
        std::fs::write(self.bin.path().join(file), body).expect("write canned answer");
    }

    /// Answer every `gh api graphql` query with `body`. Without one the fake
    /// fails the call.
    pub fn serve_graphql(&self, body: &str) {
        std::fs::write(self.bin.path().join("graphql.json"), body).expect("write graphql answer");
    }

    /// Answer every `gh api graphql` query with `body` and exit 1 with
    /// `stderr`, as `gh` does for a response that lists errors.
    pub fn serve_graphql_with_errors(&self, body: &str, stderr: &str) {
        self.serve_graphql(body);
        std::fs::write(self.bin.path().join("graphql_errors.txt"), stderr)
            .expect("write graphql errors");
    }

    /// Answer the `n`-th `gh api graphql` query (from 1) with `body`, ahead of
    /// [`Fake::serve_graphql`].
    pub fn serve_graphql_nth(&self, n: u64, body: &str) {
        std::fs::write(self.bin.path().join(format!("graphql_{n}.json")), body)
            .expect("write graphql answer");
    }

    /// Answer the `n`-th `gh api graphql` mutation (from 1) with `body`, ahead
    /// of [`Fake::serve_mutation`].
    pub fn serve_mutation_nth(&self, n: u64, body: &str) {
        std::fs::write(
            self.bin.path().join(format!("graphql_mutation_{n}.json")),
            body,
        )
        .expect("write mutation answer");
    }

    /// Answer every `gh api graphql` mutation with `body`. Without one the
    /// fake fails the call.
    pub fn serve_mutation(&self, body: &str) {
        std::fs::write(self.bin.path().join("graphql_mutation.json"), body)
            .expect("write mutation answer");
    }

    /// Add `keys` to the config's `[github]` table, which `extra` cannot
    /// reopen.
    pub fn github_keys(&self, keys: &str) {
        let path = self.project().join("devkit.toml");
        let toml = std::fs::read_to_string(&path).expect("read devkit.toml");
        let toml = toml.replacen("[github]\n", &format!("[github]\n{keys}\n"), 1);
        std::fs::write(&path, toml).expect("write devkit.toml");
    }

    /// Make the project a `workspace setup` worktree for issue `id`.
    pub fn record_issue(&self, id: &str) {
        devkit_common::record::write(self.project(), &devkit_common::record::IssueRecord {
            issue: id.into(),
            slug: "fix".into(),
            apps: Vec::new(),
            summary: None,
            pr: None,
            baseline: None,
            ..Default::default()
        })
        .expect("write issue record");
    }

    /// The value that followed `flag` in the last `gh pr create`, byte for
    /// byte.
    pub fn created_pr_arg(&self, flag: &str) -> Option<String> {
        self.arg_after("pr_create.args", flag)
    }

    /// The value that followed `flag` in the last `gh pr edit`, byte for
    /// byte.
    pub fn edited_pr_arg(&self, flag: &str) -> Option<String> {
        self.arg_after("pr_edit.args", flag)
    }

    /// The field `key` the last REST `PATCH` of a PR sent, byte for byte.
    pub fn patched_pr_field(&self, key: &str) -> Option<String> {
        let args = std::fs::read_to_string(self.bin.path().join("rest_pull_patch.args")).ok()?;
        let prefix = format!("{key}=");
        args.split('\0')
            .find_map(|a| a.strip_prefix(&prefix))
            .map(str::to_string)
    }

    fn arg_after(&self, file: &str, flag: &str) -> Option<String> {
        let args = std::fs::read_to_string(self.bin.path().join(file)).ok()?;
        let args: Vec<&str> = args.split('\0').collect();
        let at = args.iter().position(|a| *a == flag)?;
        args.get(at + 1).map(|v| v.to_string())
    }

    pub fn head(&self) -> &str {
        &self.head
    }

    pub fn project(&self) -> &Path {
        self.project.path()
    }

    /// The run's `HOME`, `XDG_STATE_HOME` and `XDG_CONFIG_HOME`.
    pub fn state(&self) -> &Path {
        self.state.path()
    }

    /// Every `gh` argument vector the run produced, newline separated.
    pub fn calls(&self) -> String {
        std::fs::read_to_string(self.bin.path().join("gh.log")).unwrap_or_default()
    }

    /// Every `gh` call's arguments with its `GH_TOKEN` and
    /// `GH_ENTERPRISE_TOKEN`, one tab-separated line per call.
    pub fn gh_env(&self) -> String {
        std::fs::read_to_string(self.bin.path().join("gh_env.log")).unwrap_or_default()
    }

    /// The secrets file under the run's `HOME`.
    pub fn secrets_file(&self) -> std::path::PathBuf {
        self.state.path().join(".config/devkit/secrets.toml")
    }

    /// Store `token` for `owner` on `host` in the secrets file, appending its
    /// table when the file already exists.
    pub fn store_github_token(&self, host: &str, owner: &str, token: &str) {
        let path = self.secrets_file();
        std::fs::create_dir_all(path.parent().expect("secrets dir")).expect("create secrets dir");
        let mut toml = std::fs::read_to_string(&path).unwrap_or_default();
        if !toml.is_empty() {
            toml.push('\n');
        }
        toml.push_str(&format!(
            "[github_tokens.\"{host}\"]\n{owner} = \"{token}\"\n"
        ));
        std::fs::write(&path, toml).expect("write secrets file");
    }

    /// Make `gh auth token` answer `token`, as a logged-in `gh` does.
    pub fn gh_is_logged_in(&self, token: &str) {
        std::fs::write(self.bin.path().join("auth_token.txt"), token).expect("write gh token");
    }

    /// Put a browser opener on `PATH` that records the page it is given, and a
    /// copy of `stdout.txt` as it stood then, under the run's `HOME`.
    #[cfg(target_os = "linux")]
    pub fn record_browser(&self) {
        use std::os::unix::fs::PermissionsExt;

        let opener = self.bin.path().join("xdg-open");
        std::fs::write(
            &opener,
            r#"#!/bin/sh
cp "$HOME/stdout.txt" "$HOME/stdout_when_opened.txt" 2>/dev/null
printf '%s' "$1" > "$HOME/opened.tmp"
mv "$HOME/opened.tmp" "$HOME/opened.txt"
"#,
        )
        .expect("write browser opener");
        std::fs::set_permissions(&opener, std::fs::Permissions::from_mode(0o755))
            .expect("make browser opener executable");
    }

    /// The page the fake browser was last given, or `None` when none opened.
    #[cfg(target_os = "linux")]
    pub fn opened_page(&self) -> Option<String> {
        std::fs::read_to_string(self.state.path().join("opened.txt")).ok()
    }

    /// Run `devkit issue <args…>` in the project, against the fake `gh`. Every
    /// GitHub credential is stripped so the run resolves no bearer token and
    /// takes its `gh` fallback for each lookup.
    pub fn issue(&self, args: &[&str]) -> std::process::Output {
        self.issue_cmd(args).output().expect("spawn devkit issue")
    }

    /// [`Fake::issue`] with each of `env` set, such as a token the run then
    /// resolves.
    pub fn issue_with_env(&self, args: &[&str], env: &[(&str, &str)]) -> std::process::Output {
        let mut cmd = self.issue_cmd(args);
        cmd.envs(env.iter().copied());
        cmd.output().expect("spawn devkit issue")
    }

    /// [`Fake::issue`] with `DEVKIT_CALLER` set to `caller`.
    pub fn issue_as(&self, caller: &str, args: &[&str]) -> std::process::Output {
        self.issue_cmd(args)
            .env("DEVKIT_CALLER", caller)
            .output()
            .expect("spawn devkit issue")
    }

    /// [`Fake::issue_as`] against the checkout at `dir`, such as a linked
    /// worktree of the project.
    pub fn issue_as_in(&self, caller: &str, dir: &Path, args: &[&str]) -> std::process::Output {
        self.devkit_cmd()
            .args(["issue", "-C"])
            .arg(dir)
            .args(args)
            .env("DEVKIT_CALLER", caller)
            .output()
            .expect("spawn devkit issue")
    }

    /// [`Fake::issue_as`] inside the harness session `session`, or outside
    /// any session when it is `None`.
    pub fn issue_in_session(
        &self,
        caller: &str,
        session: Option<&str>,
        args: &[&str],
    ) -> std::process::Output {
        self.issue_in_session_with_stdin(caller, session, args, std::process::Stdio::null())
    }

    /// [`Fake::issue_in_session`] with `stdin` as the run's standard input,
    /// such as a pseudoterminal.
    pub fn issue_in_session_with_stdin(
        &self,
        caller: &str,
        session: Option<&str>,
        args: &[&str],
        stdin: std::process::Stdio,
    ) -> std::process::Output {
        let mut cmd = self.issue_cmd(args);
        cmd.env("DEVKIT_CALLER", caller).stdin(stdin);
        for var in devkit_common::caller::HARNESS_SESSION_VARS {
            cmd.env_remove(var);
        }
        if let Some(session) = session {
            cmd.env("CLAUDE_CODE_SESSION_ID", session);
        }
        cmd.output().expect("spawn devkit issue")
    }

    /// [`Fake::issue`] from the process directory `cwd`, with `-C` still
    /// naming the project.
    pub fn issue_from(&self, cwd: &Path, args: &[&str]) -> std::process::Output {
        self.issue_cmd(args)
            .current_dir(cwd)
            .output()
            .expect("spawn devkit issue")
    }

    /// [`Fake::issue`] with `stdin` piped in.
    pub fn issue_with_stdin(&self, args: &[&str], stdin: &[u8]) -> std::process::Output {
        with_stdin(self.issue_cmd(args), stdin)
    }

    /// Run `devkit ARGS` against the fake `gh`, with `stdin` piped in, in the
    /// environment [`Fake::issue`] sets up. A process it spawns inherits that
    /// environment.
    pub fn devkit_with_stdin(&self, args: &[&str], stdin: &[u8]) -> std::process::Output {
        let mut cmd = self.devkit_cmd();
        cmd.args(args);
        with_stdin(cmd, stdin)
    }

    /// Run `devkit ARGS` from the project directory, against the fake `gh`,
    /// with no Linear key to validate or detect.
    pub fn devkit_here(&self, args: &[&str]) -> std::process::Output {
        self.devkit_here_with_env(args, &[])
    }

    /// [`Fake::devkit_here`] with each of `env` set.
    pub fn devkit_here_with_env(
        &self,
        args: &[&str],
        env: &[(&str, &str)],
    ) -> std::process::Output {
        self.devkit_cmd()
            .current_dir(self.project.path())
            .env_remove("LINEAR_API_KEY")
            .args(args)
            .envs(env.iter().copied())
            .output()
            .expect("spawn devkit")
    }

    /// [`Fake::devkit_here_with_env`] with stdout and stderr in `log`, for a
    /// command that leaves a process behind holding them, such as an
    /// autostarted `devkitd`. Returns whether it exited 0.
    #[allow(dead_code)]
    pub fn devkit_here_logged(&self, args: &[&str], env: &[(&str, &str)], log: &Path) -> bool {
        let out = std::fs::File::create(log).expect("create the log");
        self.devkit_cmd()
            .current_dir(self.project.path())
            .env_remove("LINEAR_API_KEY")
            .args(args)
            .envs(env.iter().copied())
            .stdin(std::process::Stdio::null())
            .stdout(out.try_clone().expect("share the log"))
            .stderr(out)
            .status()
            .expect("spawn devkit")
            .success()
    }

    /// The command [`Fake::issue`] runs, for a test that runs it through
    /// another program, such as `unshare`.
    #[allow(dead_code)]
    pub fn issue_cmd(&self, args: &[&str]) -> Command {
        let mut cmd = self.devkit_cmd();
        cmd.args(["issue", "-C"])
            .arg(self.project.path())
            .args(args);
        cmd
    }

    /// The `devkit` command every other runner starts from, against the
    /// fake `gh`, for a test that runs it through another program.
    #[allow(dead_code)]
    pub fn devkit_cmd(&self) -> Command {
        let inherited = std::env::var_os("PATH").unwrap_or_default();
        let path = std::env::join_paths(
            std::iter::once(self.bin.path().to_path_buf()).chain(std::env::split_paths(&inherited)),
        )
        .expect("join PATH");
        let mut cmd = Command::new(env!("CARGO_BIN_EXE_devkit"));
        cmd.env("DEVKIT_SKIP_AUTOLINK", "1")
            .env("PATH", path)
            .env("GHFAKE_DIR", self.bin.path())
            .env("HOME", self.state.path())
            .env("XDG_STATE_HOME", self.state.path())
            .env("XDG_CONFIG_HOME", self.state.path())
            .env_remove("GIT_CONFIG_GLOBAL")
            .env_remove("GH_TOKEN")
            .env_remove("GITHUB_TOKEN")
            .env_remove("GH_ENTERPRISE_TOKEN")
            .env_remove("GITHUB_ENTERPRISE_TOKEN")
            .env_remove("GH_HOST")
            .env_remove("GH_REPO")
            .env_remove("SLACK_TOKEN")
            .env_remove("DEVKIT_CALLER")
            .env_remove("DEVKIT_OPTIONS");
        for var in devkit_common::caller::HARNESS_SESSION_VARS {
            cmd.env_remove(var);
        }
        cmd
    }
}

fn with_stdin(mut cmd: Command, stdin: &[u8]) -> std::process::Output {
    use std::{io::Write, process::Stdio};

    let mut child = cmd
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .spawn()
        .expect("spawn devkit");
    child
        .stdin
        .take()
        .expect("piped stdin")
        .write_all(stdin)
        .expect("write stdin");
    child.wait_with_output().expect("wait devkit")
}

/// `pr` as `gh --json` reports it, on this project's branch at `head`.
fn pr_json(pr: &Pr, head: &str) -> String {
    format!(
        r#"{{"number":{n},"state":"{state}","url":"https://github.com/o/r/pull/{n}",
             "headRefName":"lev/eng-1-fix","headRefOid":"{head}","isDraft":{draft},
             "author":{{"login":"{author}"}}}}"#,
        n = pr.number,
        state = pr.state,
        draft = pr.is_draft,
        author = pr.author,
    )
}

/// `pr` as GitHub's REST API reports it, on this project's branch at `head`.
fn rest_pr_json(pr: &Pr, head: &str) -> String {
    let (state, merged_at) = match pr.state {
        "OPEN" => ("open", "null"),
        "MERGED" => ("closed", r#""2026-01-01T00:00:00Z""#),
        _ => ("closed", "null"),
    };
    format!(
        r#"{{"number":{n},"state":"{state}","merged_at":{merged_at},
             "html_url":"https://github.com/o/r/pull/{n}","title":"t",
             "head":{{"ref":"lev/eng-1-fix","sha":"{head}","repo":{{"owner":{{"login":"o"}}}}}},
             "draft":{draft},"user":{{"login":"{author}"}}}}"#,
        n = pr.number,
        draft = pr.is_draft,
        author = pr.author,
    )
}

/// What every [`Fake`] project's repository holds before its `devkit.toml`.
const TEMPLATE: [Step; 5] = [
    Step::Write("README", "x"),
    Step::Git(&["init", "-q", "-b", "lev/eng-1-fix"]),
    Step::Git(&["add", "-A"]),
    Step::Git(&["commit", "-q", "-m", "init"]),
    // `pr create` reads its gates at the merge base with the PR base.
    Step::Git(&["branch", "main"]),
];

/// Copy the `ghfake` example binary into `bin_dir` under the name `gh`, so a
/// `PATH` carrying that directory resolves it the way `Command::new("gh")`
/// looks: exact name plus the platform's executable suffix, never a script.
/// `pub(crate)` so another test binary's own fixture (built around a plain
/// project directory rather than `Fake`) can install the same stand-in.
pub(crate) fn install_fake_gh(bin_dir: &Path) {
    let name = format!("ghfake{}", std::env::consts::EXE_SUFFIX);
    let built = Path::new(env!("CARGO_BIN_EXE_devkit"))
        .parent()
        .expect("target dir")
        .join("examples")
        .join(&name);
    let gh = bin_dir.join(format!("gh{}", std::env::consts::EXE_SUFFIX));
    std::fs::copy(&built, &gh)
        .unwrap_or_else(|e| panic!("copy {} to {}: {e}", built.display(), gh.display()));
}
