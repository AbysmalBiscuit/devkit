use anyhow::Result;
use devkit_common::{
    http,
    progress::Steps,
    secrets::{self, Source},
    slack,
    tracker::{Resolved, TrackerKind, linear},
};
use devkit_config::renamed::{self, Renamed};
use strum::IntoEnumIterator;

#[derive(Debug, PartialEq, Eq)]
enum Check {
    Ok(String),
    Warn(String),
    Invalid(String),
    Unreachable,
    Unset(&'static str),
}

struct Row {
    key: &'static str,
    source: Source,
    check: Check,
    /// Extra fields for `--json`, merged into this row's object. The human view
    /// says the same things in prose; a machine reader should not have to parse
    /// it back out. `Null` on every row that has nothing structured to add.
    data: serde_json::Value,
}

const HINT_LINEAR: &str = "run: devkit auth linear   (https://linear.app/settings/api)";
const HINT_SLACK: &str = "run: devkit auth slack    (Slack app -> OAuth & Permissions)";
const HINT_WORKSPACE: &str = "optional — falls back to the Linear API for issue links";
const HINT_GITHUB: &str =
    "run: gh auth login   (or devkit auth github --token <token>, or set GH_TOKEN/GITHUB_TOKEN)";
const HINT_TODO_SYNC: &str =
    "optional, the taskchampion replica stays local without every sync credential";
const HINT_TODO_API_KEY: &str = "optional, requests carry no key, for a proxy that attaches one";
const HINT_HARNESS_LOG: &str =
    "off — set [harness.log] enabled = true in ~/.config/devkit/config.toml";

/// Exit non-zero when a credential that is set fails validation, or when a
/// config exists that does not load or configures a task `devrun task`
/// refuses. An unset credential is a warning; an unreachable host is not a
/// hard failure.
fn worst_exit(rows: &[Row]) -> i32 {
    if rows.iter().any(|r| matches!(r.check, Check::Invalid(_))) {
        1
    } else {
        0
    }
}

/// A credential check that could not complete. A rejected TLS certificate is a
/// transport error too, but it says nothing about the credential and has a
/// local fix, so it is reported by name instead of as `unreachable`.
fn validation_failure(e: anyhow::Error) -> Check {
    if e.is::<http::UntrustedCertificate>() {
        Check::Warn(e.to_string())
    } else if http::is_unreachable(&e) {
        Check::Unreachable
    } else {
        Check::Invalid(e.to_string())
    }
}

fn validate_linear(v: &str) -> Check {
    match linear::validate(v) {
        Ok(id) => Check::Ok(format!(
            "workspace \"{}\" ({})",
            id.workspace_url_key, id.viewer_email
        )),
        Err(e) => validation_failure(e),
    }
}

fn validate_slack(v: &str) -> Check {
    match slack::validate(v) {
        Ok(id) => Check::Ok(format!("team \"{}\" (user {})", id.team, id.user)),
        Err(e) => validation_failure(e),
    }
}

/// Severity of the "servers outside devrun" check by stray count.
fn stray_check(count: usize) -> Check {
    match count {
        0 => Check::Ok("no servers running outside devrun".into()),
        n => Check::Warn(format!(
            "{n} server(s) running outside devrun — run `devrun reap`"
        )),
    }
}

/// Count strays for the current directory's config. Resilient: any error
/// (no registry, no config) yields 0 so `doctor` never fails on this row.
fn count_strays() -> usize {
    let Ok(data) = devkit_ports::registry::snapshot() else {
        return 0;
    };
    let Ok(loaded) = devkit_ports::load::load(None, std::path::Path::new(".")) else {
        return 0;
    };
    devkit_ports::strays::scan(&loaded.config, &data).len()
}

/// Severity of the "unreferenced baselines" check by orphan count, the bytes
/// reclaiming them would free, and the count of worktrees whose record could
/// not be read. `unreadable` takes priority: while any exist, `orphaned`
/// cannot tell which baselines are unreferenced, so no byte figure is worth
/// quoting.
fn baseline_orphan_check(count: usize, bytes: u64, unreadable: usize) -> Check {
    if unreadable > 0 {
        return Check::Warn(format!(
            "{unreadable} worktree(s) unreadable — baseline orphan state can't be \
             determined until they're repaired"
        ));
    }
    match count {
        0 => Check::Ok("no unreferenced baselines".into()),
        n => Check::Warn(format!(
            "{n} baseline(s) unreferenced, {} MiB reclaimable — run `devrun baseline prune`",
            bytes / (1024 * 1024)
        )),
    }
}

/// Count of baselines nothing references, the bytes reclaiming them would
/// free, and the count of worktrees `baseline::orphaned` could not read, for
/// the current directory's config. Resilient like `count_strays`: no config,
/// no baseline directory, or any other error yields `(0, 0, 0)` so `doctor`
/// never fails on this row.
fn baseline_orphans() -> (usize, u64, usize) {
    let Ok(loaded) = devkit_ports::load::load(None, std::path::Path::new(".")) else {
        return (0, 0, 0);
    };
    let Ok(dir) = crate::baseline::dir(&loaded.config) else {
        return (0, 0, 0);
    };
    let Ok(repo) = devkit_common::vcs::primary_checkout(std::path::Path::new(".")) else {
        return (0, 0, 0);
    };
    crate::baseline::orphaned(&dir, &repo.to_string_lossy()).unwrap_or((0, 0, 0))
}

/// Which tracker `ticket` and `workspace` talk to here, and how devkit arrived
/// at it. Detection is ambient — a globally exported `LINEAR_API_KEY` resolves
/// Linear for every project on the machine, including one that has nothing in
/// Linear — so without this row nothing on any CLI path reveals the choice or
/// its cause.
fn resolve_selection(start: &std::path::Path) -> (Resolved, devkit_common::forge::Resolved) {
    let cfg = devkit_ports::load::load(None, start).ok().map(|l| l.config);
    let (kind, forge_cfg, github) = match cfg {
        Some(c) => (c.tracker.kind, c.forge, c.github),
        None => Default::default(),
    };
    let forge = devkit_common::forge::resolve(&forge_cfg, &github, &start.to_string_lossy(), None);
    (
        devkit_common::tracker::resolve(kind, start, &forge.repos),
        forge,
    )
}

/// Which forge the PR commands talk to, and why. A forge devkit could not find
/// fails every PR command and holds `workspace end`'s verdict open, with
/// nothing else on the CLI saying so.
fn forge_check(r: &devkit_common::forge::Resolved) -> Check {
    use devkit_common::forge::ForgeKind;
    let kind = r.forge.kind();
    match kind {
        ForgeKind::None if r.declared => Check::Ok(format!("none: {}", r.reason)),
        ForgeKind::None => Check::Warn(format!(
            "none: {}; PR commands fail and `workspace end` finishes nothing",
            r.reason
        )),
        ForgeKind::Github | ForgeKind::Gitlab | ForgeKind::Forgejo => {
            let detail = format!("{kind} on {}: {}", r.forge.host(), r.reason);
            if r.forge.ready() {
                return Check::Ok(detail);
            }
            // With no token of devkit's own, `gh` may still reach the host for
            // the single-PR commands; the batched status lookups still fail.
            match r.forge.check() {
                Ok(identity) => Check::Warn(format!(
                    "{detail}; reached as {identity} through gh; batch status needs a token"
                )),
                Err(e) => Check::Warn(format!("{detail}; {e:#}")),
            }
        }
    }
}

/// A tracker devkit fell back to answers nothing while looking like an answer:
/// every issue-state gate stays closed and `workspace end` cleans up nothing,
/// with no error to explain it. Naming a `kind` turns that into a decision —
/// except for a project that already named one devkit could not build, whose
/// fix is the reason the row already carries.
///
/// GitHub is checked ahead of `declared` because a built `GithubTracker` is
/// ready only when a token is, and an unset token is the single way this arm
/// is reached: a `kind = "github"` whose issues repository does not resolve
/// never builds the adapter and arrives here as `TrackerKind::None`. So the
/// fix is a token, not naming a tracker the project already named.
fn tracker_check(r: &Resolved) -> Check {
    let detail = format!("{} — {}", r.tracker.kind().as_str(), r.reason);
    match (r.tracker.kind(), r.tracker.ready()) {
        (TrackerKind::Github, false) => {
            Check::Warn(format!("{detail}; no GitHub token — {HINT_GITHUB}"))
        }
        (TrackerKind::Linear, _) | (TrackerKind::Github, true) | (TrackerKind::None, _) => {
            if r.declared || r.tracker.ready() {
                Check::Ok(detail)
            } else if r.unbuilt_reason().is_some() {
                Check::Warn(format!("{detail}; ticket state gates stay closed"))
            } else {
                Check::Warn(format!(
                    "{detail}; ticket state gates stay closed — set `[tracker] kind` \
                     to name this project's tracker"
                ))
            }
        }
    }
}

/// Whether the config reachable from the cwd loads. A config that does not
/// load makes every other devkit command fail, so it is a hard failure here
/// rather than a warning; having none at all is how any non-devkit directory
/// looks and is reported without complaint.
fn config_check(start: &std::path::Path) -> Check {
    let checkout = devkit_common::vcs::Checkout::at(start);
    match devkit_common::config::health_in(&checkout, start) {
        devkit_config::Health::Ok => Check::Ok("devkit.toml loads".into()),
        devkit_config::Health::Absent => Check::Ok("no devkit.toml — not a devkit project".into()),
        // A toml error breaks its own lines; the rows here are one line each.
        devkit_config::Health::Broken(why) => {
            Check::Invalid(why.split_whitespace().collect::<Vec<_>>().join(" "))
        }
    }
}

/// Every task `devrun task` would refuse, with why. None when the config does
/// not load, which the `config` row reports, or configures no tasks.
fn tasks_row(start: &std::path::Path) -> Option<Row> {
    let loaded = devkit_ports::load::load_quiet(None, start).ok()?;
    let views = devkit_ports::task::views(&loaded.config, &loaded.catalog);
    if views.is_empty() {
        return None;
    }
    let refused: Vec<&str> = views
        .iter()
        .filter_map(|v| v.checked.as_ref().err().map(String::as_str))
        .collect();
    Some(Row {
        key: "tasks",
        data: serde_json::Value::Null,
        source: Source::Unset,
        check: if refused.is_empty() {
            Check::Ok(format!("{} tasks valid", views.len()))
        } else {
            Check::Invalid(refused.join("; "))
        },
    })
}

/// Where a GitHub ticket's status is read and written, which nothing else on
/// the CLI reveals. None when nothing here uses a ticket's status.
fn status_source_row(
    start: &std::path::Path,
    selection: &(Resolved, devkit_common::forge::Resolved),
) -> Option<Row> {
    use devkit_config::{StatusSource, TrackerKind};

    let (cfg, _) = devkit_common::config::resolve(None, start).ok()?;
    let uses_status = cfg.ticket.events.any() || !cfg.ticket.sync.rules.is_empty();
    if !matches!(selection.0.tracker.kind(), TrackerKind::Github) || !uses_status {
        return None;
    }
    let github = &cfg.github;
    let source = match github.status_source() {
        StatusSource::Issue => "issue: each issue's own status".to_string(),
        StatusSource::Project => format!(
            "project: the `{}` field of [github] project",
            github.status_field()
        ),
    };
    let reason = if github.status_source.is_some() {
        " ([github] status_source)"
    } else if github.project.is_some() {
        " (default, with [github] project set)"
    } else {
        " (default, with no [github] project)"
    };
    Some(Row {
        key: "status_source",
        data: serde_json::Value::Null,
        source: Source::Unset,
        check: Check::Ok(format!("{source}{reason}")),
    })
}

/// Each `[ticket.events]` transition, checked against the tracker as
/// `StatusWriter::check_events` does. None when no event is configured or the
/// config does not load, which the `config` row reports.
fn ticket_events_row(
    start: &std::path::Path,
    selection: &(Resolved, devkit_common::forge::Resolved),
    steps: &Steps,
) -> Option<Row> {
    use devkit_common::tracker::status::{StatusWriter as _, writer_for};
    use devkit_config::IssueEvent;

    let (cfg, _) = devkit_common::config::resolve(None, start).ok()?;
    let events = &cfg.ticket.events;
    if !events.any() {
        return None;
    }
    let configured: Vec<_> = IssueEvent::ALL
        .into_iter()
        .filter_map(|e| events.get(e).map(|t| (e, t)))
        .collect();
    let summary = configured
        .iter()
        .map(|(e, t)| {
            let from: Vec<&str> = t
                .from
                .iter()
                .map(|f| if f.trim().is_empty() { "(none)" } else { f })
                .collect();
            format!("{e}: {} -> {}", from.join(", "), t.to)
        })
        .collect::<Vec<_>>()
        .join("; ");
    let check = match writer_for(selection.0.tracker.kind(), &cfg.github, &selection.1.repos) {
        Err(e) => Check::Invalid(format!("{e:#}")),
        Ok(w) => match steps.during("Checking the ticket statuses...", || {
            w.check_events(&configured)
        }) {
            Ok(()) => Check::Ok(summary),
            Err(e) => Check::Invalid(format!("{e:#}")),
        },
    };
    Some(Row {
        key: "ticket_events",
        data: serde_json::Value::Null,
        source: Source::Unset,
        check,
    })
}

fn docs_cache_check() -> Check {
    let root = match devkit_docs::cache::docs_root() {
        Ok(root) => root,
        Err(e) => return Check::Invalid(format!("{e:#}")),
    };
    if !root.is_dir() {
        return Check::Ok("empty".into());
    }
    let s = devkit_docs::doctor_summary(&root);
    // The size is summed from what each checkout recorded when it was
    // materialized, so a tree that has grown since reads low. Naming the flag
    // here is what gives a reader who doubts the number somewhere to go.
    let msg = format!(
        "{} libs, {} MiB (recorded; `docm list --refresh` re-measures), {} unreferenced checkouts",
        s.libs,
        s.bytes / (1024 * 1024),
        s.unreferenced
    );
    if !s.problems.is_empty() {
        return Check::Warn(format!(
            "{msg}; {} checkout(s) do not match what docm resolved:\n  {}",
            s.problems.len(),
            s.problems.join("\n  ")
        ));
    }
    if s.unreferenced > 0 {
        Check::Warn(format!("{msg} — run `docm prune`"))
    } else {
        Check::Ok(msg)
    }
}

fn parse_semver(v: &str) -> Option<(u64, u64, u64)> {
    let mut it = v.split('.').map(|p| p.parse::<u64>().ok());
    match (it.next(), it.next(), it.next(), it.next()) {
        (Some(Some(a)), Some(Some(b)), Some(Some(c)), None) => Some((a, b, c)),
        _ => None,
    }
}

/// Compare the running binary's version against the newest plugin checkout in
/// the coding-agent plugin cache. When the binaries are older, agents read
/// docs describing features the installed binaries lack. Fail-soft: anything
/// unparseable (or no plugin cache) is Ok, never a warning.
fn version_skew_check(binary: &str, plugin: Option<&str>) -> Check {
    let Some(p) = plugin else {
        return Check::Ok(format!("{binary} (no plugin cache)"));
    };
    match (parse_semver(binary), parse_semver(p)) {
        (Some(b), Some(pv)) if b < pv => Check::Warn(format!(
            "binaries {binary} older than plugin {p} — \
             run `cargo install --path .` in the plugin checkout"
        )),
        _ => Check::Ok(format!("{binary} (plugin cache {p})")),
    }
}

/// Newest semver-named subdirectory of a plugin cache dir (`0.9.1`, `0.10.0`,
/// …).
fn newest_plugin_version(dir: &std::path::Path) -> Option<String> {
    let entries = std::fs::read_dir(dir).ok()?;
    entries
        .filter_map(|e| e.ok())
        .filter_map(|e| {
            let name = e.file_name().into_string().ok()?;
            parse_semver(&name).map(|v| (v, name))
        })
        .max()
        .map(|(_, name)| name)
}

/// The devkit plugin's checkout cache in the coding-agent home
/// (`~/.claude/plugins/cache/devkit/devkit/<version>/`).
fn plugin_cache_dir() -> Option<std::path::PathBuf> {
    let home = std::env::var_os("HOME")
        .filter(|s| !s.is_empty())
        .or_else(|| std::env::var_os("USERPROFILE").filter(|s| !s.is_empty()))?;
    Some(std::path::PathBuf::from(home).join(".claude/plugins/cache/devkit/devkit"))
}

/// What a shim name held by some other file resolves to, and which command
/// claims it. `install-links` replaces another devkit without complaint, so
/// only a name it would refuse to touch needs `--force` — the flag that
/// deletes an unrelated tool from the user's PATH.
///
/// The version each name resolves to is the point of the row: a stale binary
/// shadowing this devkit is otherwise reported only as "not this devkit",
/// which is not the fact the reader needs.
/// Deliberately unbounded as a whole, unlike the automatic linking pass: each
/// name costs at most two `PROBE_TIMEOUT` probes, so six names held by hanging
/// binaries is a minute of `devkit doctor`. The automatic pass takes a deadline
/// because it runs ahead of a command the user actually asked for, and dropping
/// a name there costs only a later relink. Here the probes *are* what the user
/// asked for, and abandoning them would leave the rows unanswered — the one
/// outcome a diagnostic cannot have.
fn occupied_shim_check(path: &std::path::Path, shim: crate::shim::Shim) -> Check {
    let identity = crate::links::is_devkit_binary(path, shim);
    let reported = identity
        .reported
        .unwrap_or_else(|| "no version reported".to_string());
    match identity.judgement {
        crate::links::Judgement::Accepted => Check::Warn(format!(
            "{} is another devkit ({reported}); run: devkit install-links",
            path.display()
        )),
        crate::links::Judgement::Foreign(_) => Check::Warn(format!(
            "{} is not this devkit ({reported}); run: devkit install-links --force",
            path.display()
        )),
    }
}

/// One row per shim name: linked, missing, or held by something else. The
/// automatic linker warns once and then stays quiet, so this is where a name it
/// could not claim stays visible.
fn shim_rows() -> Vec<Row> {
    let Ok(exe) = std::env::current_exe() else {
        return Vec::new();
    };
    let Some(dir) = exe.parent() else {
        return Vec::new();
    };
    crate::shim::Shim::iter()
        .map(|s| {
            let path = dir.join(crate::links::shim_file_name(s.name()));
            // `symlink_metadata`, not `exists`: a dangling symlink occupies the
            // name — `hard_link` fails on it with `EEXIST` — while `exists`
            // follows it and reports the name free.
            let check = if std::fs::symlink_metadata(&path).is_err() {
                Check::Unset("run: devkit install-links")
            } else if crate::links::same_file(&exe, &path) {
                Check::Ok(format!("linked to {}", exe.display()))
            } else {
                occupied_shim_check(&path, s)
            };
            Row {
                key: s.name(),
                data: serde_json::Value::Null,
                // Doctor's non-credential rows already use `Unset`; a shim has
                // no env or secrets.toml origin to report.
                source: Source::Unset,
                check,
            }
        })
        .collect()
}

/// Report the session identity `lockm` will hold locks under. `id` is `None`
/// when no `HARNESS_SESSION_VARS` entry is set; `harness_env` says whether any
/// variable carries a known harness prefix. The two together are the rename
/// signature: a harness is present, but the variable naming its session is not
/// one devkit knows.
fn harness_identity_check(id: Option<devkit_locks::ident::Identity>, harness_env: bool) -> Check {
    use devkit_locks::ident::{HARNESS_ENV_PREFIXES, Identity};
    match (id, harness_env) {
        (Some(Identity::Resolved(s)), _) => Check::Ok(s),
        (Some(Identity::Ambiguous(c)), _) => {
            let shown: Vec<String> = c.iter().map(|c| c.to_string()).collect();
            Check::Warn(format!(
                "{} disagree; `lockm acquire` and `lockm release` need an explicit --as",
                shown.join(" and ")
            ))
        }
        (None, true) => Check::Warn(format!(
            "a harness is present ({}) but sets no session variable devkit knows; \
             locks will be held under the parent pid and will not match the write hook",
            HARNESS_ENV_PREFIXES.join("*, ") + "*"
        )),
        (None, false) => Check::Unset("not running under a known coding agent"),
    }
}

fn gather(steps: &Steps) -> Vec<Row> {
    let selection = resolve_selection(std::path::Path::new("."));
    let mut rows = vec![
        Row {
            key: "state_dir",
            data: serde_json::Value::Null,
            source: Source::Unset,
            check: match devkit_common::paths::state_dir() {
                Ok(dir) => Check::Ok(dir.display().to_string()),
                Err(e) => Check::Invalid(format!("{e:#}")),
            },
        },
        Row {
            key: "linear_api_key",
            data: serde_json::Value::Null,
            source: secrets::source("LINEAR_API_KEY"),
            check: match secrets::resolve("LINEAR_API_KEY") {
                Some(v) => steps.during("Validating Linear API key...", || validate_linear(&v)),
                None => Check::Unset(HINT_LINEAR),
            },
        },
        Row {
            key: "linear_workspace",
            data: serde_json::Value::Null,
            source: secrets::source("LINEAR_WORKSPACE"),
            check: match secrets::resolve("LINEAR_WORKSPACE") {
                Some(v) => Check::Ok(v),
                None => Check::Unset(HINT_WORKSPACE),
            },
        },
        Row {
            key: "slack_token",
            data: serde_json::Value::Null,
            source: secrets::source("SLACK_TOKEN"),
            check: match secrets::resolve("SLACK_TOKEN") {
                Some(v) => steps.during("Validating Slack token...", || validate_slack(&v)),
                None => Check::Unset(HINT_SLACK),
            },
        },
        Row {
            key: "binary_version",
            data: serde_json::Value::Null,
            source: Source::Unset,
            check: version_skew_check(
                env!("CARGO_PKG_VERSION"),
                plugin_cache_dir()
                    .and_then(|d| newest_plugin_version(&d))
                    .as_deref(),
            ),
        },
        Row {
            key: "config",
            data: serde_json::Value::Null,
            source: Source::Unset,
            check: config_check(std::path::Path::new(".")),
        },
        Row {
            key: "tracker",
            data: serde_json::Value::Null,
            source: Source::Unset,
            check: tracker_check(&selection.0),
        },
        Row {
            key: "forge",
            data: serde_json::Value::Null,
            source: Source::Unset,
            check: forge_check(&selection.1),
        },
        Row {
            key: "devrun_strays",
            data: serde_json::Value::Null,
            source: Source::Unset,
            check: steps.during("Scanning for stray servers...", || {
                stray_check(count_strays())
            }),
        },
        Row {
            key: "harness_identity",
            data: serde_json::Value::Null,
            source: Source::Unset,
            check: {
                let present = devkit_locks::ident::harness_env_present();
                let id = (!devkit_locks::ident::harness_candidates().is_empty())
                    .then(|| devkit_locks::ident::identity(None));
                harness_identity_check(id, present)
            },
        },
        Row {
            key: "baseline_orphans",
            data: serde_json::Value::Null,
            source: Source::Unset,
            check: steps.during("Checking baselines...", || {
                let (count, bytes, unreadable) = baseline_orphans();
                baseline_orphan_check(count, bytes, unreadable)
            }),
        },
        Row {
            key: "docs_cache",
            data: serde_json::Value::Null,
            source: Source::Unset,
            check: steps.during("Scanning the docs cache...", docs_cache_check),
        },
        harness_log_row(),
    ];
    rows.extend(tasks_row(std::path::Path::new(".")));
    rows.extend(status_source_row(std::path::Path::new("."), &selection));
    rows.extend(ticket_events_row(
        std::path::Path::new("."),
        &selection,
        steps,
    ));
    rows.extend(todo_rows(std::path::Path::new(".")));
    rows.extend({
        let cwd = std::path::Path::new(".");
        let checkout = devkit_common::vcs::Checkout::at(cwd);
        let (settings, configured) = devkit_common::config::resolve_in(&checkout, None, cwd)
            .map(|(project, provenance)| {
                let configured = ["rules.source", "rules.index"]
                    .iter()
                    .any(|key| provenance.origin.contains_key(*key));
                (project.rules, configured)
            })
            .unwrap_or_default();
        rules_rows(&settings, configured, &checkout)
    });
    rows.push(excludes_row());
    rows.extend(steps.during("Checking shim links...", shim_rows));
    rows
}

/// Severity of the global excludes check: each of devkit's ignore patterns the
/// file lacks is named, since a missing `*.local` line lets a local config
/// layer show up in `git status` and be committed.
fn excludes_check(path: &std::path::Path, missing: &[&str]) -> Check {
    if missing.is_empty() {
        Check::Ok(format!(
            "{} ignores {}",
            path.display(),
            devkit_common::gitignore::IGNORE_PATTERNS.join(", ")
        ))
    } else {
        Check::Warn(format!(
            "{} lacks {}; run: devkit install",
            path.display(),
            missing.join(", ")
        ))
    }
}

/// `devkit install` refuses an excludes file it cannot read, so an unreadable
/// one is named for the user to repair instead.
fn excludes_row() -> Row {
    use devkit_common::gitignore;
    let (check, data) = match gitignore::excludes_path() {
        Err(e) => (Check::Warn(format!("{e:#}")), serde_json::Value::Null),
        Ok(path) => match gitignore::missing_from_excludes(&path) {
            Ok(missing) => (
                excludes_check(&path, &missing),
                serde_json::json!({ "path": path.to_string_lossy(), "missing": missing }),
            ),
            Err(e) => (
                Check::Warn(format!("{e:#}; repair {}", path.display())),
                serde_json::json!({ "path": path.to_string_lossy() }),
            ),
        },
    };
    Row {
        key: "global_excludes",
        data,
        source: Source::Unset,
        check,
    }
}

/// The secrets-file keys of the todo sync credentials, in `SYNC_VARS` order.
const TODO_SYNC_KEYS: [&str; 3] = [
    "devkit_todo_sync_url",
    "devkit_todo_sync_client_id",
    "devkit_todo_sync_secret",
];

/// The todo backend in effect and where it came from, plus, for a
/// taskchampion replica that would sync to a server, where each credential
/// resolves from. A credential's value is never shown.
fn todo_rows(start: &std::path::Path) -> Vec<Row> {
    use devkit_todo_taskchampion::{ReplicaSource, replica_location};

    use crate::todo::store::{
        BACKEND_VAR, BackendSource, SYNC_VARS, doppler_scope, effective_backend,
    };
    let config = devkit_common::config::resolve(None, start)
        .ok()
        .map(|(c, _)| c.todo);
    let env = std::env::var(BACKEND_VAR).ok();
    let (backend, from) = match effective_backend(config.as_ref(), env.as_deref()) {
        Ok(chosen) => chosen,
        Err(e) => {
            return vec![Row {
                key: "todo_backend",
                data: serde_json::Value::Null,
                source: Source::Env,
                check: Check::Invalid(e.to_string()),
            }];
        }
    };
    let name = serde_json::to_value(backend)
        .ok()
        .and_then(|v| v.as_str().map(str::to_string))
        .unwrap_or_default();
    let (source, origin) = match from {
        BackendSource::Env => (Source::Env, format!("from {BACKEND_VAR}")),
        BackendSource::Config => (Source::File, "from [todo] backend".to_string()),
        BackendSource::Default => (Source::Unset, "the default".to_string()),
    };
    let mut rows = vec![Row {
        key: "todo_backend",
        data: serde_json::json!({ "backend": name }),
        source,
        check: Check::Ok(format!("{name}, {origin}")),
    }];
    let config = config.unwrap_or_default();
    if backend == devkit_config::TodoBackend::Postgres {
        rows.push(todo_database_row(&config.postgres));
    }
    if backend == devkit_config::TodoBackend::Supabase {
        rows.extend(todo_api_rows(&config.supabase));
    }
    let tc = config.taskchampion;
    if backend == devkit_config::TodoBackend::Taskchampion {
        let location = match replica_location(tc.data_dir.as_deref()) {
            Ok(location) => location,
            Err(e) => {
                rows.push(Row {
                    key: "todo_replica",
                    data: serde_json::Value::Null,
                    source: Source::Unset,
                    check: Check::Invalid(format!("{e:#}")),
                });
                return rows;
            }
        };
        let (source, origin, detail) = match location.source {
            ReplicaSource::Config => (
                Source::File,
                "config",
                "from config [todo.taskchampion] data_dir".to_string(),
            ),
            ReplicaSource::Taskdata => (Source::Env, "TASKDATA", "from TASKDATA".to_string()),
            ReplicaSource::Taskrc(path) => (
                Source::File,
                "taskrc",
                format!("from taskrc {}", path.display()),
            ),
            ReplicaSource::Default => (Source::Unset, "default", "the default".to_string()),
        };
        rows.push(Row {
            key: "todo_replica",
            data: serde_json::json!({ "dir": location.path, "origin": origin }),
            source,
            check: Check::Ok(format!("{}, {detail}", location.path.display())),
        });
    }
    if backend == devkit_config::TodoBackend::Taskchampion && tc.server_dir.is_none() {
        let scope = doppler_scope(tc.doppler_project.as_deref(), tc.doppler_config.as_deref());
        let resolved = secrets::resolve_many(&SYNC_VARS, scope.as_ref());
        rows.extend(
            TODO_SYNC_KEYS
                .into_iter()
                .zip(resolved)
                .map(|(key, (value, source))| Row {
                    key,
                    data: serde_json::Value::Null,
                    source,
                    check: match value {
                        Some(_) => Check::Ok("set".into()),
                        None => Check::Unset(HINT_TODO_SYNC),
                    },
                }),
        );
    }
    rows
}

/// How long doctor waits for the rules database to answer.
const RULES_DATABASE_WAIT: std::time::Duration = std::time::Duration::from_secs(5);

/// The rules source row and, for a remote source, its cache and whether the
/// remote answers.
fn rules_rows(
    settings: &devkit_config::RulesConfig,
    configured: bool,
    checkout: &devkit_common::vcs::Checkout,
) -> Vec<Row> {
    use devkit_rules::{remote::Remote, source::Source as Rules};

    let mut url_source = None;
    let mut api_url_source = None;
    let source = Rules::for_checkout(
        settings,
        checkout,
        |config| {
            let (db, from) = crate::rules::open_database(
                config,
                RULES_DATABASE_WAIT,
                crate::secret::SecretLookup::Doppler,
            );
            url_source = Some(from);
            db
        },
        |config| {
            let (api, from) = crate::rules::open_api(
                config,
                RULES_DATABASE_WAIT,
                crate::secret::SecretLookup::Doppler,
            );
            api_url_source = Some(from);
            api
        },
        devkit_common::paths::state_dir,
    );
    let source = match source {
        Ok(source) => source,
        Err(e) => {
            return vec![Row {
                key: "rules_source",
                data: serde_json::Value::Null,
                source: Source::Unset,
                check: Check::Invalid(format!("{e:#}")),
            }];
        }
    };
    let mut rows = vec![rules_row(settings, configured, &source)];
    let Rules::Cached(cached) = &source else {
        return rows;
    };
    rows.push(rules_cache_row(cached.cache()));
    match (cached.remote(), url_source, api_url_source) {
        (Remote::Postgres(pg), Some(from), _) => rows.push(rules_database_row(pg, from)),
        (Remote::Supabase(api), _, Some(from)) => {
            rows.extend(rules_api_rows(api, &settings.supabase, from));
        }
        _ => {}
    }
    rows
}

/// Where the rules API's URL and sign-in resolve from, the kept session and
/// when it expires, and whether the API answers for the repository. No key,
/// token or password is shown.
fn rules_api_rows(
    source: &devkit_rules::supabase::SupabaseSource,
    config: &devkit_config::RulesSupabaseConfig,
    from: Source,
) -> Vec<Row> {
    use devkit_rules::{remote::RemoteRules, source::RuleSource};

    let api = source.api();
    let url = Row {
        key: "rules_api_url",
        data: serde_json::Value::Null,
        source: from,
        check: match api.url() {
            "" => Check::Invalid(format!(
                "{} is not set, nor [rules.supabase] url in the global config",
                crate::rules::SUPABASE_URL_VAR
            )),
            url => Check::Ok(url.to_string()),
        },
    };
    let (credentials, credentials_from) =
        crate::rules::resolve_credentials(config, crate::secret::SecretLookup::Doppler)
            .unwrap_or((None, Source::Unset));
    let session = devkit_common::paths::state_dir()
        .ok()
        .and_then(|state| devkit_supabase::auth::SessionFile::for_url(&state, api.url()).load());
    let now = unix_now();
    let signed_in = match (&config.publishable_key, session, credentials) {
        (None, ..) => Check::Ok("no publishable_key: requests carry no credentials".into()),
        (Some(_), Some(session), _) if session.expires_at > now => Check::Ok(format!(
            "signed in; the access token expires in {}",
            crate::activity::duration(session.expires_at - now)
        )),
        (Some(_), Some(_), _) => {
            Check::Ok("signed in; the access token has expired and refreshes on use".into())
        }
        (Some(_), None, Some(credentials)) => Check::Ok(format!(
            "no session; signs in as {} with the password",
            credentials.email
        )),
        (Some(_), None, None) => Check::Warn("not signed in: run `devkit auth supabase`".into()),
    };
    let session = Row {
        key: "rules_api_session",
        data: serde_json::Value::Null,
        source: credentials_from,
        check: signed_in,
    };
    let location = source.location();
    let answers = Row {
        key: "rules_api",
        data: serde_json::Value::Null,
        source: Source::Unset,
        check: match source.revision() {
            Ok(revision) => Check::Ok(format!("answers: {location}, revision {revision}")),
            Err(e) if devkit_supabase::is_unreachable(&e) => {
                Check::Warn(format!("unreachable: {e:#}"))
            }
            Err(e) => Check::Invalid(format!("{e:#}")),
        },
    };
    vec![url, session, answers]
}

/// The time in Unix seconds, which session expiries and cache pulls are
/// stamped in.
fn unix_now() -> i64 {
    std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map_or(0, |d| d.as_secs() as i64)
}

/// Where a remote source's cache lives, the revision it holds and how old it
/// is.
fn rules_cache_row(cache: &devkit_rules::cache::RuleCache) -> Row {
    let check = match cache.meta() {
        Some(meta) => Check::Ok(format!(
            "{}: revision {}, pulled {} ago",
            cache.path().display(),
            meta.revision,
            crate::activity::duration((unix_now() - meta.pulled_at).max(0))
        )),
        None => Check::Warn("no cache yet: run `devkit rules pull`".to_string()),
    };
    Row {
        key: "rules_cache",
        data: serde_json::Value::Null,
        source: Source::Unset,
        check,
    }
}

/// The rules source `[rules] source` names, the kind of store it found and
/// where. `configured` is whether a config file sets `source` or `index`.
fn rules_row(
    settings: &devkit_config::RulesConfig,
    configured: bool,
    source: &devkit_rules::source::Source,
) -> Row {
    use devkit_rules::source::RuleSource;

    let name = serde_json::to_value(settings.source)
        .ok()
        .and_then(|v| v.as_str().map(str::to_string))
        .unwrap_or_default();
    let (kind, location) = (source.kind(), source.location());
    Row {
        key: "rules_source",
        data: serde_json::json!({ "name": name, "kind": kind, "location": location }),
        source: if configured {
            Source::File
        } else {
            Source::Unset
        },
        check: Check::Ok(format!("{name}, {kind}, {location}")),
    }
}

/// Where the rules database's URL resolves from, and whether the database
/// answers with the configured repository in a store devkit reads. The URL,
/// which carries the password, is never shown.
fn rules_database_row(source: &devkit_rules::postgres::PostgresSource, from: Source) -> Row {
    use devkit_rules::source::RuleSource;

    let location = source.location();
    let check = match source.check() {
        Ok(count) => Check::Ok(format!("connected: {location}, {count} rules")),
        Err(e) if devkit_rules::postgres::is_unreachable(&e) => {
            Check::Warn(format!("unreachable: {e:#}"))
        }
        Err(e) => Check::Invalid(format!("{e:#}")),
    };
    Row {
        key: "rules_database",
        data: serde_json::Value::Null,
        source: from,
        check,
    }
}

/// How long doctor waits for the todo database to answer.
const TODO_DATABASE_WAIT: std::time::Duration = std::time::Duration::from_secs(5);

/// Where the todo database's URL resolves from and whether the database
/// answers. The URL, which carries the password, is never shown.
fn todo_database_row(config: &devkit_config::PostgresConfig) -> Row {
    let (db, source) = crate::todo::store::open_database(
        config,
        TODO_DATABASE_WAIT,
        crate::todo::store::SecretLookup::Doppler,
    );
    let check = match db {
        Err(e) => Check::Invalid(e),
        Ok(db) => match db.check() {
            Ok(()) => Check::Ok(format!("reachable at {}", db.target())),
            Err(e) if devkit_todo_postgres::is_unreachable(&e) => {
                Check::Warn(format!("unreachable: {e:#}"))
            }
            Err(e) => Check::Invalid(format!("{e:#}")),
        },
    };
    Row {
        key: "todo_database",
        data: serde_json::Value::Null,
        source,
        check,
    }
}

/// Where the Supabase API's URL and key resolve from, and whether the API
/// answers. The URL is shown; the key never is.
fn todo_api_rows(config: &devkit_config::SupabaseConfig) -> Vec<Row> {
    let opened = crate::todo::store::open_api(
        config,
        TODO_DATABASE_WAIT,
        crate::todo::store::SecretLookup::Doppler,
    );
    let url = Row {
        key: "todo_api_url",
        data: serde_json::Value::Null,
        source: opened.url_source,
        check: match &opened.api {
            Ok(api) => Check::Ok(api.url().to_string()),
            Err(e) => Check::Invalid(e.clone()),
        },
    };
    let set = opened.key_source != Source::Unset;
    let key = Row {
        key: "todo_api_key",
        data: serde_json::Value::Null,
        source: opened.key_source,
        check: match set {
            true => Check::Ok("set".into()),
            false => Check::Unset(HINT_TODO_API_KEY),
        },
    };
    let Ok(api) = opened.api else {
        return vec![url, key];
    };
    let check = match api.check() {
        Ok(()) => Check::Ok(format!("answers at {}", api.url())),
        Err(e) if e.is::<http::UntrustedCertificate>() => Check::Warn(format!("{e:#}")),
        Err(e) if devkit_todo_supabase::is_unreachable(&e) => {
            Check::Warn(format!("unreachable: {e:#}"))
        }
        Err(e) => Check::Invalid(format!("{e:#}")),
    };
    let answers = Row {
        key: "todo_api",
        data: serde_json::Value::Null,
        source: Source::Unset,
        check,
    };
    vec![url, key, answers]
}

/// What harness logging is actually doing, rather than what a config says.
///
/// The runtime probe reads each `[harness]` key independently so one bad key
/// cannot take the others down, which means a misspelled key changes nothing
/// and reports nothing: `HarnessSection` carries no `deny_unknown_fields`, and
/// adding one would not help, because nothing deserialises through the struct
/// on that path. A row printing what you are actually getting is the mechanism
/// that catches it — so it reports the *effective* mode, after the downward
/// clamp every project layer can apply, not the configured one.
fn harness_log_row() -> Row {
    let cwd = std::env::current_dir().unwrap_or_else(|_| std::path::PathBuf::from("."));
    let settings = devkit_common::harness_log::resolve(&cwd);
    let global = devkit_common::harness::global_config_path().filter(|p| p.exists());
    let bytes = settings.dir.as_deref().map_or(0, log_dir_bytes);
    // Through serde, so the names are the ones `config.toml` spells.
    let data = serde_json::json!({
        "enabled": settings.enabled,
        "command": settings.command,
        "prompt": settings.prompt,
        "dir": settings.dir.as_deref().map(|d| d.to_string_lossy()),
        "bytes": bytes,
        "global_config": global.is_some(),
    });
    let command = data["command"].as_str().unwrap_or_default();
    let prompt = data["prompt"].as_str().unwrap_or_default();
    let detail = format!(
        "command={command} prompt={prompt}, {bytes} bytes in {}",
        settings
            .dir
            .as_deref()
            .map_or_else(|| "no directory".to_string(), |d| d.display().to_string())
    );
    let check = if settings.dir.is_none() {
        Check::Warn(
            devkit_common::harness_log::default_dir()
                .err()
                .map_or_else(|| "no log directory".to_string(), |e| format!("{e:#}")),
        )
    } else if !settings.enabled {
        Check::Unset(HINT_HARNESS_LOG)
    } else if settings.command == devkit_config::Fidelity::Full {
        Check::Warn(format!(
            "{detail} — full command text is recorded verbatim, secrets included"
        ))
    } else {
        Check::Ok(detail)
    };
    Row {
        key: "harness_log",
        data,
        source: if global.is_some() {
            Source::File
        } else {
            Source::Unset
        },
        check,
    }
}

/// The log's size on disk. Unreadable is zero rather than an error: this is a
/// report, and a directory that cannot be read is reported as the rest of the
/// row's facts, not instead of them.
fn log_dir_bytes(dir: &std::path::Path) -> u64 {
    let Ok(days) = std::fs::read_dir(dir) else {
        return 0;
    };
    days.filter_map(Result::ok)
        .filter_map(|day| std::fs::read_dir(day.path()).ok())
        .flat_map(|files| files.filter_map(Result::ok))
        .filter_map(|f| f.metadata().ok())
        .filter(std::fs::Metadata::is_file)
        .map(|m| m.len())
        .sum()
}

fn source_label(s: &Source) -> &'static str {
    match s {
        Source::Env => "env",
        Source::Doppler => "doppler",
        Source::File => "file",
        Source::Unset => "unset",
    }
}

