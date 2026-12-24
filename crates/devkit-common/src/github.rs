//! Direct GitHub REST/GraphQL access over [`crate::http::client`], for
//! github.com and GitHub Enterprise Server alike.
//!
//! The `token` module decides which token a request carries. When none
//! resolves, [`Api::token`] returns `None` and callers fall back to their `gh`
//! path.

use std::{
    fmt,
    sync::atomic::{AtomicBool, Ordering},
};

use anyhow::{Context, Result};
pub use reqwest::Method;
use serde_json::Value;

use crate::{
    forge::{Repo, remote::same_host, rest::encode},
    http::{self, StatusCode, client},
};

mod token;

use token::token_vars;
pub use token::{TokenSource, env_override};

const UA: &str = "devkit";

/// The public host, whose API lives on its own `api.` subdomain.
pub const GITHUB_COM: &str = "github.com";

/// One GitHub host's API: github.com, or a GitHub Enterprise Server.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Api {
    host: String,
    owner: Option<String>,
}

impl Api {
    /// For requests about no repository, which never carry a stored token.
    pub fn new(host: &str) -> Api {
        Api {
            host: host.to_string(),
            owner: None,
        }
    }

    /// For requests about `repo`, which may carry the token stored for its
    /// owner.
    pub fn for_repo(repo: &Repo) -> Api {
        Api::for_owner(&repo.host, repo.owner())
    }

    /// For requests about what `owner` holds on `host`, which may carry the
    /// token stored for it.
    pub fn for_owner(host: &str, owner: &str) -> Api {
        Api {
            host: host.to_string(),
            owner: Some(owner.to_string()),
        }
    }

    pub fn host(&self) -> &str {
        &self.host
    }

    /// The REST root. GitHub Enterprise Server serves it under `/api/v3` on
    /// its own host rather than on an `api.` subdomain.
    fn rest_base(&self) -> String {
        if let Some(base) = test_api_base() {
            return base;
        }
        if same_host(&self.host, GITHUB_COM) {
            "https://api.github.com".to_string()
        } else {
            format!("https://{}/api/v3", self.host)
        }
    }

    fn graphql_url(&self) -> String {
        if let Some(base) = test_api_base() {
            return format!("{base}/graphql");
        }
        if same_host(&self.host, GITHUB_COM) {
            "https://api.github.com/graphql".to_string()
        } else {
            format!("https://{}/api/graphql", self.host)
        }
    }

