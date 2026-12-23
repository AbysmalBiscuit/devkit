use anyhow::{Context, Result};
use devkit_common::vcs::{Vcs, VersionControl};

use crate::ticket::{prs, triage};

mod bucket;
mod cache;
mod chart;
mod data;

/// How a timeline folds events into its buckets.
#[derive(Clone, Copy, Debug, PartialEq, Eq, clap::ValueEnum)]
pub enum Aggregate {
    /// Everything up to each bucket's end: running totals of commits and PRs,
    /// and each ticket's status as of the bucket's end.
    Cumulative,
    /// Only what happened inside each bucket: commits and PRs in it, and
    /// tickets entering each status in it.
    Period,
}

impl Aggregate {
    fn label(self) -> &'static str {
        match self {
            Aggregate::Cumulative => "cumulative",
            Aggregate::Period => "per period",
        }
    }
}

pub struct DashboardArgs {
    pub bucket: String,
    pub chart: String,
    pub mode: String,
    pub aggregate: Option<Aggregate>,
    pub all_roles: bool,
    pub author: Option<String>,
    pub no_plots: bool,
    pub no_cache: bool,
    pub dir: Option<String>,
    pub config: Option<String>,
}

pub fn run(args: DashboardArgs) -> Result<()> {
    let start = args.dir.clone().unwrap_or_else(|| ".".to_string());

    // At-a-glance: worktree triage, then my PRs + PRs awaiting my review.
    let report = crate::ticket::status::gather_live(&start, &[], args.config.as_deref())?;
    triage::render(&report, false);
    println!();
    // The PR tables are a secondary panel; if gh is unavailable the rest of the
    // dashboard (triage above, timelines below) must still render.
    if let Err(e) = prs::run(
        true,
        true,
        None,
        false,
        args.config.clone(),
        devkit_ticket::prs::Fetch::default(),
    ) {
        eprintln!("(PR tables unavailable: {e})");
    }

    if args.no_plots {
        return Ok(());
    }

    use std::collections::HashMap;

    use chrono::Utc;
    let now: chrono::DateTime<Utc> = std::time::SystemTime::now().into();
    let width = devkit_common::ui::term_width();

    // The tracker this project talks to, plus its GitHub repositories (when
    // any resolve) — used both to fetch the timeline and to scope its cache
    // entries so two projects, or two viewers of one project, never share
    // a cache file (see `cache::CacheScope`).
    let devkit_common::tracker::Selected {
        tracker: resolved,
        forge: scope_forge,
        config,
        ..
    } = devkit_common::tracker::select(
        args.config.as_deref().map(std::path::Path::new),
        &start,
        None,
    );
    let tracker = resolved.tracker.as_ref();
    let scope_repo = scope_forge
        .repos
        .issues()
        .or_else(|_| scope_forge.repos.prs())
        .map(|r| r.slug.clone())
        .unwrap_or_default();
    let viewer = match tracker.kind() {
        devkit_common::tracker::TrackerKind::Linear => {
            devkit_common::secrets::resolve("LINEAR_API_KEY").unwrap_or_default()
        }
        devkit_common::tracker::TrackerKind::Github => {
            let repos: Vec<_> = [scope_forge.repos.issues(), scope_forge.repos.prs()]
                .into_iter()
                .filter_map(Result::ok)
                .collect();
            if repos.is_empty() {
                devkit_common::github::Api::new(scope_forge.repos.github_host())
                    .token()
                    .unwrap_or_default()
                    .to_string()
            } else {
                repos
                    .into_iter()
                    .map(|repo| {
                        devkit_common::github::Api::for_repo(repo)
                            .token()
                            .unwrap_or_default()
                    })
                    .collect::<Vec<_>>()
                    .join("\n")
            }
        }
        devkit_common::tracker::TrackerKind::None => String::new(),
    };
    let status_source = match tracker.kind() {
        devkit_common::tracker::TrackerKind::Github => Some(
            config
                .as_ref()
                .map(|c| c.github.status_source())
                .unwrap_or_else(|| devkit_config::GithubConfig::default().status_source()),
        ),
        devkit_common::tracker::TrackerKind::Linear | devkit_common::tracker::TrackerKind::None => {
            None
        }
    };
    let scope = cache::CacheScope {
        tracker: tracker.kind(),
        repo: scope_repo,
        viewer,
        status_source,
    };

    // --- Issues by status over time ---
    let use_cache = !args.no_cache;
    let steps = devkit_common::progress::Steps::new();
    let pb = steps.spinner(&format!("Loading {} issue history...", tracker.kind()));
    let issues = data::issues(tracker, &scope, use_cache, |n| {
        pb.set_message(format!(
            "Loading {} issue history... {n} issues",
            tracker.kind()
        ));
    });
    pb.finish_and_clear();
    if issues.is_empty() {
        let kind = tracker.kind();
        if let Some(why) = resolved.unbuilt_reason() {
            println!("\n(no issue timeline — {why})");
        } else if !tracker.ready() {
            let hint = match kind {
                devkit_common::tracker::TrackerKind::Linear => "set LINEAR_API_KEY",
                devkit_common::tracker::TrackerKind::Github => {
                    "set GH_TOKEN/GITHUB_TOKEN, run `devkit auth github --token <token>`, \
                     or run `gh auth login`"
                }
                devkit_common::tracker::TrackerKind::None => "set [tracker] kind",
            };
            println!("\n(no {kind} issues — {hint} for the issue timeline)");
        } else {
            println!("\n({kind} returned no assigned issues)");
        }
    } else if let Some(first) = data::origin(tracker, &issues) {
        let b = if args.bucket == "auto" {
            bucket::choose_bucket(first, now, width).to_string()
        } else {
            args.bucket.clone()
        };
        let starts = bucket::bucket_starts(first, now, &b);
        let labels: Vec<String> = starts.iter().map(|s| bucket::label_for(*s, &b)).collect();

        let mut meta: HashMap<String, (devkit_common::tracker::StateKind, String)> = HashMap::new();
        let replays: Vec<_> = issues
            .iter()
            .map(|i| bucket::parse_issue(i, &mut meta))
            .collect();

        // Lifecycle stacking order: type rank, then name.
        let mut names: Vec<String> = meta.keys().cloned().collect();
        names.sort_by(|a, b| {
            bucket::type_rank(meta[a].0)
                .cmp(&bucket::type_rank(meta[b].0))
                .then_with(|| a.cmp(b))
        });

        let aggregate = args.aggregate.unwrap_or(Aggregate::Cumulative);
        let series = bucket::status_series(&replays, &names, &starts, now, aggregate);
        // Drop statuses that never appear.
        let keep: Vec<usize> = (0..names.len())
            .filter(|&i| series[i].iter().any(|&v| v > 0))
            .collect();
        let names: Vec<String> = keep.iter().map(|&i| names[i].clone()).collect();
        let mut series: Vec<Vec<u32>> = keep.iter().map(|&i| series[i].clone()).collect();
        let colors: Vec<(u8, u8, u8)> = names.iter().map(|n| chart::hex_rgb(&meta[n].1)).collect();

        if args.mode == "proportional" {
            for bi in 0..starts.len() {
                let total: u32 = series.iter().map(|s| s[bi]).sum();
                if total > 0 {
                    for s in series.iter_mut() {
                        s[bi] = (s[bi] as f64 / total as f64 * 100.0).round() as u32;
                    }
                }
            }
        }

        let unit = if args.mode == "proportional" { "%" } else { "" };
        let title = format!(
            "My {} issues by status, per {b}, {}, {}",
            tracker.kind(),
            args.mode,
            aggregate.label()
        );
        if args.chart == "line" {
            chart::render_lines(&title, &series, &names, &colors, unit);
        } else {
            chart::render_stacked_bars(
                &title,
                &labels,
                &series,
                &names,
                &colors,
                &starts,
                b == "day",
                unit,
            );
        }
    }

    // Footer for issues.
    let open_now = issues.iter().filter(|i| i.state.kind.is_open()).count();
    if !issues.is_empty() {
        println!("\nTotal assigned: {}   open now: {open_now}", issues.len());
    }

    // --- PRs opened/merged + commits over time ---
    let author = match args.author.clone() {
        Some(a) => a,
        None => capture_email(&start),
    };
    let primary = devkit_common::vcs::primary_checkout(std::path::Path::new(&start))?;
    let primary = primary
        .to_str()
        .context("primary checkout path not UTF-8")?;
    // The `[github]` config lives beside `start`'s `devkit.toml`, not the
    // primary checkout — only the `origin` remote lookup runs against that.
    let loaded = devkit_ports::load::load(
        args.config.as_deref().map(std::path::Path::new),
        std::path::Path::new(&start),
    )?;
    let forge =
        devkit_common::forge::resolve(&loaded.config.forge, &loaded.config.github, primary, None);
    // Absent, not `?`: the PR-timeline section degrades to empty when no PR
    // repository resolves (a Linear project whose code is not on GitHub is
    // exactly the shape `[github]` exists to serve), while the issue charts
    // and commit history above and below it still render.
    let pr = forge
        .repos
        .prs()
        .ok()
        .map(|repo| (forge.forge.as_ref(), repo));
    let steps = devkit_common::progress::Steps::new();
    let pr_pb = steps.spinner("[1/2] Loading PR history...");
    let commit_pb = steps.spinner("[2/2] Loading commit history...");
    let (opened, merged, add, del, commits) = std::thread::scope(|s| {
        let pr_t = s.spawn(|| {
            let timeline = data::pr_timeline(args.all_roles, use_cache, pr, &scope);
            pr_pb.finish_and_clear();
            timeline
        });
        let commit_t = s.spawn(|| {
            let commits = data::commit_dates(primary, &author);
            commit_pb.finish_and_clear();
            commits
        });
        let (opened, merged, add, del) = pr_t.join().expect("pr timeline thread panicked");
        let commits = commit_t.join().expect("commit thread panicked");
        (opened, merged, add, del, commits)
    });

    let mut stamps: Vec<chrono::DateTime<Utc>> = Vec::new();
    stamps.extend(opened.iter().copied());
    stamps.extend(merged.iter().copied());
    stamps.extend(commits.iter().copied());
    if let Some(&first) = stamps.iter().min() {
        let b = if args.bucket == "auto" {
            bucket::choose_bucket(first, now, width).to_string()
        } else {
            args.bucket.clone()
        };
        let starts = bucket::bucket_starts(first, now, &b);
        let labels: Vec<String> = starts.iter().map(|s| bucket::label_for(*s, &b)).collect();
        let aggregate = args.aggregate.unwrap_or(Aggregate::Period);
        let count = |dates: &[chrono::DateTime<Utc>]| {
            let per_bucket = bucket::tally(&starts, dates);
            match aggregate {
                Aggregate::Cumulative => bucket::running_total(per_bucket),
                Aggregate::Period => per_bucket,
            }
        };
        let c_commits = count(&commits);
        let c_opened = count(&opened);
        let c_merged = count(&merged);
        let suffix = match aggregate {
            Aggregate::Cumulative => ", cumulative",
            Aggregate::Period => "",
        };

        let cyan = (0u8, 200u8, 200u8);
        let orange = (255u8, 150u8, 0u8);
        let green = (0u8, 200u8, 0u8);
        if args.chart == "line" {
            chart::render_lines(
                &format!("Commits per {b}{suffix}"),
                std::slice::from_ref(&c_commits),
                &["commits".into()],
                &[cyan],
                "",
            );
            chart::render_lines(
                &format!("PRs per {b}{suffix}"),
                &[c_opened.clone(), c_merged.clone()],
                &["opened".into(), "merged".into()],
                &[orange, green],
                "",
            );
        } else {
            chart::render_stacked_bars(
                &format!("Commits per {b}{suffix}"),
                &labels,
                std::slice::from_ref(&c_commits),
                &["commits".into()],
                &[cyan],
                &starts,
                b == "day",
                "",
            );
            chart::render_stacked_bars(
                &format!("PRs opened/merged per {b}{suffix}"),
                &labels,
                &[c_opened.clone(), c_merged.clone()],
                &["opened".into(), "merged".into()],
                &[orange, green],
                &starts,
                b == "day",
                "",
            );
        }
    }
    println!(
        "\nPRs: {} opened, {} merged   Commits: {}   Lines: +{add} / -{del}",
        opened.len(),
        merged.len(),
        commits.len()
    );
    Ok(())
}

fn capture_email(start: &str) -> String {
    let start = std::path::Path::new(start);
    Vcs::at(start).user_email(start).unwrap_or_default()
}
