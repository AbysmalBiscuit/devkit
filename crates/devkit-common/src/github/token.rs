//! Which token devkit sends to a GitHub host, decided here alone: the
//! environment, then the token stored for the repository's owner, then the one
//! `gh` holds. A caller names the host and owner and never picks a token.

use std::{
    collections::HashMap,
    sync::{Mutex, OnceLock},
};

use super::{GITHUB_COM, GraphqlStatus, rate_limited};
use crate::{
    forge::remote::same_host,
    http::{self, StatusCode},
    secrets,
};

/// Where the GitHub token devkit sends was found. `Env` names the variable so
/// a report can print it; `Stored` names the `host/owner` a token was stored
/// for; `Gh` means `gh auth token` produced it, which is the only case where
/// gh's active account is also devkit's identity.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum TokenSource {
    Env(&'static str),
    Stored(&'static str),
    Gh,
    None,
}

impl TokenSource {
    /// `e`, naming the stored token when that is what GitHub denied.
    pub fn blame(self, e: anyhow::Error) -> anyhow::Error {
        if denied(&e) { self.named(e) } else { e }
    }

    /// `e`, a denial, naming the stored token that caused it.
    pub(super) fn named(self, e: anyhow::Error) -> anyhow::Error {
        let TokenSource::Stored(whose) = self else {
            return e;
        };
        let owner = whose.rsplit('/').next().unwrap_or(whose);
        e.context(format!(
            "GitHub denied the token stored for {whose}; `devkit auth github --token <token> \
             --owner {owner}` replaces it"
        ))
    }
}

pub(super) type Resolution = (Option<String>, TokenSource);

/// The variables devkit reads a token from for `host`, in order.
pub(super) fn token_vars(host: &str) -> [&'static str; 2] {
    if same_host(host, GITHUB_COM) {
        ["GH_TOKEN", "GITHUB_TOKEN"]
    } else {
        ["GH_ENTERPRISE_TOKEN", "GITHUB_ENTERPRISE_TOKEN"]
    }
}

/// The variable holding a token for `host`, which wins over a stored one.
pub fn env_override(host: &str) -> Option<&'static str> {
    let env = |k: &str| std::env::var(k).ok();
    from_env(&token_vars(host), &env)
        .or_else(|| from_env(&gh_vars(host), &env))
        .map(|(key, _)| key)
}

/// Token and source for `owner`'s repositories on `host`, resolved once per
/// process. An owner with no stored token shares the host's resolution, so
/// `gh auth token` runs once per host.
pub(super) fn resolved(host: &str, owner: Option<&str>) -> &'static Resolution {
    type Key = (String, Option<String>);
    static T: OnceLock<Mutex<HashMap<Key, &'static Resolution>>> = OnceLock::new();
    let owner = owner.filter(|o| secrets::github_token(host, o).is_some());
    let key = (
        host.to_ascii_lowercase(),
        owner.map(str::to_ascii_lowercase),
    );
    let mut cache = T.get_or_init(Default::default).lock().expect("token cache");
    if let Some(r) = cache.get(&key) {
        return r;
    }
    let r: &'static Resolution = Box::leak(Box::new(resolve(
        host,
        owner,
        |k| std::env::var(k).ok(),
        |o| secrets::github_token(host, o).map(String::from),
        || gh_token(host),
    )));
    cache.insert(key, r);
    r
}

/// The variable and token that make a `gh` child send the token stored for
/// `owner`, or `None` when devkit would not send a stored one itself.
pub(super) fn gh_env(host: &str, owner: Option<&str>) -> Option<(&'static str, &'static str)> {
    secrets::github_token(host, owner?)?;
    match resolved(host, owner) {
        (Some(token), TokenSource::Stored(_)) => Some((gh_vars(host)[0], token)),
        _ => None,
    }
}

/// The first token found, in the order the module documents.
fn resolve(
    host: &str,
    owner: Option<&str>,
    env: impl Fn(&str) -> Option<String>,
    stored: impl Fn(&str) -> Option<String>,
    gh: impl FnOnce() -> Option<String>,
) -> Resolution {
    if let Some((key, token)) = from_env(&token_vars(host), &env) {
        return (Some(token), TokenSource::Env(key));
    }
    // With a variable `gh` reads set, `gh auth token` answers with it, as it
    // does with no stored token, so the stored one is not consulted.
    if from_env(&gh_vars(host), &env).is_none()
        && let Some(owner) = owner
        && let Some(token) = stored(owner)
    {
        let whose = format!("{host}/{owner}").leak();
        return (Some(token), TokenSource::Stored(whose));
    }
    match gh() {
        Some(token) => (Some(token), TokenSource::Gh),
        None => (None, TokenSource::None),
    }
}