    /// The token for this host and owner, or `None` when neither the
    /// environment, a stored token nor `gh` has one. Callers then use their
    /// `gh` fallback.
    pub fn token(&self) -> Option<&'static str> {
        token::resolved(&self.host, self.owner.as_deref())
            .0
            .as_deref()
    }

    /// Where [`Api::token`] came from, from the same resolution it reads.
    pub fn token_source(&self) -> TokenSource {
        token::resolved(&self.host, self.owner.as_deref()).1
    }

    /// Whether both send one token, which two owners can share.
    pub fn same_token(&self, other: &Api) -> bool {
        same_host(&self.host, &other.host) && self.token() == other.token()
    }

    /// How to give devkit a token for this host.
    pub fn token_hint(&self) -> String {
        let [a, b] = token_vars(&self.host);
        format!(
            "set {a}/{b}, run `devkit auth github --token -`, or run `gh auth login --hostname {}`",
            self.host
        )
    }

    fn require_token(&self) -> Result<&'static str> {
        self.token()
            .with_context(|| format!("no GitHub token for {} ({})", self.host, self.token_hint()))
    }

    /// POST a raw GraphQL query, returning the response envelope whole
    /// (`{ "data": ..., "errors": ... }`) with no error handling of its own,
    /// so the caller decides which errors it accepts.
    ///
    /// A non-2xx answer is a [`GraphqlStatus`] carrying the body, which
    /// [`graphql_refused`] reads to tell a refusal from a rate limit.
    pub fn graphql_value(&self, query: &str) -> Result<Value> {
        unless_off(|| {
            let token = self.require_token()?;
            let _span = devkit_timing::io_span("github graphql", "graphql").entered();
            let source = self.token_source();
            let resp = client()
                .post(self.graphql_url())
                .header("Authorization", format!("Bearer {token}"))
                .header("User-Agent", UA)
                .json(&serde_json::json!({ "query": query }))
                .send()
                .map_err(|e| source.blame(http::explain(e)))?;
            let status = resp.status();
            if !status.is_success() {
                let body = resp.text().unwrap_or_default().trim().to_string();
                return Err(source.blame(GraphqlStatus { status, body }.into()));
            }
            Ok(resp.json()?)
        })
    }

    /// POST a raw GraphQL query. The response envelope is returned whole
    /// (`{ "data": ... }`); a non-empty `errors` array is an error.
    pub fn graphql(&self, query: &str) -> Result<Value> {
        self.graphql_accepting(query, |_| false)
    }

    /// A GraphQL response whose every error is a `NOT_FOUND` is a successful
    /// partial answer: an aliased batch reports one missing id that way while
    /// returning real data for the rest. Any other error class still fails.
    pub fn graphql_partial(&self, query: &str) -> Result<Value> {
        self.graphql_accepting(query, accepts_partial)
    }

    /// [`Api::graphql`] for a caller that can use an answer with errors:
    /// `accepts` sees the envelope of one that lists any, and says whether it
    /// is usable. The envelope is returned with its errors.
    pub fn graphql_accepting(
        &self,
        query: &str,
        accepts: impl Fn(&Value) -> bool,
    ) -> Result<Value> {
        let v = self.graphql_value(query)?;
        let has_errors = v
            .get("errors")
            .and_then(|e| e.as_array())
            .is_some_and(|errors| !errors.is_empty());
        if !has_errors || accepts(&v) {
            return Ok(v);
        }
        Err(graphql_failure(
            &v["errors"][0],
            "GitHub GraphQL error",
            self.token_source(),
        ))
    }

    /// Send `query` through `with_token` (one of the `graphql*` methods,
    /// whose acceptance rule applies) when this host has a token, else
    /// through [`Api::gh_graphql`], since `gh` may still reach the host.
    pub fn graphql_or_gh(
        &self,
        query: &str,
        with_token: impl FnOnce(&Api, &str) -> Result<Value>,
    ) -> Result<Value> {
        match self.token() {
            Some(_) => with_token(self, query),
            None => self.gh_graphql(query),
        }
    }

    /// Run `gh <args...>` for this host and owner, with the stored token in the
    /// variable `gh` reads when devkit would send one. Without one `gh` keeps
    /// its own environment.
    pub fn gh(&self, args: &[&str], cwd: Option<&str>) -> Result<String> {
        match token::gh_env(&self.host, self.owner.as_deref()) {
            None => crate::cmd::capture("gh", args, cwd),
            Some(var) => crate::cmd::capture_env("gh", args, cwd, &[var])
                .map_err(|e| self.token_source().blame(e)),
        }
    }

    /// Send `query` with `gh api graphql --hostname <host>`, returning what
    /// `gh` prints.
    pub fn gh_graphql(&self, query: &str) -> Result<Value> {
        unless_off(|| {
            crate::cmd::parse_gh_json(&self.gh(
                &[
                    "api",
                    "graphql",
                    "--hostname",
                    self.host(),
                    "-f",
                    &format!("query={query}"),
                ],
                Some("."),
            )?)
        })
    }

    /// [`Api::graphql_accepting`] through `gh`, which exits 1 on an answer that
    /// lists errors but still prints it. An answer `accepts` turns down fails
    /// as [`Api::gh_graphql`] does.
    pub fn gh_graphql_accepting(
        &self,
        query: &str,
        accepts: impl Fn(&Value) -> bool,
    ) -> Result<Value> {
        self.gh_graphql(query).or_else(|e| {
            let printed = crate::cmd::failed_stdout(&e)
                .and_then(|out| serde_json::from_str::<Value>(out).ok());
            match printed {
                Some(v) if accepts(&v) => Ok(v),
                _ => Err(e),
            }
        })
    }

    fn rest_direct(
        &self,
        method: Method,
        path: &str,
        body: Option<&Value>,
    ) -> Result<Option<Value>> {
        let token = self.require_token()?;
        self.rest_with(Some(token), method, path, body)
            .map_err(|e| self.token_source().blame(e))
    }

    fn rest_with(
        &self,
        token: Option<&str>,
        method: Method,
        path: &str,
        body: Option<&Value>,
    ) -> Result<Option<Value>> {
        let _span = devkit_timing::io_span("github REST", path).entered();
        let mut req = client()
            .request(method, format!("{}{path}", self.rest_base()))
            .header("User-Agent", UA)
            .header("Accept", "application/vnd.github+json");
        if let Some(token) = token {
            req = req.header("Authorization", format!("Bearer {token}"));
        }
        if let Some(body) = body {
            req = req.json(body);
        }
        let resp = req.send().map_err(http::explain)?;
        let Some(e) = resp.error_for_status_ref().err() else {
            return Ok(Some(json_or_null(&resp.text()?)?));
        };
        if resp.status() == StatusCode::NOT_FOUND {
            return Ok(None);
        }
        let e = http::explain(e);
        Err(match resp.text().ok().and_then(|body| refusal(&body)) {
            Some(said) => e.context(said),
            None => e,
        })
    }

    /// A REST call to `path` (rooted, such as `/repos/o/r/pulls`), with `body`
    /// as its JSON payload. `Ok(None)` is a 404.
    ///
    /// Direct when this host has a token, else through `gh api`, which may be
    /// authenticated where devkit is not. A GET the direct call cannot make is
    /// retried through `gh`; a write is not, since it may have landed.
    pub fn rest(&self, method: Method, path: &str, body: Option<&Value>) -> Result<Option<Value>> {
        if self.token().is_none() {
            return self.gh_rest(&method, path, body);
        }
        match self.rest_direct(method.clone(), path, body) {
            Err(e) if method == Method::GET => self
                .gh_rest(&method, path, body)
                .map_err(|gh| anyhow::anyhow!("{e:#}; gh: {gh:#}")),
            other => other,
        }
    }

    /// A REST write to a pull request: its create, an edit, or a reviewer
    /// request. The write goes through `gh api` whatever token devkit holds,
    /// so a `gh` wrapper on `PATH` sees each PR write. When devkit holds a
    /// token and finds no `gh` to run, the write goes direct as
    /// [`Api::rest`] does. Without a token, a missing `gh` is an error.
    pub fn pr_write(
        &self,
        method: Method,
        path: &str,
        body: Option<&Value>,
    ) -> Result<Option<Value>> {
        match self.gh_rest(&method, path, body) {
            Err(e) if self.token().is_some() && program_missing(&e) => {
                self.rest_direct(method, path, body)
            }
            other => other,
        }
    }

    /// [`Api::rest`] through `gh api --hostname <host>`.
    fn gh_rest(&self, method: &Method, path: &str, body: Option<&Value>) -> Result<Option<Value>> {
        let mut args: Vec<String> = [
            "api",
            "--hostname",
            self.host(),
            "--method",
            method.as_str(),
            path.trim_start_matches('/'),
        ]
        .map(String::from)
        .into();
        args.extend(gh_fields(body)?);
        let refs: Vec<&str> = args.iter().map(String::as_str).collect();
        match self.gh(&refs, None) {
            Ok(out) => Ok(Some(json_or_null(&out)?)),
            Err(e) if crate::cmd::failed_stderr(&e).is_some_and(|s| s.contains("(HTTP 404)")) => {
                Ok(None)
            }
            Err(e) => Err(e),
        }
    }

    /// GET `path` under the REST root, erroring on 404.
    pub fn rest_get(&self, path: &str) -> Result<Value> {
        self.rest_direct(Method::GET, path, None)?
            .context("GitHub returned 404")
    }
}

