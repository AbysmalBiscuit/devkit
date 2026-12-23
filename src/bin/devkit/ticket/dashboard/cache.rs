//! A freshness-bounded JSON cache for the dashboard's network fetches.
//!
//! The at-a-glance panel (worktree triage + PR tables) is always fetched live.
//! The timeline charts below it are fed by slow-moving historical data from
//! Linear and GitHub — trends that barely move minute to minute — so each of
//! those fetches is memoized to `~/.cache/devkit/dashboard/<key>.json` with the
//! time it was taken. A cached value younger than its TTL is reused instead of
//! refetched; `ticket dashboard --no-cache` bypasses the cache for a fully live
//! render. A cache miss or write failure is never fatal: the fetch just runs.

use std::{
    hash::{Hash, Hasher},
    path::{Path, PathBuf},
    time::{SystemTime, UNIX_EPOCH},
};

use devkit_common::{paths, tracker::TrackerKind};
use serde::{Serialize, de::DeserializeOwned};

fn now_secs() -> u64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map(|d| d.as_secs())
        .unwrap_or(0)
}

/// What a dashboard cache entry belongs to. Two projects on different trackers
/// would otherwise serve each other's timelines, and two viewers of one
/// project would serve each other's assigned issues. A change of status source
/// would otherwise keep showing the old statuses.
pub struct CacheScope {
    pub tracker: TrackerKind,
    pub repo: String,
    pub viewer: String,
    /// Where the cached issues' statuses were read, when the tracker is GitHub.
    pub status_source: Option<devkit_config::StatusSource>,
}

/// Every component is hashed rather than interpolated, so no value — not even
/// a credential in `viewer` — reaches the filename. A configured repository
/// slug reaches this scope and `devkit.toml` travels with a checkout, so a
/// value carrying `..` would otherwise let a read-only dashboard command write
/// outside the cache directory.
///
/// `DefaultHasher` is explicitly not stable across Rust releases; a toolchain
/// upgrade invalidates every cached entry once, which is harmless for a cache
/// this disposable — not a reason to reach for an external hash crate.
fn path_for(scope: &CacheScope, key: &str) -> anyhow::Result<PathBuf> {
    let mut h = std::collections::hash_map::DefaultHasher::new();
    scope.tracker.as_str().hash(&mut h);
    scope.repo.hash(&mut h);
    scope.viewer.hash(&mut h);
    let status_source = match scope.status_source {
        None => "",
        Some(devkit_config::StatusSource::Issue) => "issue",
        Some(devkit_config::StatusSource::Project) => "project",
    };
    status_source.hash(&mut h);
    let digest = format!("{:016x}", h.finish());
    // `key` is a compile-time literal from this module; the scope is not.
    Ok(paths::cache_dir()?
        .join("dashboard")
        .join(format!("{key}-{digest}.json")))
}

#[derive(serde::Deserialize)]
struct Cached<T> {
    fetched_at: u64,
    value: T,
}

#[derive(Serialize)]
struct CachedRef<'a, T> {
    fetched_at: u64,
    value: &'a T,
}

/// Read `path` if it holds a value no older than `ttl` seconds at `now`.
/// `None` when missing, unreadable, stale, or malformed. `ttl == 0` disables
/// the freshness check, treating any cached value as fresh.
fn read_fresh<T: DeserializeOwned>(path: &Path, ttl: u64, now: u64) -> Option<T> {
    let s = std::fs::read_to_string(path).ok()?;
    let c: Cached<T> = serde_json::from_str(&s).ok()?;
    if ttl != 0 && now.saturating_sub(c.fetched_at) > ttl {
        return None;
    }
    Some(c.value)
}

/// Persist `value` at `path`, stamped `now`. Best-effort: errors are swallowed
/// because a cache write failure must not break rendering.
fn write_at<T: Serialize>(path: &Path, value: &T, now: u64) {
    if let Some(parent) = path.parent() {
        let _ = std::fs::create_dir_all(parent);
    }
    if let Ok(bytes) = serde_json::to_vec_pretty(&CachedRef {
        fetched_at: now,
        value,
    }) {
        let _ = std::fs::write(path, bytes);
    }
}

/// Cached value for `scope`/`key` if present and younger than `ttl` seconds;
/// `None` otherwise. Callers gate this on `--no-cache` themselves.
pub fn get<T: DeserializeOwned>(scope: &CacheScope, key: &str, ttl: u64) -> Option<T> {
    read_fresh(&path_for(scope, key).ok()?, ttl, now_secs())
}

