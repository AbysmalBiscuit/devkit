//! Every shipped manifest names verbs this binary understands, and names the
//! harness that reads it.
//!
//! The manifests flip in the same release as the verbs, so a spelling that
//! merely looks right is not enough: each one is parsed against the binary it
//! ships beside.

use std::path::Path;

const MANIFESTS: [(&str, &str); 4] = [
    ("plugin/hooks/hooks.json", "claude-code"),
    ("plugin/hooks/hooks-codex.json", "codex"),
    ("plugin/hooks/hooks-cursor.json", "cursor"),
    ("plugin/hooks.json", "antigravity"),
];

fn commands(path: &str) -> Vec<String> {
    let body = std::fs::read_to_string(path).unwrap_or_else(|e| panic!("{path}: {e}"));
    let v: serde_json::Value = serde_json::from_str(&body).unwrap();
    let mut out = Vec::new();
    collect(&v, &mut out);
    out
}

fn collect(v: &serde_json::Value, out: &mut Vec<String>) {
    match v {
        serde_json::Value::Object(m) => {
            if let Some(serde_json::Value::String(c)) = m.get("command") {
                out.push(c.clone());
            }
            m.values().for_each(|x| collect(x, out));
        }
        serde_json::Value::Array(a) => a.iter().for_each(|x| collect(x, out)),
        _ => {}
    }
}

fn hook_commands(path: &str) -> Vec<String> {
    commands(path)
        .into_iter()
        .filter(|c| c.contains("devkit hook "))
        .collect()
}

#[test]
fn no_manifest_names_a_retired_command() {
    for (f, _) in MANIFESTS {
        for c in commands(f) {
            assert!(!c.contains("lockm hook"), "{f}: {c}");
            assert!(!c.contains("harness shell"), "{f}: {c}");
        }
    }
}

#[test]
fn every_hook_command_names_its_harness() {
    for (f, name) in MANIFESTS {
        let found = hook_commands(f);
        assert!(!found.is_empty(), "{f} names no hook verbs at all");
        for c in &found {
            assert!(c.contains(&format!("--harness {name}")), "{f}: {c}");
        }
    }
}

#[test]
fn every_verb_a_manifest_names_parses() {
    let exe = Path::new(env!("CARGO_BIN_EXE_devkit"));
    for (f, _) in MANIFESTS {
        for c in hook_commands(f) {
            let verb = c.split_whitespace().nth(2).unwrap();
            let out = std::process::Command::new(exe)
                .args(["hook", verb, "--help"])
                .env("DEVKIT_SKIP_AUTOLINK", "1")
                .output()
                .unwrap();
            assert!(out.status.success(), "{f} names an unknown verb: {verb}");
        }
    }
}

/// Cursor reads a decision from these events' stdout, and devkit's allow is
/// silence. Silence is a proven allow only on `beforeShellExecution`, so that
/// is the one decision event the guard rides.
#[test]
fn cursor_wires_no_decision_event_but_the_shell_one() {
    let v: serde_json::Value =
        serde_json::from_str(&std::fs::read_to_string("plugin/hooks/hooks-cursor.json").unwrap())
            .unwrap();
    let hooks = v["hooks"].as_object().unwrap();
    for event in [
        "preToolUse",
        "subagentStart",
        "beforeSubmitPrompt",
        "beforeMCPExecution",
        "beforeReadFile",
    ] {
        assert!(
            !hooks.contains_key(event),
            "hooks-cursor.json wires {event}"
        );
    }
    assert_eq!(
        hooks["beforeShellExecution"][0]["command"],
        "devkit hook pre-tool-use --harness cursor"
    );
}

/// Without a matcher a tool hook spawns devkit on every Read, Grep and MCP
/// call.
#[test]
fn every_cursor_tool_hook_keeps_a_matcher() {
    let v: serde_json::Value =
        serde_json::from_str(&std::fs::read_to_string("plugin/hooks/hooks-cursor.json").unwrap())
            .unwrap();
    for event in ["postToolUse", "postToolUseFailure"] {
        for entry in v["hooks"][event].as_array().unwrap() {
            assert_eq!(entry["matcher"], "Shell", "{event}: {entry}");
        }
    }
}