/// Whether `e`, from a REST write, proves that the write did not land: GitHub
/// answered with a client error, or no program ran to send it. Any other
/// failure may have come after GitHub took the write.
pub fn refused(e: &anyhow::Error) -> bool {
    let status = http::status(e).or_else(|| crate::cmd::failed_stderr(e).and_then(gh_status));
    match status {
        Some(status) => status.is_client_error() && status != StatusCode::REQUEST_TIMEOUT,
        None => program_missing(e),
    }
}

/// Whether `e` is a spawn that found no program to run, so nothing was sent.
fn program_missing(e: &anyhow::Error) -> bool {
    e.chain().any(|cause| {
        cause
            .downcast_ref::<std::io::Error>()
            .is_some_and(|io| io.kind() == std::io::ErrorKind::NotFound)
    })
}

/// `[github] no_graphql` from the resolved config, which
/// `DEVKIT_NO_GRAPHQL` overrides.
static NO_GRAPHQL: AtomicBool = AtomicBool::new(false);

/// Record `[github] no_graphql`. Called beside the config load, as
/// [`crate::pool::configure`] is.
pub fn configure(no_graphql: bool) {
    NO_GRAPHQL.store(no_graphql, Ordering::Relaxed);
}

/// Whether GraphQL is switched off: `DEVKIT_NO_GRAPHQL` when it parses as a
/// boolean, else `[github] no_graphql`.
pub fn graphql_off() -> bool {
    crate::harness::parse_env_override(std::env::var("DEVKIT_NO_GRAPHQL").ok().as_deref())
        .unwrap_or_else(|| NO_GRAPHQL.load(Ordering::Relaxed))
}