/// Persist `value` under `scope`/`key`, stamped with the current time.
/// Best-effort. Callers skip this for empty/failed fetches so a transient
/// miss never poisons the cache.
pub fn put<T: Serialize>(scope: &CacheScope, key: &str, value: &T) {
    if let Ok(path) = path_for(scope, key) {
        write_at(&path, value, now_secs());
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn scratch() -> (tempfile::TempDir, std::path::PathBuf) {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("cache.json");
        (dir, path)
    }

    #[test]
    fn read_fresh_roundtrips_within_ttl() {
        let (_guard, p) = scratch();
        write_at(&p, &vec![1u32, 2, 3], 1000);
        let back: Vec<u32> = read_fresh(&p, 600, 1300).expect("fresh within ttl");
        assert_eq!(back, vec![1, 2, 3]);
    }

    #[test]
    fn read_fresh_rejects_stale() {
        let (_guard, p) = scratch();
        write_at(&p, &"hi".to_string(), 1000);
        // 1000s elapsed exceeds the 600s ttl.
        assert!(read_fresh::<String>(&p, 600, 2000).is_none());
    }

    #[test]
    fn read_fresh_missing_is_none() {
        let (_guard, p) = scratch();
        assert!(read_fresh::<u32>(&p, 600, 1000).is_none());
    }

    #[test]
    fn ttl_zero_never_expires() {
        let (_guard, p) = scratch();
        write_at(&p, &7u32, 0);
        assert_eq!(read_fresh::<u32>(&p, 0, 1_000_000), Some(7));
    }

    #[test]
    fn get_put_roundtrip_under_real_cache_dir() {
        let key = "devkit-dash-cache-getput-probe";
        let s = scope(TrackerKind::Linear, "acme", "me");
        let _ = std::fs::remove_file(path_for(&s, key).unwrap());
        assert!(get::<Vec<i64>>(&s, key, 600).is_none());
        put(&s, key, &vec![10i64, 20, 30]);
        assert_eq!(get::<Vec<i64>>(&s, key, 600), Some(vec![10, 20, 30]));
        let _ = std::fs::remove_file(path_for(&s, key).unwrap());
    }

    fn scope(tracker: TrackerKind, repo: &str, viewer: &str) -> CacheScope {
        CacheScope {
            tracker,
            repo: repo.to_string(),
            viewer: viewer.to_string(),
            status_source: None,
        }
    }

    #[test]
    fn two_status_sources_do_not_share_a_cache_entry() {
        let from_issue = CacheScope {
            status_source: Some(devkit_config::StatusSource::Issue),
            ..scope(TrackerKind::Github, "o/r", "me")
        };
        let from_project = CacheScope {
            status_source: Some(devkit_config::StatusSource::Project),
            ..scope(TrackerKind::Github, "o/r", "me")
        };
        let issue = path_for(&from_issue, "issues").unwrap();
        let project = path_for(&from_project, "issues").unwrap();
        assert_ne!(issue, project);
    }

    #[test]
    fn two_projects_do_not_share_a_cache_entry() {
        // A cache entry belongs to one (tracker, repo, viewer). Every key this
        // module stores — `issues`, `pr-timeline-mine`, `pr-timeline-all` — is
        // a fixed literal, so the scope is the only thing keeping one
        // project's timelines out of another's dashboard.
        let a = path_for(&scope(TrackerKind::Linear, "acme", "me"), "issues").unwrap();
        let b = path_for(&scope(TrackerKind::Github, "o/r", "me"), "issues").unwrap();
        let c = path_for(&scope(TrackerKind::Github, "o/r", "someone"), "issues").unwrap();
        assert_ne!(a, b);
        assert_ne!(b, c);
    }

    #[test]
    fn a_scope_component_cannot_escape_the_cache_directory() {
        // `issues_repo` reaches the scope from `devkit.toml`, which travels
        // with a checkout, so a cache path is built partly from a value
        // the checkout chose. Hashing every component is what keeps a
        // `..` in one inside the cache directory.
        let root = paths::cache_dir().unwrap().join("dashboard");
        let p = path_for(&scope(TrackerKind::Github, "../../../etc", "me"), "issues").unwrap();
        assert!(
            p.starts_with(&root),
            "{} escaped {}",
            p.display(),
            root.display()
        );
        assert!(!p.to_string_lossy().contains(".."), "{}", p.display());
    }
}