/// Antigravity's `PreToolUse` guards the shell tool and claims each file write,
/// under the names Antigravity 1.5 and earlier give its file tools.
#[test]
fn antigravity_tool_hooks_match_the_shell_and_file_tools() {
    let v: serde_json::Value =
        serde_json::from_str(&std::fs::read_to_string("plugin/hooks.json").unwrap()).unwrap();
    let matcher = |event: &str| {
        v["devkit"][event][0]["matcher"]
            .as_str()
            .unwrap()
            .to_owned()
    };
    assert_eq!(
        matcher("PreToolUse"),
        "run_command|write_file|edit_file|write_to_file|replace_file_content|multi_replace_file_content"
    );
    assert_eq!(matcher("PostToolUse"), "run_command");
}

/// Antigravity reads context from a `SessionStart` hook's `injectSteps`, so its
/// sessions bootstrap the binaries and start with the brief and the rules.
#[test]
fn antigravity_session_start_bootstraps_and_injects_the_brief_and_the_rules() {
    let v: serde_json::Value =
        serde_json::from_str(&std::fs::read_to_string("plugin/hooks.json").unwrap()).unwrap();
    let start: Vec<&str> = v["devkit"]["SessionStart"]
        .as_array()
        .expect("plugin/hooks.json wires SessionStart")
        .iter()
        .map(|h| h["command"].as_str().unwrap())
        .collect();
    assert_eq!(start, [
        "./hooks/run-hook.cmd bootstrap-binaries",
        "devkit brief --harness antigravity",
        "devkit rules context --harness antigravity",
        "devkit hook session-start --harness antigravity",
    ]);
}

/// A fully idle `Stop` is where an Antigravity session's claims release, and
/// `PreInvocation` is where a changed brief reaches it.
#[test]
fn antigravity_wires_stop_and_pre_invocation() {
    let v: serde_json::Value =
        serde_json::from_str(&std::fs::read_to_string("plugin/hooks.json").unwrap()).unwrap();
    let commands = |event: &str| -> Vec<&str> {
        v["devkit"][event]
            .as_array()
            .unwrap_or_else(|| panic!("plugin/hooks.json wires {event}"))
            .iter()
            .map(|h| h["command"].as_str().unwrap())
            .collect()
    };
    assert_eq!(commands("Stop"), ["devkit hook stop --harness antigravity"]);
    assert_eq!(commands("PreInvocation"), [
        "devkit brief --if-changed --harness antigravity"
    ]);
}

/// Grok reads the plugin root's `plugin.json` before `.claude-plugin/`, and
/// without a `hooks` path there it runs the Claude Code manifest, matching
/// Claude's tool names against its own. Its `SessionStart` source is `new`.
#[test]
fn grok_runs_the_claude_code_manifest_from_session_start() {
    let root: serde_json::Value =
        serde_json::from_str(&std::fs::read_to_string("plugin/plugin.json").unwrap()).unwrap();
    assert!(root.get("hooks").is_none(), "{root}");
    let v: serde_json::Value =
        serde_json::from_str(&std::fs::read_to_string("plugin/hooks/hooks.json").unwrap()).unwrap();
    let matcher = v["hooks"]["SessionStart"][0]["matcher"].as_str().unwrap();
    assert!(matcher.split('|').any(|m| m == "new"), "{matcher}");
}

/// The merged `PreToolUse` block needs a matcher covering the tool families it
/// guards, or it spawns on every Read, Grep, Glob and Agent call as well.
#[test]
fn the_merged_pre_tool_use_block_keeps_a_matcher() {
    for (f, _) in MANIFESTS {
        let v: serde_json::Value =
            serde_json::from_str(&std::fs::read_to_string(f).unwrap()).unwrap();
        // Cursor has no merged block: its guard rides `beforeShellExecution`.
        let Some(blocks) = v["hooks"]["PreToolUse"].as_array() else {
            continue;
        };
        assert_eq!(blocks.len(), 1, "{f}: the two blocks merge into one");
        let matcher = blocks[0]["matcher"].as_str().unwrap_or_default();
        assert!(matcher.contains("Bash"), "{f}: {matcher}");
        assert!(matcher.contains("Write"), "{f}: {matcher}");
    }
}

/// An issue write through a tracker's MCP tool is gated in `pre-tool-use`, so
/// both harnesses must route `mcp__` tools there.
#[test]
fn mcp_tools_reach_pre_tool_use() {
    for f in ["plugin/hooks/hooks.json", "plugin/hooks/hooks-codex.json"] {
        let v: serde_json::Value =
            serde_json::from_str(&std::fs::read_to_string(f).unwrap()).unwrap();
        let blocks = v["hooks"]["PreToolUse"].as_array().unwrap();
        assert_eq!(blocks.len(), 1, "{f}");
        let matcher = blocks[0]["matcher"].as_str().unwrap_or_default();
        let alternatives: Vec<&str> = matcher.split('|').collect();
        assert!(alternatives.contains(&"mcp__.*"), "{f}: {matcher}");
        assert!(alternatives.contains(&"Bash"), "{f}: {matcher}");
        assert!(alternatives.contains(&"Write"), "{f}: {matcher}");
    }
}