/// A GraphQL call devkit did not send because GraphQL is switched off.
/// [`graphql_refused`] counts it as a refusal, so a read with a REST path
/// takes it.
#[derive(Debug)]
pub struct GraphqlOff;

impl fmt::Display for GraphqlOff {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(
            "GitHub GraphQL is switched off (DEVKIT_NO_GRAPHQL or `[github] no_graphql`) and this \
             read has no REST path",
        )
    }
}

impl std::error::Error for GraphqlOff {}

/// `send`, a call that uses GraphQL (directly or inside a `gh` verb), unless
/// GraphQL is switched off; then [`GraphqlOff`], with nothing sent.
pub fn unless_off<T>(send: impl FnOnce() -> Result<T>) -> Result<T> {
    if graphql_off() {
        return Err(GraphqlOff.into());
    }
    send()
}

/// A direct GraphQL call GitHub answered with a non-2xx status.
#[derive(Debug)]
pub struct GraphqlStatus {
    pub status: StatusCode,
    pub body: String,
}

impl fmt::Display for GraphqlStatus {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(
            f,
            "GitHub GraphQL answered HTTP {}: {}",
            self.status, self.body
        )
    }
}

impl std::error::Error for GraphqlStatus {}

/// A GraphQL call failed because GitHub refused GraphQL outright (HTTP 403),
/// as the Claude Code cloud proxy does, rather than over anything in the
/// request, or devkit did not send it because GraphQL is switched off: the
/// GraphQL endpoint's own status for a direct call, `gh`'s stderr for one
/// through `gh`.
///
/// A 403 carrying GitHub's rate-limit message is not a refusal: falling back
/// to one REST read per item would only spend more of the limit.
pub fn graphql_refused(e: &anyhow::Error) -> bool {
    if e.downcast_ref::<GraphqlOff>().is_some() {
        return true;
    }
    if let Some(answer) = e.downcast_ref::<GraphqlStatus>() {
        return answer.status == StatusCode::FORBIDDEN && !rate_limited(&answer.body);
    }
    crate::cmd::failed_stderr(e).is_some_and(|stderr| {
        let stderr = stderr.to_lowercase();
        stderr.contains("graphql") && stderr.contains("403") && !rate_limited(&stderr)
    })
}

