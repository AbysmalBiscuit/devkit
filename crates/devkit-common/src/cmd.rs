use std::{
    fmt,
    io::Read,
    process::{Command, ExitStatus, Stdio},
    thread,
    time::{Duration, Instant},
};

use anyhow::{Context, Result};

/// A command that ran and exited non-zero. Callers that branch on why it
/// failed read [`CommandFailed::stderr`], never the formatted error, whose
/// argument vector may carry any text a title or body holds.
#[derive(Debug)]
pub struct CommandFailed {
    pub program: String,
    pub args: Vec<String>,
    pub status: ExitStatus,
    pub stderr: String,
    pub stdout: String,
}

impl fmt::Display for CommandFailed {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(
            f,
            "`{} {}` failed ({}):\n{}",
            self.program,
            self.args.join(" "),
            self.status,
            self.stderr
        )
    }
}

impl std::error::Error for CommandFailed {}

/// The stderr of the [`CommandFailed`] behind `e`, when a command's exit is
/// what failed.
pub fn failed_stderr(e: &anyhow::Error) -> Option<&str> {
    e.downcast_ref::<CommandFailed>().map(|f| f.stderr.as_str())
}

/// The stdout a [`CommandFailed`] behind `e` printed before it exited non-zero.
pub fn failed_stdout(e: &anyhow::Error) -> Option<&str> {
    e.downcast_ref::<CommandFailed>().map(|f| f.stdout.as_str())
}

/// Run a command with extra environment variables, capture stdout; the error
/// is a [`CommandFailed`] carrying stderr on non-zero exit. The variables reach
/// the child only: `std::env::set_var` mutates a process other threads are
/// reading, which is why edition 2024 made it `unsafe`.
pub fn capture_env(
    program: &str,
    args: &[&str],
    cwd: Option<&str>,
    env: &[(&str, &str)],
) -> Result<String> {
    let _span = devkit_timing::subprocess_span(program, args).entered();
    let mut c = Command::new(program);
    c.args(args);
    for (k, v) in env {
        c.env(k, v);
    }
    if let Some(d) = cwd {
        c.current_dir(d);
    }
    output(c, program, args)
}

/// Run `program` with `stdin` as its standard input and an empty
/// environment, capture stdout; the error is a [`CommandFailed`] carrying
/// stderr on non-zero exit. For a check whose answer the caller's variables
/// must not steer, such as a signature check that `GNUPGHOME` could point
/// at other keys. Windows keeps `SystemRoot`, without which a process cannot
/// load its system libraries.
pub fn capture_isolated(path: &std::path::Path, args: &[&str], stdin: &[u8]) -> Result<String> {
    use std::io::Write;

    let program = path.display().to_string();
    let program = program.as_str();
    let _span = devkit_timing::subprocess_span(program, args).entered();
    let mut command = Command::new(path);
    command.env_clear();
    #[cfg(windows)]
    if let Some(root) = crate::sys::windows_dir() {
        command.env("SystemRoot", root);
    }
    let mut child = command
        .args(args)
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .spawn()
        .with_context(|| format!("failed to spawn `{program}`"))?;
    let mut pipe = child.stdin.take().context("child stdin")?;
    let out = thread::scope(|scope| {
        // A child that exits before reading all of stdin closes the pipe;
        // its exit status, not the write error, says what went wrong.
        scope.spawn(move || pipe.write_all(stdin));
        child.wait_with_output()
    })
    .with_context(|| format!("waiting for `{program}`"))?;
    checked(out, program, args)
}

fn output(mut c: Command, program: &str, args: &[&str]) -> Result<String> {
    let out = c
        .output()
        .with_context(|| format!("failed to spawn `{program}`"))?;
    checked(out, program, args)
}