/// `SessionEnd` releases, records and prunes, and Claude Code gives every
/// `SessionEnd` hook a shared 1.5-second budget unless a manifest asks for
/// more.
#[test]
fn session_end_asks_for_a_budget_of_its_own() {
    for (f, name) in MANIFESTS {
        // Antigravity sends no session-end event.
        if name == "antigravity" {
            continue;
        }
        let found: Vec<_> = hook_commands(f)
            .into_iter()
            .filter(|c| c.contains("hook session-end"))
            .collect();
        assert_eq!(found.len(), 1, "{f} wires session-end exactly once");
        let body = std::fs::read_to_string(f).unwrap();
        let v: serde_json::Value = serde_json::from_str(&body).unwrap();
        let mut timeouts = Vec::new();
        find_timeouts(&v, "hook session-end", &mut timeouts);
        assert!(
            matches!(timeouts[..], [t] if t >= 2),
            "{f}: session-end needs its own timeout above 1.5 seconds: {timeouts:?}"
        );
    }
}

fn find_timeouts(v: &serde_json::Value, needle: &str, out: &mut Vec<u64>) {
    match v {
        serde_json::Value::Object(m) => {
            if m.get("command")
                .and_then(serde_json::Value::as_str)
                .is_some_and(|c| c.contains(needle))
            {
                out.extend(m.get("timeout").and_then(serde_json::Value::as_u64));
            }
            m.values().for_each(|x| find_timeouts(x, needle, out));
        }
        serde_json::Value::Array(a) => a.iter().for_each(|x| find_timeouts(x, needle, out)),
        _ => {}
    }
}

/// A todo context line that fails to parse prints nothing, like every other
/// failure of that command, so a typo would silently stop the injection.
#[test]
fn every_todo_context_line_names_its_harness_and_parses() {
    let exe = Path::new(env!("CARGO_BIN_EXE_devkit"));
    for (f, name) in &MANIFESTS[..2] {
        let lines: Vec<String> = commands(f)
            .into_iter()
            .filter(|c| c.starts_with("devkit todo context"))
            .collect();
        assert_eq!(lines.len(), 4, "{f}: {lines:?}");
        for c in lines {
            assert!(c.contains(&format!("--harness {name}")), "{f}: {c}");
            let mut args: Vec<&str> = c.split_whitespace().skip(1).collect();
            args.push("--help");
            let out = std::process::Command::new(exe)
                .args(&args)
                .env("DEVKIT_SKIP_AUTOLINK", "1")
                .output()
                .unwrap();
            assert!(out.status.success(), "{f}: {c}");
        }
    }
}

/// The brief and the rules block answer through the harness a line names, so
/// a line naming another manifest's harness answers in a shape this one
/// cannot read.
#[test]
fn every_brief_and_rules_line_naming_a_harness_names_its_own_and_parses() {
    let exe = Path::new(env!("CARGO_BIN_EXE_devkit"));
    for (f, name) in &MANIFESTS {
        for c in commands(f).into_iter().filter(|c| {
            (c.starts_with("devkit brief") || c.starts_with("devkit rules context"))
                && c.contains("--harness")
        }) {
            assert!(c.contains(&format!("--harness {name}")), "{f}: {c}");
            let mut args: Vec<&str> = c.split_whitespace().skip(1).collect();
            args.push("--help");
            let out = std::process::Command::new(exe)
                .args(&args)
                .env("DEVKIT_SKIP_AUTOLINK", "1")
                .output()
                .unwrap();
            assert!(out.status.success(), "{f}: {c}");
        }
    }
}

#[test]
fn subagents_start_with_the_brief_and_the_rules() {
    for (f, name) in &MANIFESTS[..2] {
        let body = std::fs::read_to_string(f).unwrap();
        let v: serde_json::Value = serde_json::from_str(&body).unwrap();
        let mut start = Vec::new();
        collect(&v["hooks"]["SubagentStart"], &mut start);
        for wanted in [
            format!("devkit brief --harness {name}"),
            format!("devkit rules context --harness {name}"),
        ] {
            assert!(start.contains(&wanted), "{f}: {start:?}");
        }
    }
}