/// Whether `text` is GitHub's message for its primary or secondary rate limit.
fn rate_limited(text: &str) -> bool {
    let text = text.to_lowercase();
    text.contains("rate limit exceeded") || text.contains("secondary rate limit")
}

/// `read` applied to every item on devkit's worker pool, in item order: the
/// per-item REST reads a batched GraphQL read falls back to.
pub fn each<T: Sync, R: Send>(items: &[T], read: impl Fn(&T) -> R + Sync) -> Vec<R> {
    use rayon::prelude::*;
    crate::pool::install(|| items.par_iter().map(&read).collect())
}

/// Debug builds only: `DEVKIT_TEST_GITHUB_API` replaces every host's API root,
/// REST and GraphQL alike, so a test can serve the direct calls from loopback.
fn test_api_base() -> Option<String> {
    #[cfg(debug_assertions)]
    if let Ok(base) = std::env::var("DEVKIT_TEST_GITHUB_API")
        && !base.trim().is_empty()
    {
        return Some(base.trim().trim_end_matches('/').to_string());
    }
    None
}

/// A response body as JSON, an empty one (a 204) as `null`.
fn json_or_null(text: &str) -> Result<Value> {
    if text.trim().is_empty() {
        return Ok(Value::Null);
    }
    serde_json::from_str(text).context("parsing a GitHub response")
}

/// The status `gh api` names in its stderr, as in `gh: Not Found (HTTP 404)`.
fn gh_status(stderr: &str) -> Option<StatusCode> {
    let (_, rest) = stderr.rsplit_once("(HTTP ")?;
    rest.split_once(')')?.0.parse().ok()
}

/// GitHub's own words in an error response: its message, and each problem it
/// lists.
fn refusal(body: &str) -> Option<String> {
    let v: Value = serde_json::from_str(body).ok()?;
    let mut said = format!("GitHub answered `{}`", v["message"].as_str()?);
    let problems: Vec<String> = v["errors"]
        .as_array()
        .into_iter()
        .flatten()
        .filter_map(|e| match (e["message"].as_str(), e["field"].as_str()) {
            (Some(message), _) => Some(message.to_string()),
            (None, Some(field)) => Some(format!(
                "{field} {}",
                e["code"].as_str().unwrap_or("refused")
            )),
            (None, None) => e.as_str().map(String::from),
        })
        .collect();
    if !problems.is_empty() {
        said.push_str(&format!(": {}", problems.join("; ")));
    }
    Some(said)
}

/// A JSON object payload as `gh api` field flags: `-f` sends a string as
/// given, `-F` a boolean, a number or a null as typed (`gh api` reads the
/// literal `null` as JSON null), and `key[]` one array element. An object or a
/// non-string array item is an error rather than a field silently left out.
fn gh_fields(body: Option<&Value>) -> Result<Vec<String>> {
    let mut out = Vec::new();
    for (key, value) in body.and_then(Value::as_object).into_iter().flatten() {
        match value {
            Value::String(s) => out.extend(["-f".to_string(), format!("{key}={s}")]),
            Value::Bool(_) | Value::Number(_) | Value::Null => {
                out.extend(["-F".to_string(), format!("{key}={value}")])
            }
            Value::Array(items) => {
                for item in items {
                    let Some(item) = item.as_str() else {
                        anyhow::bail!("`gh api` cannot send {key}[] item {item}");
                    };
                    out.extend(["-f".to_string(), format!("{key}[]={item}")]);
                }
            }
            Value::Object(_) => {
                anyhow::bail!("`gh api` cannot send {key} = {value}")
            }
        }
    }
    Ok(out)
}