fn print_human(rows: &[Row]) {
    for r in rows {
        let (mark, detail) = match &r.check {
            Check::Ok(d) => ("✓", d.clone()),
            Check::Warn(d) => ("⚠", d.clone()),
            Check::Invalid(d) => ("✗", d.clone()),
            Check::Unreachable => ("?", "unreachable".to_string()),
            Check::Unset(hint) => ("·", format!("unset — {hint}")),
        };
        let line = format!("{mark} {:16} {:5} {detail}", r.key, source_label(&r.source));
        // The only colour in this report. `ui::yellow` is a no-op off a
        // terminal, so `--json` and a piped run are unchanged.
        match r.check {
            Check::Warn(_) => println!("{}", devkit_common::ui::yellow(&line)),
            _ => println!("{line}"),
        }
    }
}

/// Rows renamed from their `issue_` spelling. The JSON repeats each under its
/// old key, so readers of the old key keep working.
const RENAMED_KEYS: [Renamed; 1] = [Renamed {
    old: "issue_events",
    new: "ticket_events",
}];

fn print_json(rows: &[Row]) {
    let arr: Vec<_> = rows
        .iter()
        .flat_map(|r| {
            let (status, detail): (&str, Option<String>) = match &r.check {
                Check::Ok(d) => ("ok", Some(d.clone())),
                Check::Warn(d) => ("warn", Some(d.clone())),
                Check::Invalid(d) => ("invalid", Some(d.clone())),
                Check::Unreachable => ("unreachable", None),
                Check::Unset(h) => ("unset", Some((*h).to_string())),
            };
            let mut obj = serde_json::json!({
                "key": r.key,
                "source": source_label(&r.source),
                "status": status,
                "detail": detail,
            });
            // A row's own fields, merged rather than nested: a reader asking
            // for the effective mode should not have to know which rows carry
            // a sub-object.
            if let (Some(target), Some(extra)) = (obj.as_object_mut(), r.data.as_object()) {
                for (k, v) in extra {
                    target.insert(k.clone(), v.clone());
                }
            }
            let old = renamed::old(&RENAMED_KEYS, r.key).map(|old| {
                let mut alias = obj.clone();
                alias["key"] = old.into();
                alias
            });
            std::iter::once(obj).chain(old)
        })
        .collect();
    println!("{}", serde_json::to_string_pretty(&arr).unwrap());
}

