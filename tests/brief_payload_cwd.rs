//! Antigravity runs a plugin hook in the plugin's directory, so the brief finds
//! the project through the payload's `cwd`.

#[path = "common/testenv.rs"]
mod testenv;

use std::{
    io::Write,
    path::Path,
    process::{Command, Stdio},
};

fn git(dir: &Path, args: &[&str]) {
    devkit_git::Git::fixture(dir)
        .args(args.iter().copied())
        .output()
        .unwrap();
}

fn brief(state: &Path, args: &[&str], payload: &serde_json::Value) -> String {
    let elsewhere = tempfile::tempdir().unwrap();
    let mut cmd = Command::new(env!("CARGO_BIN_EXE_devkit"));
    cmd.args(args)
        .current_dir(elsewhere.path())
        .env("HOME", state)
        .env("XDG_STATE_HOME", state)
        .env("XDG_CONFIG_HOME", state.join("config"))
        .env("DEVKIT_SKIP_AUTOLINK", "1")
        .env_remove("DEVKIT_CONFIG")
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped());
    testenv::scrub_identity(&mut cmd);
    let mut child = cmd.spawn().expect("devkit brief");
    child
        .stdin
        .take()
        .unwrap()
        .write_all(payload.to_string().as_bytes())
        .unwrap();
    let out = child.wait_with_output().unwrap();
    assert!(
        out.status.success(),
        "{}",
        String::from_utf8_lossy(&out.stderr)
    );
    String::from_utf8(out.stdout).unwrap()
}

fn gated_project() -> tempfile::TempDir {
    let project = tempfile::tempdir().unwrap();
    git(project.path(), &["init", "-q", "-b", "main"]);
    std::fs::write(
        project.path().join("devkit.toml"),
        "[pr.gates]\nweakened_tests = \"require\"\n",
    )
    .unwrap();
    project
}

#[test]
fn an_antigravity_brief_reads_the_project_from_the_payload_cwd() {
    let project = gated_project();
    let state = tempfile::tempdir().unwrap();
    let payload = serde_json::json!({
        "hookEventName": "SessionStart",
        "conversationId": "c1",
        "cwd": project.path(),
    });

    let stdout = brief(
        state.path(),
        &["brief", "--harness", "antigravity"],
        &payload,
    );

    let v: serde_json::Value =
        serde_json::from_str(&stdout).expect("the brief answers in Antigravity's JSON");
    let text = v["injectSteps"][0]["systemMessage"]["systemMessage"]
        .as_str()
        .expect("a system message");
    assert!(text.contains("### PR gates"), "{text}");
}

/// Antigravity's `PreInvocation` is its per-turn context channel. Each injected
/// message stays in the conversation, so the brief speaks only when it changed.
#[test]
fn an_antigravity_pre_invocation_injects_a_changed_brief_once() {
    let project = gated_project();
    let state = tempfile::tempdir().unwrap();
    let payload = serde_json::json!({
        "hookEventName": "PreInvocation",
        "conversationId": "c2",
        "cwd": project.path(),
        "invocationNum": 0,
        "initialNumSteps": 1,
    });
    let args = ["brief", "--if-changed", "--harness", "antigravity"];

    let first = brief(state.path(), &args, &payload);
    let v: serde_json::Value =
        serde_json::from_str(&first).expect("the brief answers in Antigravity's JSON");
    let text = v["injectSteps"][0]["systemMessage"]["systemMessage"]
        .as_str()
        .expect("a system message");
    assert!(text.contains("### PR gates"), "{text}");

    let second = brief(state.path(), &args, &payload);
    assert!(second.trim().is_empty(), "{second}");
}