/// The error for one entry of a GraphQL response's `errors`: `what`, then
/// GitHub's message, naming the stored token when GitHub denied it.
pub fn graphql_failure(error: &Value, what: &str, source: TokenSource) -> anyhow::Error {
    let message = error["message"].as_str().unwrap_or("unknown error");
    let err = anyhow::anyhow!("{what}: {message}");
    if matches!(
        error["type"].as_str(),
        Some("FORBIDDEN" | "INSUFFICIENT_SCOPES")
    ) {
        source.named(err)
    } else {
        source.blame(err)
    }
}

/// The login `token` belongs to on `host`, as GitHub answers for it. No other
/// token is sent, and `gh` is not asked.
pub fn validate(host: &str, token: &str) -> Result<String> {
    let user = Api::new(host)
        .rest_with(Some(token), Method::GET, "/user", None)?
        .context("GitHub returned 404 for /user")?;
    let login = user["login"]
        .as_str()
        .context("GitHub's /user response has no login")?;
    Ok(login.to_string())
}

/// What kind of account owns repositories and projects.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum OwnerKind {
    User,
    Organization,
}

/// Whether `owner` on `host` is a user or an organization. GitHub answers
/// this without a token on a public host, so a missing or refused token does
/// not stop the read.
pub fn owner_kind(host: &str, owner: &str) -> Result<OwnerKind> {
    let api = Api::for_owner(host, owner);
    let path = format!("/users/{}", encode(owner));
    let with_token = match api.token() {
        Some(token) => api
            .rest_with(Some(token), Method::GET, &path, None)
            .ok()
            .flatten(),
        None => None,
    };
    let account = match with_token {
        Some(account) => account,
        None => api
            .rest_with(None, Method::GET, &path, None)?
            .with_context(|| format!("GitHub has no account {owner}"))?,
    };
    match account["type"].as_str() {
        Some("User") => Ok(OwnerKind::User),
        Some("Organization") => Ok(OwnerKind::Organization),
        other => anyhow::bail!("GitHub reports the type of {owner} as {other:?}"),
    }
}

/// The positions of `apis` grouped by the token each sends, in first-seen
/// order, so no request carries a token stored for another owner's repository.
pub fn by_token(apis: impl IntoIterator<Item = Api>) -> Vec<(Api, Vec<usize>)> {
    let mut groups: Vec<(Api, Vec<usize>)> = Vec::new();
    for (i, api) in apis.into_iter().enumerate() {
        match groups.iter_mut().find(|(group, _)| group.same_token(&api)) {
            Some((_, positions)) => positions.push(i),
            None => groups.push((api, vec![i])),
        }
    }
    groups
}

/// Whether a GraphQL response envelope is a usable answer: no errors at all,
/// or every error is a `NOT_FOUND` alongside real `data`. An aliased batch
/// reports one missing id this way while returning real data for the rest; an
/// error with no `type`, a mix of `NOT_FOUND` and another error class, or
/// `NOT_FOUND` with `data` absent or null, is still a hard failure.
fn accepts_partial(v: &Value) -> bool {
    match v.get("errors").and_then(|e| e.as_array()) {
        None => true,
        Some(errors) if errors.is_empty() => true,
        Some(errors) => {
            let all_not_found = errors
                .iter()
                .all(|e| e.get("type").and_then(|t| t.as_str()) == Some("NOT_FOUND"));
            all_not_found && v.get("data").is_some_and(|d| !d.is_null())
        }
    }
}

#[cfg(test)]
mod tests {
    use serde_json::json;

    use super::*;

    #[test]
    fn accepts_partial_admits_an_errors_free_response() {
        assert!(accepts_partial(&json!({ "data": { "a": 1 } })));
    }

    #[test]
    fn accepts_partial_admits_an_all_not_found_response_with_data() {
        assert!(accepts_partial(&json!({
            "data": { "repository": { "i0": { "state": "CLOSED" }, "i1": null } },
            "errors": [{ "type": "NOT_FOUND", "path": ["repository", "i1"] }]
        })));
    }