/// Unnumbered steps: how many run depends on which credentials are set, so a
/// fixed `[i/N]` would either be wrong or have to be kept in sync with every
/// row added here.
pub fn run(json: bool) -> Result<()> {
    let steps = Steps::new();
    let rows = gather(&steps);
    steps.clear();
    if json {
        print_json(&rows);
    } else {
        print_human(&rows);
    }
    if worst_exit(&rows) != 0 {
        std::process::exit(1);
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use devkit_common::tracker::none;

    use super::*;

    fn row(check: Check) -> Row {
        Row {
            key: "x",
            data: serde_json::Value::Null,
            source: Source::Unset,
            check,
        }
    }

    #[test]
    fn invalid_fails_exit() {
        let rows = vec![
            row(Check::Ok("ok".into())),
            row(Check::Invalid("bad".into())),
        ];
        assert_eq!(worst_exit(&rows), 1);
    }

    /// A config that exists and does not load is the one case that has to
    /// fail: silence here is what sent users to `devkit config` to find
    /// out why every command was erroring. (`Health::Absent` is covered where
    /// the home layer can be held out of the resolution — see
    /// `config::health_tells_an_absent_config_from_a_broken_one`.)
    #[test]
    fn a_config_that_does_not_load_fails_doctor() {
        let tmp = tempfile::tempdir().unwrap();
        let broken = tmp.path().join("broken");
        std::fs::create_dir_all(&broken).unwrap();
        std::fs::write(broken.join("devkit.toml"), "this is not toml [[[").unwrap();

        let check = config_check(&broken);
        assert!(matches!(check, Check::Invalid(_)), "{check:?}");
        assert_eq!(worst_exit(&[row(check)]), 1);
    }

    #[test]
    fn the_rules_row_names_the_source_and_the_index_it_resolved() {
        let dir = tempfile::tempdir().unwrap();
        let index = dir.path().join("index.json").display().to_string();
        let settings = devkit_config::RulesConfig {
            index: Some(index.clone()),
            ..Default::default()
        };
        let checkout = devkit_common::vcs::Checkout::at(dir.path());
        let [row] = <[Row; 1]>::try_from(rules_rows(&settings, true, &checkout))
            .ok()
            .unwrap();
        assert_eq!(row.key, "rules_source");
        assert_eq!(row.source, Source::File);
        assert_eq!(row.check, Check::Ok(format!("file, json, {index}")));
        // `print_json` merges `data` over the row's own keys, so `source`
        // there would replace the provenance label.
        assert_eq!(
            row.data,
            serde_json::json!({ "name": "file", "kind": "json", "location": index })
        );

        let [row] = <[Row; 1]>::try_from(rules_rows(
            &devkit_config::RulesConfig::default(),
            false,
            &checkout,
        ))
        .ok()
        .unwrap();
        assert_eq!(row.source, Source::Unset);
    }

    #[test]
    fn the_rules_row_names_a_sqlite_store_by_its_kind() {
        let dir = tempfile::tempdir().unwrap();
        let store = dir.path().join("rules.db").display().to_string();
        let settings = devkit_config::RulesConfig {
            index: Some(store.clone()),
            ..Default::default()
        };
        let checkout = devkit_common::vcs::Checkout::at(dir.path());
        let [row] = <[Row; 1]>::try_from(rules_rows(&settings, true, &checkout))
            .ok()
            .unwrap();
        assert_eq!(row.check, Check::Ok(format!("file, sqlite, {store}")));
        assert_eq!(row.data["kind"], "sqlite");
    }

    /// A forge devkit could not find is a warning naming the reason, and one
    /// the project declared absent is its own answer.
    #[test]
    fn the_forge_row_separates_a_declared_none_from_detection_finding_nothing() {
        let dir = tempfile::tempdir().unwrap();
        let at = |kind: Option<devkit_config::ForgeKind>| {
            devkit_common::forge::resolve(
                &devkit_config::ForgeConfig {
                    kind,
                    ..Default::default()
                },
                &devkit_config::GithubConfig::default(),
                &dir.path().to_string_lossy(),
                None,
            )
        };
        match forge_check(&at(Some(devkit_config::ForgeKind::None))) {
            Check::Ok(d) => assert!(d.contains("[forge] kind"), "{d}"),
            other => panic!("a declared none is not a fault: {other:?}"),
        }
        match forge_check(&at(None)) {
            Check::Warn(d) => assert!(d.contains("[forge] kind"), "{d}"),
            other => panic!("finding no forge is a warning: {other:?}"),
        }
    }

    /// The row exists so ambient detection is debuggable: on a machine with a
    /// globally exported `LINEAR_API_KEY`, a project with nothing in Linear
    /// resolves to Linear and ready, and no other CLI path says so.
    #[test]
    fn the_tracker_row_names_the_kind_and_why_it_resolved() {
        let declared = Resolved {
            tracker: Box::new(none::NoneTracker),
            declared: true,
            reason: "[tracker] kind = \"none\"".into(),
        };
        match tracker_check(&declared) {
            Check::Ok(d) => assert_eq!(d, "none — [tracker] kind = \"none\""),
            other => panic!("a declared tracker is not a fault: {other:?}"),
        }

        let fell_back = Resolved {
            tracker: Box::new(none::NoneTracker),
            declared: false,
            reason: "detected: no LINEAR_API_KEY and no GitHub origin remote".into(),
        };
        match tracker_check(&fell_back) {
            Check::Warn(d) => {
                assert!(
                    d.starts_with("none — detected: no LINEAR_API_KEY"),
                    "the detail leads with the kind and the reason: {d}"
                );
                assert!(
                    d.contains("[tracker] kind"),
                    "the warning says what to set: {d}"
                );
            }
            other => panic!("a tracker devkit fell back to is worth a warning: {other:?}"),
        }
    }

    /// A github fake tracker with `ready` forced false, standing in for a real
    /// `GithubTracker` with no token — `ready()` on the real adapter reads the
    /// process-global `github::token()`, which a unit test cannot pin.
    fn unready_github(declared: bool, reason: &str) -> Resolved {
        let mut tracker =
            devkit_common::tracker::fake::FakeTracker::new().with_kind(TrackerKind::Github);
        tracker.ready = false;
        Resolved {
            tracker: Box::new(tracker),
            declared,
            reason: reason.into(),
        }
    }

    /// A project that names `[tracker] kind = "github"` still warns about a
    /// missing token: the adapter is the project's own declared choice, so the
    /// `declared || ready` arm would otherwise mark it Ok with no token in
    /// play.
    #[test]
    fn a_declared_github_tracker_with_no_token_warns_about_the_token() {
        let r = unready_github(true, "[tracker] kind = \"github\"");
        match tracker_check(&r) {
            Check::Warn(d) => {
                assert!(d.contains("no GitHub token"), "{d}");
                assert!(d.contains("gh auth login"), "{d}");
            }
            other => panic!("a declared github tracker with no token is a warning: {other:?}"),
        }
    }

    /// A detected GitHub origin with no token warns about the token, not about
    /// naming `[tracker] kind` — the tracker already resolved to the real
    /// adapter, so the generic "name your tracker" advice would be wrong.
    #[test]
    fn a_detected_github_tracker_with_no_token_warns_about_the_token_not_kind() {
        let r = unready_github(
            false,
            &format!(
                "{}github.com `origin` remote",
                devkit_common::tracker::DETECTED
            ),
        );
        match tracker_check(&r) {
            Check::Warn(d) => {
                assert!(d.contains("no GitHub token"), "{d}");
                assert!(!d.contains("[tracker] kind"), "{d}");
            }
            other => {
                panic!("a detected github tracker with no token warns about the token: {other:?}")
            }
        }
    }

    #[test]
    fn stray_check_severity_by_count() {
        assert!(matches!(stray_check(0), Check::Ok(_)));
        assert!(matches!(stray_check(3), Check::Warn(_)));
    }

    #[test]
    fn no_orphans_is_an_ok_row() {
        assert!(matches!(baseline_orphan_check(0, 0, 0), Check::Ok(_)));
    }

    #[test]
    fn orphans_warn_and_name_the_prune_command() {
        let Check::Warn(msg) = baseline_orphan_check(2, 1_500_000_000, 0) else {
            panic!("expected a warning");
        };
        assert!(msg.contains("devrun baseline prune"), "{msg}");
    }

    /// An unreadable worktree means no baseline is provably orphaned, so the
    /// row must not quote a byte figure — one it cannot back up.
    #[test]
    fn unreadable_worktrees_warn_without_a_byte_figure() {
        let Check::Warn(msg) = baseline_orphan_check(0, 0, 3) else {
            panic!("expected a warning");
        };
        assert!(msg.contains('3'), "{msg}");
        assert!(!msg.contains("MiB"), "{msg}");
    }

    #[test]
    fn version_skew_warns_only_when_binary_is_older() {
        assert!(matches!(
            version_skew_check("0.10.0", Some("0.11.0")),
            Check::Warn(_)
        ));
        assert!(matches!(
            version_skew_check("0.11.0", Some("0.11.0")),
            Check::Ok(_)
        ));
        assert!(matches!(
            version_skew_check("0.12.0", Some("0.11.0")),
            Check::Ok(_)
        ));
        // fail-soft: no plugin cache or unparseable versions never warn
        assert!(matches!(version_skew_check("0.11.0", None), Check::Ok(_)));
        assert!(matches!(
            version_skew_check("0.11.0", Some("garbage")),
            Check::Ok(_)
        ));
    }

    #[test]
    fn skew_warning_names_both_versions() {
        let Check::Warn(msg) = version_skew_check("0.10.0", Some("0.11.0")) else {
            panic!("older binary must warn");
        };
        assert!(msg.contains("0.10.0") && msg.contains("0.11.0"), "{msg}");
    }

    #[test]
    fn newest_plugin_version_compares_numerically() {
        let dir = tempfile::tempdir().unwrap();
        for v in ["0.9.1", "0.10.0", "not-a-version"] {
            std::fs::create_dir(dir.path().join(v)).unwrap();
        }
        assert_eq!(
            newest_plugin_version(dir.path()).as_deref(),
            Some("0.10.0"),
            "0.10.0 > 0.9.1 numerically (lexical order would pick 0.9.1)"
        );
        let empty = tempfile::tempdir().unwrap();
        assert_eq!(newest_plugin_version(empty.path()), None);
    }

    #[test]
    fn unset_and_unreachable_pass_exit() {
        let rows = vec![
            row(Check::Unset("h")),
            row(Check::Unreachable),
            row(Check::Ok("ok".into())),
        ];
        assert_eq!(worst_exit(&rows), 0);
    }

    #[test]
    fn harness_identity_reports_a_detected_session() {
        let id = Some(devkit_locks::ident::Identity::Resolved("S".into()));
        assert!(matches!(harness_identity_check(id, true), Check::Ok(_)));
    }

    #[test]
    fn harness_identity_is_silent_outside_a_harness() {
        assert!(matches!(
            harness_identity_check(None, false),
            Check::Unset(_)
        ));
    }

    #[test]
    fn harness_identity_warns_when_a_harness_names_no_session_variable() {
        match harness_identity_check(None, true) {
            Check::Warn(m) => assert!(m.contains("CLAUDE_CODE_"), "names the prefixes: {m}"),
            other => panic!("expected Warn, got {other:?}"),
        }
    }

    #[test]
    fn harness_identity_warns_on_an_ambiguous_environment() {
        let id = Some(devkit_locks::ident::Identity::Ambiguous(vec![
            devkit_locks::ident::Candidate {
                var: "CLAUDE_CODE_SESSION_ID",
                value: "a".into(),
            },
            devkit_locks::ident::Candidate {
                var: "CODEX_SESSION_ID",
                value: "b".into(),
            },
        ]));
        match harness_identity_check(id, true) {
            Check::Warn(m) => assert!(
                m.contains("CLAUDE_CODE_SESSION_ID=a") && m.contains("CODEX_SESSION_ID=b"),
                "names both: {m}"
            ),
            other => panic!("expected Warn, got {other:?}"),
        }
    }

    #[test]
    fn excludes_check_names_each_missing_pattern_and_the_fix() {
        let path = std::path::Path::new("/h/.config/git/ignore");
        assert_eq!(
            excludes_check(path, &["*.local", "*.local.*"]),
            Check::Warn(
                "/h/.config/git/ignore lacks *.local, *.local.*; run: devkit install".into()
            )
        );
        assert!(matches!(excludes_check(path, &[]), Check::Ok(_)));
    }
}