fn checked(out: std::process::Output, program: &str, args: &[&str]) -> Result<String> {
    if !out.status.success() {
        return Err(CommandFailed {
            program: program.to_string(),
            args: args.iter().map(|a| a.to_string()).collect(),
            status: out.status,
            stderr: String::from_utf8_lossy(&out.stderr).trim().to_string(),
            stdout: String::from_utf8_lossy(&out.stdout).into_owned(),
        }
        .into());
    }
    Ok(String::from_utf8_lossy(&out.stdout).into_owned())
}

/// Run a command, capture stdout; error includes stderr on non-zero exit.
pub fn capture(program: &str, args: &[&str], cwd: Option<&str>) -> Result<String> {
    capture_env(program, args, cwd, &[])
}

/// Run a command with a deadline, returning stdout only on success and `None`
/// on any failure — a missing program, a non-zero exit, or a run that outlives
/// `timeout`. For a probe whose answer is optional but whose cost is not: the
/// caller has a working fallback, and a wedged child must not become a wedged
/// caller.
///
/// stdout and stderr drain on their own threads rather than after the child
/// exits, so a child that fills the OS pipe buffer cannot block in `write()`
/// while this thread only polls exit status.
pub fn capture_bounded(program: &str, args: &[&str], timeout: Duration) -> Option<String> {
    let _span = devkit_timing::subprocess_span(program, args).entered();
    let mut child = Command::new(program)
        .args(args)
        .stdin(Stdio::null())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .spawn()
        .ok()?;

    let mut stdout_pipe = child.stdout.take()?;
    let mut stderr_pipe = child.stderr.take()?;
    let reader = thread::spawn(move || {
        let mut buf = Vec::new();
        let _ = stdout_pipe.read_to_end(&mut buf);
        buf
    });
    let draining_stderr = thread::spawn(move || {
        let mut sink = Vec::new();
        let _ = stderr_pipe.read_to_end(&mut sink);
    });

    let deadline = Instant::now() + timeout;
    let status = loop {
        match child.try_wait() {
            Ok(Some(status)) => break status,
            Ok(None) => {}
            Err(_) => {
                let _ = child.kill();
                let _ = child.wait();
                return None;
            }
        }
        if Instant::now() >= deadline {
            // Kill first so the reader threads see EOF instead of blocking on
            // a pipe that would never close.
            let _ = child.kill();
            let _ = child.wait();
            let _ = reader.join();
            let _ = draining_stderr.join();
            return None;
        }
        thread::sleep(Duration::from_millis(1));
    };

    let stdout = reader.join().ok()?;
    let _ = draining_stderr.join();
    status
        .success()
        .then(|| String::from_utf8_lossy(&stdout).into_owned())
}

/// What a `gh` command printed, parsed as JSON; nothing printed is an empty
/// list.
pub fn parse_gh_json<T: serde::de::DeserializeOwned>(out: &str) -> Result<T> {
    let trimmed = out.trim();
    let raw = if trimmed.is_empty() { "[]" } else { trimmed };
    serde_json::from_str(raw).with_context(|| "parsing gh JSON output")
}

/// `<args...> --repo <host>/<slug>`, the argument vector `gh_json_in` and
/// `gh_capture` both run. Split out so the repository/host scoping is
/// testable without spawning `gh`.
fn gh_args(args: &[&str], repo: &crate::forge::Repo) -> Vec<String> {
    let mut v: Vec<String> = args.iter().map(|a| a.to_string()).collect();
    v.push("--repo".to_string());
    v.push(repo.qualified());
    v
}

/// `gh <args...> --repo <host>/<slug>` as JSON. Every repository-scoped
/// `gh` invocation goes through here so no call can be left to pick its
/// repository from the ambient `GH_REPO`.
pub fn gh_json_in<T: serde::de::DeserializeOwned>(
    args: &[&str],
    repo: &crate::forge::Repo,
    cwd: &str,
) -> Result<T> {
    parse_gh_json(&gh_capture(args, repo, cwd)?)
}