    #[test]
    fn accepts_partial_rejects_a_mix_of_not_found_and_another_error() {
        assert!(!accepts_partial(&json!({
            "data": { "a": 1 },
            "errors": [
                { "type": "NOT_FOUND", "path": ["repository", "i1"] },
                { "type": "FORBIDDEN", "path": ["repository", "i0"] }
            ]
        })));
    }

    #[test]
    fn accepts_partial_rejects_an_error_with_no_type() {
        assert!(!accepts_partial(&json!({
            "data": { "a": 1 },
            "errors": [{ "message": "something went wrong" }]
        })));
    }

    #[test]
    fn accepts_partial_rejects_all_not_found_with_null_data() {
        assert!(!accepts_partial(&json!({
            "data": null,
            "errors": [{ "type": "NOT_FOUND", "path": ["repository"] }]
        })));
    }

    #[test]
    fn gh_fields_type_each_value_the_way_gh_api_reads_it() {
        let body = json!({
            "title": "fix: a=b",
            "draft": false,
            "milestone": null,
            "reviewers": ["al", "bo"]
        });
        let got = gh_fields(Some(&body)).unwrap().join(" ");
        for want in [
            "-f title=fix: a=b",
            "-F draft=false",
            "-F milestone=null",
            "-f reviewers[]=al -f reviewers[]=bo",
        ] {
            assert!(got.contains(want), "{want} missing: {got}");
        }
    }

    #[test]
    fn gh_fields_refuse_a_value_gh_api_cannot_carry() {
        for body in [
            json!({ "nested": { "a": 1 } }),
            json!({ "reviewers": ["al", 7] }),
        ] {
            assert!(gh_fields(Some(&body)).is_err(), "{body}");
        }
    }

    #[test]
    fn refusal_names_github_message_and_each_problem() {
        let body =
            r#"{"message":"Validation Failed","errors":[{"field":"assignees","code":"invalid"}]}"#;
        assert_eq!(
            refusal(body).as_deref(),
            Some("GitHub answered `Validation Failed`: assignees invalid")
        );
        assert_eq!(refusal("<html>bad gateway</html>"), None);
    }

    #[test]
    fn gh_status_reads_the_http_code_gh_prints() {
        assert_eq!(
            gh_status("gh: Validation Failed (HTTP 422)"),
            Some(StatusCode::UNPROCESSABLE_ENTITY)
        );
        assert_eq!(gh_status("net/http: timeout"), None);
    }

    #[test]
    fn refused_only_for_a_write_that_did_not_land() {
        assert!(!refused(&anyhow::anyhow!("net/http: timeout")));
        assert!(refused(&anyhow::Error::from(std::io::Error::from(
            std::io::ErrorKind::NotFound
        ))));
    }

    /// GitHub Enterprise Server serves both APIs from its own host, and its
    /// token comes from the enterprise variables `gh` reads for it, so a
    /// github.com token is never sent to it.
    #[test]
    fn an_enterprise_host_has_its_own_endpoints_and_token_variables() {
        let ghe = Api::new("ghe.acme.test");
        assert_eq!(ghe.rest_base(), "https://ghe.acme.test/api/v3");
        assert_eq!(ghe.graphql_url(), "https://ghe.acme.test/api/graphql");
        assert_eq!(token_vars("ghe.acme.test"), [
            "GH_ENTERPRISE_TOKEN",
            "GITHUB_ENTERPRISE_TOKEN"
        ]);

        let dotcom = Api::new("github.com");
        assert_eq!(dotcom.rest_base(), "https://api.github.com");
        assert_eq!(dotcom.graphql_url(), "https://api.github.com/graphql");
        assert_eq!(token_vars("www.github.com"), ["GH_TOKEN", "GITHUB_TOKEN"]);
    }
}