fn from_env(
    keys: &[&'static str],
    env: &dyn Fn(&str) -> Option<String>,
) -> Option<(&'static str, String)> {
    keys.iter().copied().find_map(|key| {
        let token = env(key)?.trim().to_string();
        (!token.is_empty()).then_some((key, token))
    })
}

/// `--hostname` is explicit: with `GH_HOST` set, an unqualified call returns
/// another host's token, which would then be sent here.
fn gh_token(host: &str) -> Option<String> {
    let out = crate::cmd::capture("gh", &["auth", "token", "--hostname", host], None).ok()?;
    let token = out.trim();
    (!token.is_empty()).then(|| token.to_string())
}

/// The variables `gh` reads a token from for `host`, in its own order. It
/// treats a `ghe.com` tenant as it does github.com.
fn gh_vars(host: &str) -> [&'static str; 2] {
    if host.to_ascii_lowercase().ends_with(".ghe.com") {
        ["GH_TOKEN", "GITHUB_TOKEN"]
    } else {
        token_vars(host)
    }
}

/// Whether GitHub answered `e`'s request by denying its token: an HTTP 401 or
/// 403 other than a rate limit, or GraphQL's own words for one.
fn denied(e: &anyhow::Error) -> bool {
    let stderr = crate::cmd::failed_stderr(e);
    let said = stderr
        .map_or_else(|| format!("{e:#}"), String::from)
        .to_lowercase();
    if rate_limited(&said) {
        return false;
    }
    let status = http::status(e).or_else(|| {
        e.downcast_ref::<GraphqlStatus>()
            .map(|answer| answer.status)
    });
    matches!(
        status,
        Some(StatusCode::UNAUTHORIZED | StatusCode::FORBIDDEN)
    ) || ["resource not accessible", "bad credentials"]
        .iter()
        .any(|words| said.contains(words))
        || stderr.is_some_and(|s| s.contains("HTTP 401") || s.contains("HTTP 403"))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_environment_wins_over_stored_and_gh() {
        let (token, source) = resolve(
            "github.com",
            Some("acme"),
            |k| (k == "GH_TOKEN").then(|| "made-up-env".to_string()),
            |_| panic!("a stored token is not asked for when the environment has one"),
            || panic!("gh is not asked for when the environment has one"),
        );
        assert_eq!(token.as_deref(), Some("made-up-env"));
        assert_eq!(source, TokenSource::Env("GH_TOKEN"));
    }

    #[test]
    fn a_blank_env_value_is_skipped() {
        let (token, source) = resolve(
            "github.com",
            None,
            |k| match k {
                "GH_TOKEN" => Some("  ".to_string()),
                "GITHUB_TOKEN" => Some("made-up-env".to_string()),
                _ => None,
            },
            |_| None,
            || None,
        );
        assert_eq!(token.as_deref(), Some("made-up-env"));
        assert_eq!(source, TokenSource::Env("GITHUB_TOKEN"));
    }

    #[test]
    fn a_stored_token_wins_over_gh() {
        let (token, source) = resolve(
            "github.com",
            Some("acme"),
            |_| None,
            |owner| (owner == "acme").then(|| "made-up-stored".to_string()),
            || panic!("gh is not asked for when a stored token exists"),
        );
        assert_eq!(token.as_deref(), Some("made-up-stored"));
        assert_eq!(source, TokenSource::Stored("github.com/acme"));
    }

    #[test]
    fn the_environment_gh_reads_wins_over_a_stored_token_on_a_ghe_com_host() {
        let (token, source) = resolve(
            "acme.ghe.com",
            Some("acme"),
            |k| (k == "GH_TOKEN").then(|| "made-up-env".to_string()),
            |_| panic!("a stored token is not asked for when gh reads the environment"),
            || Some("made-up-env".to_string()),
        );
        assert_eq!(token.as_deref(), Some("made-up-env"));
        assert_eq!(source, TokenSource::Gh);
    }

    #[test]
    fn no_owner_never_asks_for_a_stored_token() {
        let (token, source) = resolve(
            "github.com",
            None,
            |_| None,
            |_| panic!("without an owner there is no stored token to ask for"),
            || Some("made-up-gh".to_string()),
        );
        assert_eq!(token.as_deref(), Some("made-up-gh"));
        assert_eq!(source, TokenSource::Gh);
    }

    #[test]
    fn gh_supplies_the_token_when_nothing_is_stored() {
        let (token, source) = resolve(
            "github.com",
            Some("acme"),
            |_| None,
            |_| None,
            || Some("made-up-gh".to_string()),
        );
        assert_eq!(token.as_deref(), Some("made-up-gh"));
        assert_eq!(source, TokenSource::Gh);
    }

    #[test]
    fn nothing_resolves_to_no_token() {
        let (token, source) = resolve("github.com", Some("acme"), |_| None, |_| None, || None);
        assert_eq!(token, None);
        assert_eq!(source, TokenSource::None);
    }

    #[test]
    fn gh_vars_name_the_variables_gh_reads_per_host() {
        assert_eq!(gh_vars("github.com"), ["GH_TOKEN", "GITHUB_TOKEN"]);
        assert_eq!(gh_vars("acme.ghe.com"), ["GH_TOKEN", "GITHUB_TOKEN"]);
        assert_eq!(gh_vars("ghe.acme.test"), [
            "GH_ENTERPRISE_TOKEN",
            "GITHUB_ENTERPRISE_TOKEN"
        ]);
    }

    #[test]
    fn a_denial_names_only_a_stored_token() {
        let denial = || {
            anyhow::anyhow!(
                "GitHub GraphQL error: Resource not accessible by personal access token"
            )
        };
        let named = format!(
            "{:#}",
            TokenSource::Stored("github.com/acme").blame(denial())
        );
        assert!(named.contains("github.com/acme"));
        assert!(named.contains("--owner acme"));
        assert_eq!(
            format!("{:#}", TokenSource::Env("GH_TOKEN").blame(denial())),
            "GitHub GraphQL error: Resource not accessible by personal access token"
        );
    }

    #[test]
    fn a_rate_limit_is_not_a_denial() {
        let limited = || {
            anyhow::Error::from(GraphqlStatus {
                status: StatusCode::FORBIDDEN,
                body: "API rate limit exceeded".to_string(),
            })
        };
        assert_eq!(
            format!(
                "{:#}",
                TokenSource::Stored("github.com/acme").blame(limited())
            ),
            format!("{:#}", limited())
        );
    }
}