/// `gh <args...> --repo <host>/<slug>`, capturing stdout. The mutating
/// counterpart to `gh_json_in`, scoped the same way and for the same reason:
/// no repository-scoped `gh` call is left for `GH_REPO` to redirect.
pub fn gh_capture(args: &[&str], repo: &crate::forge::Repo, cwd: &str) -> Result<String> {
    let v = gh_args(args, repo);
    let refs: Vec<&str> = v.iter().map(String::as_str).collect();
    crate::github::Api::for_repo(repo).gh(&refs, Some(cwd))
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn capture_reports_stderr_on_failure() {
        let err = capture("sh", &["-c", "echo boom >&2; exit 3"], None).unwrap_err();
        assert!(err.to_string().contains("boom"));
    }
    #[test]
    fn failed_stdout_carries_what_a_failed_command_printed() {
        let err = capture("sh", &["-c", "echo partial; exit 1"], None).unwrap_err();
        assert_eq!(failed_stdout(&err).map(str::trim), Some("partial"));
    }
    #[test]
    fn capture_returns_stdout() {
        assert_eq!(capture("echo", &["hi"], None).unwrap().trim(), "hi");
    }

    #[test]
    fn capture_env_reaches_the_child_without_touching_this_process() {
        // `set` prints the child's environment block, so the Windows arm does
        // not rest on cmd expanding a `%VAR%` inside an argument Rust quoted
        // for it — which comes back empty.
        let (out, want) = if cfg!(windows) {
            (
                capture_env("cmd", &["/C", "set"], None, &[("DEVKIT_TEST_ENV", "on")]),
                "DEVKIT_TEST_ENV=on",
            )
        } else {
            (
                capture_env("sh", &["-c", "printf %s \"$DEVKIT_TEST_ENV\""], None, &[(
                    "DEVKIT_TEST_ENV",
                    "on",
                )]),
                "on",
            )
        };
        let out = out.unwrap();
        assert!(out.lines().any(|l| l.trim() == want), "{out}");
        // Setting a variable for a child must not mutate this process:
        // `set_var` is `unsafe` in edition 2024 precisely because other
        // threads read the environment concurrently, and devkit runs
        // progress threads.
        assert!(std::env::var("DEVKIT_TEST_ENV").is_err());
    }

    #[test]
    fn capture_bounded_returns_stdout() {
        let out = capture_bounded("echo", &["hi"], Duration::from_secs(5));
        assert_eq!(out.as_deref().map(str::trim), Some("hi"));
    }

    // `sleep` and `sh` are not on a bare Windows PATH.
    #[cfg(unix)]
    #[test]
    fn capture_bounded_gives_up_on_a_child_that_never_exits() {
        assert_eq!(
            capture_bounded("sleep", &["30"], Duration::from_millis(50)),
            None
        );
    }

    // `sleep` and `sh` are not on a bare Windows PATH.
    #[cfg(unix)]
    #[test]
    fn capture_bounded_reports_a_failed_exit_as_no_answer() {
        assert_eq!(
            capture_bounded("sh", &["-c", "echo out; exit 1"], Duration::from_secs(5)),
            None
        );
    }

    #[test]
    fn capture_bounded_reports_a_missing_program_as_no_answer() {
        assert_eq!(
            capture_bounded("devkit-no-such-program", &[], Duration::from_secs(5)),
            None
        );
    }

    #[test]
    fn gh_json_in_always_names_the_repository_and_host() {
        let repo = crate::forge::Repo {
            host: "ghe.acme.test".into(),
            slug: "o/r".into(),
        };
        // Asserted on the argument vector, not on behavior: the point is that
        // neither GH_REPO nor GH_HOST can redirect the call, and behavior alone
        // cannot distinguish "no ambient variable set" from "flag present".
        assert_eq!(gh_args(&["pr", "list"], &repo), vec![
            "pr",
            "list",
            "--repo",
            "ghe.acme.test/o/r"
        ]);
    }
}
