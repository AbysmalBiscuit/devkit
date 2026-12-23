//! The GitHub Issues adapter.
//!
//! Mirrors `linear.rs`'s split: every operation is a request builder (a
//! GraphQL `*_query` or a REST path), a `parse_*` function over the response,
//! and a networked wrapper. Only the wrappers touch the network, so each parser
//! tests against a recorded response and nothing here needs a token under test.

use std::collections::{BTreeMap, HashMap};

use anyhow::{Context, Result};

use super::{
    AssignedIssue, IssueDetails, IssueRef, PrRef, State, StateKind, Tracker, TrackerKind,
    github_issue_status::{self, IssueStatus, field_missing, unavailable},
    github_tickets::{GithubTickets, StatusPlace},
    tickets::SyncedTicket,
};
use crate::{
    forge::{Repo, locate_on, remote::same_host, rest::encode},
    github::{Api, Method, by_token, each, graphql_refused},
};

/// GitHub's `(state, stateReason)` pair, in devkit's vocabulary.
///
/// `OPEN` maps to `Started` rather than `Unstarted`. The pair alone gives no
/// signal separating a backlog issue from one in progress; the issue's own
/// status does, where a caller reads it.
pub fn map_state(state: &str, reason: Option<&str>) -> State {
    let (kind, name) = match (state, reason) {
        ("OPEN", _) => (StateKind::Started, "Open"),
        ("CLOSED", Some("NOT_PLANNED")) => (StateKind::Canceled, "Not planned"),
        ("CLOSED", Some("DUPLICATE")) => (StateKind::Canceled, "Duplicate"),
        ("CLOSED", _) => (StateKind::Completed, "Done"),
        _ => (StateKind::Unstarted, "Unknown"),
    };
    State {
        kind,
        name: name.into(),
        color: None,
    }
}

/// The state of `issue`, which GitHub reports as `state` and `reason`. Where
/// `place` is the issue itself, an open issue is in its own status, if it has
/// one.
fn issue_state(
    issue: &serde_json::Value,
    state: &str,
    reason: Option<&str>,
    place: Option<&StatusPlace>,
) -> State {
    let own = match place {
        Some(StatusPlace::Issue { .. }) if state == "OPEN" => github_issue_status::read(issue),
        _ => None,
    };
    own.map_or_else(|| map_state(state, reason), IssueStatus::into_open_state)
}

/// The state of a GraphQL issue node.
fn graphql_state(v: &serde_json::Value, place: Option<&StatusPlace>) -> State {
    issue_state(
        v,
        v["state"].as_str().unwrap_or(""),
        v["stateReason"].as_str(),
        place,
    )
}

/// The status field a query asks for, given where statuses are read.
fn status_fields(place: Option<&StatusPlace>) -> &'static str {
    match place {
        Some(StatusPlace::Issue { .. }) => github_issue_status::FIELDS,
        Some(StatusPlace::Project(_) | StatusPlace::NoProject) | None => "",
    }
}

// --- one issue over REST ----------------------------------------------------

/// A REST issue's `state` and `state_reason`, which REST spells in lower case.
fn rest_state(v: &serde_json::Value, place: Option<&StatusPlace>) -> State {
    let state = v["state"].as_str().unwrap_or("").to_uppercase();
    let reason = v["state_reason"].as_str().map(str::to_uppercase);
    issue_state(v, &state, reason.as_deref(), place)
}

/// The details from a `GET /repos/{slug}/issues/{n}` body. `None` for a pull
/// request, which REST serves from the issues endpoint too, or a body with no
/// title. REST returns every assignee and label, so neither list is cut.
pub fn parse_rest_issue(v: &serde_json::Value, id: &str) -> Option<IssueDetails> {
    if v.get("pull_request").is_some() {
        return None;
    }
    let names = |list: &str, key: &str| -> Vec<String> {
        v[list]
            .as_array()
            .into_iter()
            .flatten()
            .filter_map(|n| n[key].as_str().map(String::from))
            .collect()
    };
    Some(IssueDetails {
        id: id.to_string(),
        title: v["title"].as_str()?.to_string(),
        url: v["html_url"].as_str().unwrap_or("").to_string(),
        description: v["body"].as_str().unwrap_or("").to_string(),
        state: rest_state(v, None).name,
        assignee: names("assignees", "login").join(", "),
        priority: String::new(),
        estimate: String::new(),
        labels: names("labels", "name"),
        parent: String::new(),
        project: String::new(),
    })
}

pub(super) fn issue_path(slug: &str, number: u64) -> String {
    format!("/repos/{slug}/issues/{number}")
}

// --- batched states ---------------------------------------------------------

/// The alias of each issue number in a batched `issue(number: ...)` query, from
/// alias `i{k}` to id. Ids that do not parse as a plain issue number are
/// dropped: every alias rides in one request, so one malformed alias would
/// cost the states of all the others.
pub fn state_aliases(ids: &[String]) -> BTreeMap<String, String> {
    ids.iter()
        .filter(|id| id.parse::<u64>().is_ok())
        .enumerate()
        .map(|(k, id)| (format!("i{k}"), id.clone()))
        .collect()
}

/// The batched GraphQL query that reads each aliased issue's state.
pub fn states_query(
    slug: &str,
    aliases: &BTreeMap<String, String>,
    place: Option<&StatusPlace>,
) -> String {
    let (owner, name) = slug.split_once('/').unwrap_or((slug, ""));
    let fields = status_fields(place);
    let parts: Vec<String> = aliases
        .iter()
        .filter_map(|(alias, id)| {
            let n: u64 = id.parse().ok()?;
            Some(format!(
                "{alias}: issue(number: {n}) {{ state stateReason {fields} }}"
            ))
        })
        .collect();
    format!(
        "query {{ repository(owner: {o}, name: {n}) {{ {parts} }} }}",
        o = serde_json::Value::from(owner),
        n = serde_json::Value::from(name),
        parts = parts.join(" "),
    )
}

/// From a `states_query` response: id -> state, keyed through `aliases`. An
/// alias with no `state` (a deleted issue behind a stale number) has no entry.
pub fn parse_states(
    resp: &serde_json::Value,
    aliases: &BTreeMap<String, String>,
    place: Option<&StatusPlace>,
) -> HashMap<String, State> {
    let mut out = HashMap::new();
    let Some(repo) = resp["data"]["repository"].as_object() else {
        return out;
    };
    for (alias, block) in repo {
        let (Some(id), Some(_)) = (aliases.get(alias), block["state"].as_str()) else {
            continue;
        };
        out.insert(id.clone(), graphql_state(block, place));
    }
    out
}

// --- the issue's linked pull request ----------------------------------------

/// One PR linked to an issue, with the repository it lives in.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct LinkedPr {
    pub number: u64,
    pub state: String,
    pub url: String,
    pub repo: String,
}

/// The outcome of choosing among an issue's linked PRs.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum LinkedChoice {
    None,
    One(PrRef),
    /// Candidates tied on state and spanning repositories, where numbers have
    /// no shared ordering.
    Ambiguous(Vec<PrRef>),
    /// The connection had more nodes than the window returned.
    Truncated,
}

/// `closedByPullRequestsReferences` answers directly, in one field.
///
/// `ConnectedEvent` never fires (it records a manual Development-sidebar link
/// nobody uses), and `willCloseTarget` goes false once the issue closes,
/// losing the PR for exactly the closed issues the finished verdict reads.
pub fn issue_pr_query(slug: &str, number: u64) -> String {
    let (owner, name) = slug.split_once('/').unwrap_or((slug, ""));
    format!(
        r#"query {{ repository(owner: {o}, name: {n}) {{ issue(number: {number}) {{
             closedByPullRequestsReferences(first: 10, includeClosedPrs: true,
                                            orderByState: true) {{
               pageInfo {{ hasNextPage }}
               nodes {{ number state url repository {{ nameWithOwner }} }}
             }} }} }} }}"#,
        o = serde_json::Value::from(owner),
        n = serde_json::Value::from(name),
    )
}

/// State first — merged, then open, then closed — and within the top state
/// group by number, highest first.
fn state_rank(s: &str) -> u8 {
    match s {
        "MERGED" => 3,
        "OPEN" => 2,
        "CLOSED" => 1,
        _ => 0,
    }
}

/// Choose among an issue's linked PRs.
pub fn rank_linked(prs: &[LinkedPr]) -> LinkedChoice {
    let Some(top) = prs.iter().map(|p| state_rank(&p.state)).max() else {
        return LinkedChoice::None;
    };
    let group: Vec<&LinkedPr> = prs.iter().filter(|p| state_rank(&p.state) == top).collect();
    let spans_repos = group.iter().any(|p| p.repo != group[0].repo);
    if group.len() > 1 && spans_repos {
        return LinkedChoice::Ambiguous(
            group
                .iter()
                .map(|p| PrRef {
                    url: p.url.clone(),
                    number: p.number,
                })
                .collect(),
        );
    }
    let winner = group
        .into_iter()
        .max_by_key(|p| p.number)
        .expect("group is non-empty");
    LinkedChoice::One(PrRef {
        url: winner.url.clone(),
        number: winner.number,
    })
}

/// Parse and rank in one step. A truncated connection refuses.
pub fn parse_issue_pr(resp: &serde_json::Value) -> LinkedChoice {
    let conn = &resp["data"]["repository"]["issue"]["closedByPullRequestsReferences"];
    if conn["pageInfo"]["hasNextPage"].as_bool().unwrap_or(false) {
        return LinkedChoice::Truncated;
    }
    let prs: Vec<LinkedPr> = conn["nodes"]
        .as_array()
        .into_iter()
        .flatten()
        .filter_map(|n| {
            Some(LinkedPr {
                number: n["number"].as_u64()?,
                state: n["state"].as_str()?.to_string(),
                url: n["url"].as_str()?.to_string(),
                repo: n["repository"]["nameWithOwner"].as_str()?.to_string(),
            })
        })
        .collect();
    rank_linked(&prs)
}

// --- an issue's closing PRs over REST ----------------------------------------

/// The words GitHub reads as closing the issue a PR body names after them.
const CLOSING_KEYWORDS: [&str; 9] = [
    "close", "closes", "closed", "fix", "fixes", "fixed", "resolve", "resolves", "resolved",
];

/// Whether a PR in `pr_repo` whose body is `body` closes issue `number` of
/// `slug` on `host`: a closing keyword, then `#n` (in the PR's own
/// repository), `owner/repo#n`, or the issue's URL.
pub fn closes(body: &str, pr_repo: &str, slug: &str, host: &str, number: u64) -> bool {
    let words: Vec<&str> = body.split_whitespace().collect();
    words.windows(2).any(|pair| {
        let keyword = pair[0]
            .trim_matches(|c: char| !c.is_ascii_alphanumeric())
            .to_ascii_lowercase();
        if !CLOSING_KEYWORDS.contains(&keyword.as_str()) {
            return false;
        }
        let reference = pair[1].trim_end_matches(|c: char| ".,;:!?)".contains(c));
        let named = match reference.split_once('#') {
            Some(("", n)) => Some((pr_repo.to_string(), n)),
            Some((repo, n)) if repo.contains('/') => Some((repo.to_string(), n)),
            _ => None,
        };
        let target = match named {
            Some((repo, n)) => n.parse().ok().map(|n| (repo, n)),
            None => parse_issue_url(reference, host),
        };
        target.is_some_and(|(repo, n)| n == number && repo.eq_ignore_ascii_case(slug))
    })
}

/// The PRs an issue's REST timeline links to it: each `cross-referenced` PR
/// whose body closes issue `number` of `slug`. A `connected` event names no
/// PR, so a PR linked only through the Development sidebar is not found.
pub fn parse_closing_prs(
    events: &[serde_json::Value],
    slug: &str,
    host: &str,
    number: u64,
) -> Vec<LinkedPr> {
    events
        .iter()
        .filter_map(|e| {
            if e["event"].as_str()? != "cross-referenced" {
                return None;
            }
            let source = &e["source"]["issue"];
            let pr = source.get("pull_request")?;
            let repo = source["repository"]["full_name"].as_str()?;
            if !closes(
                source["body"].as_str().unwrap_or(""),
                repo,
                slug,
                host,
                number,
            ) {
                return None;
            }
            let state = if pr["merged_at"].is_string() {
                "MERGED".to_string()
            } else {
                source["state"].as_str()?.to_uppercase()
            };
            Some(LinkedPr {
                number: source["number"].as_u64()?,
                state,
                url: source["html_url"].as_str()?.to_string(),
                repo: repo.to_string(),
            })
        })
        .collect()
}

/// Every event on issue `number`'s REST timeline, page by page.
fn timeline_events(api: &Api, slug: &str, number: u64) -> Result<Vec<serde_json::Value>> {
    rest_pages(api, &format!("/repos/{slug}/issues/{number}/timeline"))
}

/// Every item of the REST list at `path`, fetched a full page at a time until
/// a short page ends it.
pub(super) fn rest_pages(api: &Api, path: &str) -> Result<Vec<serde_json::Value>> {
    const PER_PAGE: usize = 100;
    let sep = if path.contains('?') { '&' } else { '?' };
    let mut out = Vec::new();
    for page in 1.. {
        let url = format!("{path}{sep}per_page={PER_PAGE}&page={page}");
        let items = api
            .rest(Method::GET, &url, None)?
            .with_context(|| format!("GitHub returned 404 for {url}"))?;
        let items = items
            .as_array()
            .with_context(|| format!("{url} is not a list"))?;
        out.extend(items.iter().cloned());
        if items.len() < PER_PAGE {
            break;
        }
    }
    Ok(out)
}

// --- assigned issues, with their state-transition history ------------------

/// GraphQL for one page of issues assigned to `login`, with each issue's
/// closed/reopened history nested in the same round trip — so walking pages
/// of issues stays one paginated round trip per page.
///
/// `filterBy.assignee` takes a concrete login: GitHub's `@me` shorthand exists
/// only in `search`, not in `Repository.issues`, so the caller resolves the
/// viewer's own login first rather than passing the repository owner.
pub fn assigned_query(
    slug: &str,
    login: &str,
    after: Option<&str>,
    place: Option<&StatusPlace>,
) -> String {
    let (owner, name) = slug.split_once('/').unwrap_or((slug, ""));
    let cursor = after
        .map(|c| format!(", after: {}", serde_json::Value::from(c)))
        .unwrap_or_default();
    format!(
        r#"query {{ repository(owner: {o}, name: {n}) {{
             issues(first: 20{cursor}, filterBy: {{ assignee: {login} }}) {{
               pageInfo {{ hasNextPage endCursor }}
               nodes {{ number createdAt state stateReason {fields}
                 timelineItems(first: 50, itemTypes: [CLOSED_EVENT, REOPENED_EVENT]) {{
                   pageInfo {{ hasNextPage endCursor }}
                   nodes {{ __typename
                            ... on ClosedEvent {{ createdAt stateReason }}
                            ... on ReopenedEvent {{ createdAt }} }}
                 }} }} }} }} }}"#,
        o = serde_json::Value::from(owner),
        n = serde_json::Value::from(name),
        login = serde_json::Value::from(login),
        fields = status_fields(place),
    )
}

/// A `(when, from, to)` state transition parsed from one timeline event.
type Transition = (String, Option<State>, Option<State>);

/// A close (with its GraphQL-spelled reason) or a reopen at `when`.
fn transition(when: &str, closed: bool, reason: Option<&str>) -> Transition {
    let (from, to) = if closed {
        (map_state("OPEN", None), map_state("CLOSED", reason))
    } else {
        (map_state("CLOSED", None), map_state("OPEN", None))
    };
    (when.to_string(), Some(from), Some(to))
}

/// One `timelineItems.nodes[]` entry as a `(when, from, to)` transition, or
/// `None` for an event type outside the two requested.
fn parse_timeline_transition(n: &serde_json::Value) -> Option<Transition> {
    let created_at = n["createdAt"].as_str()?;
    match n["__typename"].as_str()? {
        "ClosedEvent" => Some(transition(created_at, true, n["stateReason"].as_str())),
        "ReopenedEvent" => Some(transition(created_at, false, None)),
        _ => None,
    }
}

/// One REST issue event as a `(when, from, to)` transition, or `None` for an
/// event other than a close or a reopen.
fn parse_rest_transition(e: &serde_json::Value) -> Option<Transition> {
    let created_at = e["created_at"].as_str()?;
    match e["event"].as_str()? {
        "closed" => {
            let reason = e["state_reason"].as_str().map(str::to_uppercase);
            Some(transition(created_at, true, reason.as_deref()))
        }
        "reopened" => Some(transition(created_at, false, None)),
        _ => None,
    }
}

/// Every issue in `slug` assigned to `login`, with its history, over REST:
/// the assigned list, then one events read per issue on the worker pool.
fn rest_assigned(
    api: &Api,
    slug: &str,
    login: &str,
    place: Option<&StatusPlace>,
    on_page: &mut dyn FnMut(usize),
) -> Result<Vec<AssignedIssue>> {
    let listed = rest_pages(
        api,
        &format!("/repos/{slug}/issues?assignee={}&state=all", encode(login)),
    )?;
    let issues: Vec<(u64, &serde_json::Value)> = listed
        .iter()
        .filter(|v| v.get("pull_request").is_none())
        .filter_map(|v| Some((v["number"].as_u64()?, v)))
        .collect();
    on_page(issues.len());
    if rest_lacks_status(issues.iter().map(|(_, v)| *v)) {
        report_unavailable(slug, place);
    }
    let events = each(&issues, |(n, _)| {
        rest_pages(api, &format!("/repos/{slug}/issues/{n}/events"))
    });
    issues
        .iter()
        .zip(events)
        .map(|((n, v), events)| {
            let mut issue = AssignedIssue {
                identifier: n.to_string(),
                created_at: v["created_at"].as_str().unwrap_or("").to_string(),
                state: rest_state(v, place),
                history: events?.iter().filter_map(parse_rest_transition).collect(),
            };
            carry_current(&mut issue);
            Ok(issue)
        })
        .collect()
}

/// One page of [`assigned_query`], plus which issues' nested timeline was
/// truncated. A connection nested inside a paginated one does not paginate
/// with its parent, so a truncated inner list is reported as `(issue number,
/// cursor)` rather than silently dropped — the caller fetches the rest with a
/// follow-up per-issue query.
pub fn parse_assigned(
    resp: &serde_json::Value,
    place: Option<&StatusPlace>,
) -> (Vec<AssignedIssue>, Vec<(String, String)>) {
    let mut issues = Vec::new();
    let mut more = Vec::new();
    for n in resp["data"]["repository"]["issues"]["nodes"]
        .as_array()
        .into_iter()
        .flatten()
    {
        let Some(number) = n["number"].as_u64() else {
            continue;
        };
        let id = number.to_string();
        let timeline = &n["timelineItems"];
        let history: Vec<_> = timeline["nodes"]
            .as_array()
            .into_iter()
            .flatten()
            .filter_map(parse_timeline_transition)
            .collect();
        if timeline["pageInfo"]["hasNextPage"]
            .as_bool()
            .unwrap_or(false)
            && let Some(cursor) = timeline["pageInfo"]["endCursor"].as_str()
        {
            more.push((id.clone(), cursor.to_string()));
        }
        issues.push(AssignedIssue {
            identifier: id,
            created_at: n["createdAt"].as_str().unwrap_or("").to_string(),
            state: graphql_state(n, place),
            history,
        });
    }
    (issues, more)
}

/// End an open issue's history in its current state. GitHub's reopen event
/// names no status, so the last reopen would otherwise leave the issue at
/// `Open` whatever status it is in.
fn carry_current(issue: &mut AssignedIssue) {
    if !issue.state.kind.is_open() {
        return;
    }
    let Some((_, _, to)) = issue.history.iter_mut().max_by(|a, b| a.0.cmp(&b.0)) else {
        return;
    };
    if let Some(to) = to
        && to.kind.is_open()
    {
        *to = issue.state.clone();
    }
}

/// One page of a single issue's remaining `timelineItems`, continuing past a
/// cursor an outer [`assigned_query`] page could not fit.
fn timeline_page_query(slug: &str, number: u64, after: &str) -> String {
    let (owner, name) = slug.split_once('/').unwrap_or((slug, ""));
    format!(
        r#"query {{ repository(owner: {o}, name: {n}) {{ issue(number: {number}) {{
             timelineItems(first: 50, after: {after}, itemTypes: [CLOSED_EVENT, REOPENED_EVENT]) {{
               pageInfo {{ hasNextPage endCursor }}
               nodes {{ __typename
                        ... on ClosedEvent {{ createdAt stateReason }}
                        ... on ReopenedEvent {{ createdAt }} }}
             }} }} }} }}"#,
        o = serde_json::Value::from(owner),
        n = serde_json::Value::from(name),
        after = serde_json::Value::from(after),
    )
}

/// One page of a single issue's remaining `timelineItems`: the transitions on
/// the page, plus the next cursor when the connection has one.
pub fn parse_timeline_page(resp: &serde_json::Value) -> (Vec<Transition>, Option<String>) {
    let block = &resp["data"]["repository"]["issue"]["timelineItems"];
    let transitions = block["nodes"]
        .as_array()
        .into_iter()
        .flatten()
        .filter_map(parse_timeline_transition)
        .collect();
    let next = match (
        block["pageInfo"]["hasNextPage"].as_bool(),
        block["pageInfo"]["endCursor"].as_str(),
    ) {
        (Some(true), Some(c)) => Some(c.to_string()),
        _ => None,
    };
    (transitions, next)
}

/// Fetch the rest of one issue's timeline past `cursor`, appending each page's
/// transitions onto the matching entry in `issues`.
fn fill_remaining_timeline(
    api: &Api,
    slug: &str,
    number: &str,
    mut cursor: String,
    issues: &mut [AssignedIssue],
) -> Result<()> {
    let n: u64 = number
        .parse()
        .with_context(|| format!("bad issue number {number}"))?;
    loop {
        let resp = api.graphql_or_gh(&timeline_page_query(slug, n, &cursor), Api::graphql)?;
        let (extra, next) = parse_timeline_page(&resp);
        if let Some(issue) = issues.iter_mut().find(|i| i.identifier == number) {
            issue.history.extend(extra);
        }
        match next {
            Some(c) => cursor = c,
            None => return Ok(()),
        }
    }
}

/// The authenticated user's own login. `filterBy.assignee` needs a concrete
/// value; GitHub's `@me` shorthand does not extend to it.
///
/// GraphQL first, since GitHub App installation tokens cannot read REST
/// `/user`; REST only where GitHub refuses GraphQL.
pub(super) fn viewer_login(api: &Api) -> Result<String> {
    let user = match api.graphql_or_gh("query { viewer { login } }", Api::graphql) {
        Ok(resp) => resp["data"]["viewer"].clone(),
        Err(e) if graphql_refused(&e) => api
            .rest(Method::GET, "/user", None)?
            .context("GitHub returned 404 for /user")?,
        Err(e) => return Err(e),
    };
    user["login"]
        .as_str()
        .map(String::from)
        .context("no viewer login in GitHub response")
}

// --- each PR's closing issues ------------------------------------------------

/// Batch of aliased `resource(url:)` lookups, one per PR URL, chunked to keep
/// any single request bounded. `resource` resolves a URL to a node without
/// needing its owner/repo split out, so PRs from unrelated repositories batch
/// together in one request.
pub fn issues_for_prs_queries(urls: &[String]) -> Vec<(String, HashMap<String, String>)> {
    urls.chunks(25)
        .map(|chunk| {
            let mut aliases = HashMap::new();
            let mut parts = Vec::new();
            for (i, url) in chunk.iter().enumerate() {
                let alias = format!("p{i}");
                aliases.insert(alias.clone(), url.clone());
                parts.push(format!(
                    r#"{alias}: resource(url: {u}) {{ ... on PullRequest {{
                         closingIssuesReferences(first: 20) {{
                           pageInfo {{ hasNextPage }}
                           nodes {{ number repository {{ nameWithOwner }} }}
                         }} }} }}"#,
                    u = serde_json::Value::from(url.as_str()),
                ));
            }
            (format!("query {{ {} }}", parts.join(" ")), aliases)
        })
        .collect()
}

/// From one `issues_for_prs_queries` response: PR url -> the ids of the issues
/// it closes. An issue in `slug`, the tracker's own issues repository, is a
/// bare number; one anywhere else is `owner/name#number`, since GitHub lets a
/// PR close an issue across a repository boundary and a bare number there
/// would name a different issue. The match is case-insensitive: GitHub returns
/// a repository's canonical casing, while `slug` came verbatim from config or
/// an origin remote. A node with no `repository` stays bare — a missing field
/// is not evidence of a different repository.
///
/// A connection reporting `hasNextPage` is dropped rather than kept partial —
/// a partial link list is worse than none, since it feeds a column that is
/// better blank than wrong. A URL with no closing issues gets no entry.
pub fn parse_issues_for_prs(
    resp: &serde_json::Value,
    aliases: &HashMap<String, String>,
    slug: &str,
) -> HashMap<String, Vec<String>> {
    let mut out = HashMap::new();
    let Some(data) = resp["data"].as_object() else {
        return out;
    };
    for (alias, block) in data {
        let Some(url) = aliases.get(alias) else {
            continue;
        };
        let conn = &block["closingIssuesReferences"];
        if conn["pageInfo"]["hasNextPage"].as_bool().unwrap_or(false) {
            continue;
        }
        let ids: Vec<String> = conn["nodes"]
            .as_array()
            .into_iter()
            .flatten()
            .filter_map(|n| {
                let number = n["number"].as_u64()?;
                Some(match n["repository"]["nameWithOwner"].as_str() {
                    Some(other) if !other.eq_ignore_ascii_case(slug) => {
                        format!("{other}#{number}")
                    }
                    _ => number.to_string(),
                })
            })
            .collect();
        if !ids.is_empty() {
            out.insert(url.clone(), ids);
        }
    }
    out
}

// --- the repository's earliest issue -----------------------------------------

/// The REST search for the single oldest issue in the repository, by creation
/// date. The issues list would count pull requests; `is:issue` does not.
pub fn timeline_origin_path(slug: &str) -> String {
    format!(
        "/search/issues?q={}&sort=created&order=asc&per_page=1",
        encode(&format!("repo:{slug} is:issue"))
    )
}

/// The earliest issue's `created_at` from a [`timeline_origin_path`] search,
/// or `None` when the repository has no issues at all.
pub fn parse_timeline_origin(resp: &serde_json::Value) -> Option<String> {
    resp["items"][0]["created_at"].as_str().map(String::from)
}

// --- issue URLs / ids --------------------------------------------------------

/// The `owner/repo` and issue number in a `.../issues/<n>` URL on `host`, or
/// `None` when the string is not that shape.
pub(super) fn parse_issue_url(s: &str, host: &str) -> Option<(String, u64)> {
    let s = s.trim();
    let rest = s
        .strip_prefix("https://")
        .or_else(|| s.strip_prefix("http://"))?;
    let (url_host, rest) = rest.split_once('/')?;
    if !same_host(url_host, host) {
        return None;
    }
    let mut it = rest.split('/');
    let owner = it.next().filter(|s| !s.is_empty())?;
    let name = it.next().filter(|s| !s.is_empty())?;
    if it.next()? != "issues" {
        return None;
    }
    let tail = it.next()?;
    let digits: String = tail.chars().take_while(|c| c.is_ascii_digit()).collect();
    let number = digits.parse().ok()?;
    Some((format!("{owner}/{name}"), number))
}

/// `owner/repo#number`, the key `devkit todo sync` gives a GitHub ticket.
pub(super) fn parse_ticket_key(s: &str) -> Option<(String, u64)> {
    let (repo, number) = s.rsplit_once('#')?;
    let (owner, name) = repo.split_once('/')?;
    if owner.is_empty() || name.is_empty() || name.contains('/') {
        return None;
    }
    Some((repo.to_string(), number.parse().ok()?))
}

/// The repository and number of the issue `s` names: an issue URL on
/// `host`, or a ticket key.
fn parse_reference(s: &str, host: &str) -> Option<(String, u64)> {
    parse_issue_url(s, host).or_else(|| parse_ticket_key(s))
}

/// Say on stderr that the server's issues have no statuses, when the config
/// names them as the source.
fn report_unavailable(slug: &str, place: Option<&StatusPlace>) {
    if let Some(StatusPlace::Issue { explicit: true }) = place {
        eprintln!("{:#}", unavailable(slug));
    }
}

/// Whether REST issues come from a server without issue statuses, which leaves
/// the `status` key out.
fn rest_lacks_status<'a>(mut issues: impl Iterator<Item = &'a serde_json::Value>) -> bool {
    issues.any(|v| v.get("status").is_none())
}

// --- the adapter -------------------------------------------------------------

pub struct GithubTracker {
    repo: Repo,
    api: Api,
    /// Where an issue's status is read; `None` reads no status.
    place: Option<StatusPlace>,
}

impl GithubTracker {
    pub fn new(repo: Repo) -> GithubTracker {
        let api = Api::for_repo(&repo);
        GithubTracker {
            repo,
            api,
            place: None,
        }
    }

    /// This tracker, reading issues' statuses from `place`.
    pub fn with_status_place(self, place: Option<StatusPlace>) -> GithubTracker {
        GithubTracker { place, ..self }
    }

    /// Send the query `build` makes for `place`. A server without issue
    /// statuses rejects a query that asks for them; then `place` becomes `None`
    /// and the query goes again without them, so a view still tells open issues
    /// from closed ones.
    fn ask(
        &self,
        place: &mut Option<&StatusPlace>,
        build: impl Fn(Option<&StatusPlace>) -> String,
        send: fn(&Api, &str) -> Result<serde_json::Value>,
    ) -> Result<serde_json::Value> {
        match self.api.graphql_or_gh(&build(*place), send) {
            Err(e) if place.is_some() && field_missing(&e) => {
                report_unavailable(&self.repo.slug, *place);
                *place = None;
                self.api.graphql_or_gh(&build(None), send)
            }
            resp => resp,
        }
    }
}

impl Tracker for GithubTracker {
    fn kind(&self) -> TrackerKind {
        TrackerKind::Github
    }

    /// Readiness needs only a resolved token: the issues repository was
    /// already resolved to construct this tracker, so there is nothing left
    /// to check that a project naming its own repositories would still be
    /// missing.
    fn ready(&self) -> bool {
        self.api.token().is_some()
    }

    fn issue_ref(&self, input: &str) -> Result<IssueRef> {
        let s = input.trim();
        if !s.is_empty() && s.chars().all(|c| c.is_ascii_digit()) {
            return Ok(IssueRef {
                id: s.into(),
                slug: None,
            });
        }
        let (repo, number) = parse_reference(s, &self.repo.host)
            .with_context(|| format!("unrecognized GitHub issue identifier: {s}"))?;
        anyhow::ensure!(
            repo.eq_ignore_ascii_case(&self.repo.slug),
            "issue {number} is in {repo}, but this project's issues repository is {}",
            self.repo.slug
        );
        Ok(IssueRef {
            id: number.to_string(),
            slug: None,
        })
    }

    /// `owner/repo#65`, from that key or an issue URL in another repository.
    fn foreign_issue_key(&self, input: &str) -> Option<String> {
        let s = input.trim();
        let (repo, number) = parse_reference(s, &self.repo.host)?;
        (!repo.eq_ignore_ascii_case(&self.repo.slug))
            .then(|| super::github_tickets::ticket_key(&repo, number))
    }

    fn title(&self, id: &str) -> Result<Option<String>> {
        Ok(self.details(id)?.map(|d| d.title))
    }

    fn details(&self, id: &str) -> Result<Option<IssueDetails>> {
        let n: u64 = id
            .parse()
            .with_context(|| format!("bad issue number {id}"))?;
        let Some(v) = self
            .api
            .rest(Method::GET, &issue_path(&self.repo.slug, n), None)?
        else {
            return Ok(None);
        };
        Ok(parse_rest_issue(&v, id))
    }

    /// The issue body is the summary.
    fn summary(&self, id: &str) -> Result<Option<String>> {
        Ok(self.details(id)?.map(|d| d.description))
    }

    /// One GraphQL round trip, directly when a token resolves and through
    /// `gh` when not; one REST read per issue where GitHub refuses GraphQL.
    /// An issue whose read fails has no entry.
    fn states(&self, ids: &[String]) -> HashMap<String, State> {
        let aliases = state_aliases(ids);
        if aliases.is_empty() {
            return HashMap::new();
        }
        let mut place = self.place.as_ref();
        match self.ask(
            &mut place,
            |place| states_query(&self.repo.slug, &aliases, place),
            Api::graphql_partial,
        ) {
            Ok(resp) => parse_states(&resp, &aliases, place),
            Err(e) if graphql_refused(&e) => {
                let numbered: Vec<(&String, u64)> = aliases
                    .values()
                    .filter_map(|id| Some((id, id.parse().ok()?)))
                    .collect();
                let found = each(&numbered, |(_, n)| {
                    self.api
                        .rest(Method::GET, &issue_path(&self.repo.slug, *n), None)
                });
                let read = found.iter().filter_map(|v| {
                    v.as_ref()
                        .ok()?
                        .as_ref()
                        .filter(|v| v.get("pull_request").is_none())
                });
                if rest_lacks_status(read) {
                    report_unavailable(&self.repo.slug, self.place.as_ref());
                }
                numbered
                    .iter()
                    .zip(found)
                    .filter_map(|((id, _), v)| match v {
                        Ok(Some(v)) if v.get("pull_request").is_none() => {
                            Some(((*id).clone(), rest_state(&v, self.place.as_ref())))
                        }
                        Ok(_) => None,
                        Err(e) => {
                            eprintln!("GitHub lookup of issue {id} failed: {e:#}");
                            None
                        }
                    })
                    .collect()
            }
            Err(e) => {
                eprintln!("GitHub lookup failed: {e:#}");
                HashMap::new()
            }
        }
    }

    /// `closedByPullRequestsReferences` over GraphQL; where GitHub refuses
    /// GraphQL, the closing PRs read from the issue's REST timeline.
    fn issue_pr(&self, id: &str) -> Result<Option<PrRef>> {
        let n: u64 = id
            .parse()
            .with_context(|| format!("bad issue number {id}"))?;
        let choice = match self
            .api
            .graphql_or_gh(&issue_pr_query(&self.repo.slug, n), Api::graphql)
        {
            Ok(resp) => parse_issue_pr(&resp),
            Err(e) if graphql_refused(&e) => {
                let events = timeline_events(&self.api, &self.repo.slug, n)?;
                rank_linked(&parse_closing_prs(
                    &events,
                    &self.repo.slug,
                    &self.repo.host,
                    n,
                ))
            }
            Err(e) => return Err(e),
        };
        match choice {
            LinkedChoice::None => Ok(None),
            LinkedChoice::One(p) => Ok(Some(p)),
            LinkedChoice::Ambiguous(c) => anyhow::bail!(
                "issue {id} has several linked PRs in different repositories: {}",
                c.iter()
                    .map(|p| p.url.clone())
                    .collect::<Vec<_>>()
                    .join(", ")
            ),
            LinkedChoice::Truncated => {
                anyhow::bail!("issue {id} has more linked PRs than one page holds")
            }
        }
    }

    /// Empty: on a GitHub project a bare number is a PR, and that is the
    /// tracker's answer rather than the absence of an environment variable.
    fn candidates(&self, _n: u64) -> Result<Vec<IssueRef>> {
        Ok(Vec::new())
    }

    fn issues_for_prs(&self, urls: &[String]) -> HashMap<String, Vec<String>> {
        let api_for = |url: &String| {
            locate_on(url, &self.repo.host, "/pull/")
                .and_then(|locator| locator.repo)
                .map_or_else(
                    || Api::new(&self.repo.host),
                    |slug| {
                        Api::for_repo(&Repo {
                            host: self.repo.host.clone(),
                            slug,
                        })
                    },
                )
        };
        let mut out = HashMap::new();
        for (api, positions) in by_token(urls.iter().map(api_for)) {
            let group: Vec<String> = positions.iter().map(|&i| urls[i].clone()).collect();
            for (query, aliases) in issues_for_prs_queries(&group) {
                match api.graphql(&query) {
                    Ok(resp) => out.extend(parse_issues_for_prs(&resp, &aliases, &self.repo.slug)),
                    Err(e) => {
                        eprintln!("GitHub PR-link lookup failed: {e:#}");
                        break;
                    }
                }
            }
        }
        out
    }

    /// One GraphQL round trip per page, directly when a token resolves and
    /// through `gh` when not. Where GitHub refuses GraphQL, the REST assigned
    /// list and one events read per issue.
    fn assigned_history(&self, on_page: &mut dyn FnMut(usize)) -> Result<Vec<AssignedIssue>> {
        let login = viewer_login(&self.api)?;
        let mut place = self.place.as_ref();
        let mut out: Vec<AssignedIssue> = Vec::new();
        let mut after: Option<String> = None;
        loop {
            let resp = match self.ask(
                &mut place,
                |place| assigned_query(&self.repo.slug, &login, after.as_deref(), place),
                Api::graphql,
            ) {
                Ok(resp) => resp,
                Err(e) if out.is_empty() && graphql_refused(&e) => {
                    return rest_assigned(
                        &self.api,
                        &self.repo.slug,
                        &login,
                        self.place.as_ref(),
                        on_page,
                    );
                }
                Err(e) => return Err(e),
            };
            let (mut issues, more) = parse_assigned(&resp, place);
            for (number, cursor) in more {
                fill_remaining_timeline(&self.api, &self.repo.slug, &number, cursor, &mut issues)?;
            }
            for issue in &mut issues {
                carry_current(issue);
            }
            out.append(&mut issues);
            on_page(out.len());
            let page = &resp["data"]["repository"]["issues"]["pageInfo"];
            match (page["hasNextPage"].as_bool(), page["endCursor"].as_str()) {
                (Some(true), Some(c)) => after = Some(c.to_string()),
                _ => return Ok(out),
            }
        }
    }

    /// The repository's own oldest issue, rather than the viewer's account
    /// creation date: the dashboard timeline is a project's history, and a
    /// contributor's account routinely predates the project by years.
    fn timeline_origin(&self) -> Result<Option<String>> {
        let resp = self
            .api
            .rest(Method::GET, &timeline_origin_path(&self.repo.slug), None)?
            .context("GitHub returned 404 searching for the oldest issue")?;
        Ok(parse_timeline_origin(&resp))
    }

    /// An `owner/name#number` id names an issue outside this tracker's issues
    /// repository — `issues_for_prs` emits that form for a PR closing an issue
    /// across a repository boundary — and links to the repository it names. A
    /// bare number is an issue here.
    fn issue_url(&self, id: &str) -> Option<String> {
        let (slug, number) = id.split_once('#').unwrap_or((&self.repo.slug, id));
        Some(format!("https://{}/{slug}/issues/{number}", self.repo.host))
    }

    /// The viewer, through `gh` when no token resolves.
    fn check(&self) -> Result<String> {
        let login = viewer_login(&self.api)
            .with_context(|| format!("no GitHub access ({})", self.api.token_hint()))?;
        Ok(format!("github: {login} ({})", self.repo.slug))
    }

    fn find_tickets(
        &self,
        rules: &[devkit_config::MatchRule],
        closed_names: &[String],
    ) -> Result<Vec<SyncedTicket>> {
        self.ticket_reader().find(rules, closed_names)
    }

    /// `owner/repo#65`, from that key in any case, an issue URL, `#65` or
    /// `65`. A key or URL of another repository gives that repository's key.
    fn ticket_key(&self, input: &str) -> Result<String> {
        if let Some(key) = self.foreign_issue_key(input) {
            return Ok(key);
        }
        let s = input.trim();
        let id = self.issue_ref(s.strip_prefix('#').unwrap_or(s))?.id;
        let number = id
            .parse()
            .with_context(|| format!("bad issue number {id}"))?;
        Ok(super::github_tickets::ticket_key(&self.repo.slug, number))
    }

    fn tickets(&self, keys: &[String]) -> Result<Vec<SyncedTicket>> {
        self.ticket_reader().read(keys)
    }

    fn status_names(&self) -> Result<Vec<String>> {
        self.ticket_reader().status_names()
    }
}

impl GithubTracker {
    fn ticket_reader(&self) -> GithubTickets<'_> {
        GithubTickets {
            repo: &self.repo,
            api: &self.api,
            place: self.place.clone(),
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::tracker::fixture;

    fn repo(slug: &str) -> Repo {
        Repo {
            host: "github.com".into(),
            slug: slug.to_string(),
        }
    }

    fn linked(number: u64, state: &str, repo: &str) -> LinkedPr {
        LinkedPr {
            number,
            state: state.to_string(),
            url: format!("https://github.com/{repo}/pull/{number}"),
            repo: repo.to_string(),
        }
    }

    fn open_in_review() -> serde_json::Value {
        serde_json::json!({
            "state": "OPEN", "stateReason": null,
            "status": { "name": "In review", "category": { "key": "started" } }
        })
    }

    #[test]
    fn an_open_issue_takes_its_own_status_only_from_the_issue_place() {
        let node = open_in_review();
        let issue = Some(&StatusPlace::Issue { explicit: false });
        let own = graphql_state(&node, issue);
        assert_eq!(
            (own.name.as_str(), own.kind),
            ("In review", StateKind::Started)
        );

        for place in [Some(&StatusPlace::NoProject), None] {
            let s = graphql_state(&node, place);
            assert_eq!((s.name.as_str(), s.kind), ("Open", StateKind::Started));
        }

        let no_status = serde_json::json!({ "state": "OPEN", "stateReason": null, "status": null });
        let s = graphql_state(&no_status, issue);
        assert_eq!((s.name.as_str(), s.kind), ("Open", StateKind::Started));

        let closed = serde_json::json!({
            "state": "CLOSED", "stateReason": "COMPLETED",
            "status": { "name": "Done", "category": { "key": "completed" } }
        });
        let s = graphql_state(&closed, issue);
        let expected = map_state("CLOSED", Some("COMPLETED"));
        assert_eq!((s.name, s.kind), (expected.name, expected.kind));
    }

    #[test]
    fn rest_and_graphql_give_one_issue_one_state() {
        let issue = Some(&StatusPlace::Issue { explicit: true });
        for category in ["backlog", "planned", "started", "added_later"] {
            let rest = serde_json::json!({
                "state": "open", "state_reason": null,
                "status": { "name": "Parked", "category": category }
            });
            let gql = serde_json::json!({
                "state": "OPEN", "stateReason": null,
                "status": { "name": "Parked", "category": { "key": category } }
            });
            assert_eq!(rest_state(&rest, issue), graphql_state(&gql, issue));
        }
        let rest = serde_json::json!({ "state": "open", "state_reason": null, "status": null });
        let gql = serde_json::json!({ "state": "OPEN", "stateReason": null, "status": null });
        assert_eq!(rest_state(&rest, issue), graphql_state(&gql, issue));
    }

    #[test]
    fn a_reopened_issue_ends_its_history_in_its_current_state() {
        let mut issue = AssignedIssue {
            identifier: "1".into(),
            created_at: String::new(),
            state: graphql_state(
                &open_in_review(),
                Some(&StatusPlace::Issue { explicit: false }),
            ),
            history: vec![
                transition("2026-01-01T00:00:00Z", true, Some("COMPLETED")),
                transition("2026-01-02T00:00:00Z", false, None),
            ],
        };
        carry_current(&mut issue);
        let last = issue.history[1].2.as_ref().unwrap();
        assert_eq!(
            (last.name.as_str(), last.kind),
            ("In review", StateKind::Started)
        );
        assert_eq!(issue.history[0].2.as_ref().unwrap().name, "Done");

        let mut closed = AssignedIssue {
            identifier: "2".into(),
            created_at: String::new(),
            state: map_state("CLOSED", Some("COMPLETED")),
            history: vec![transition("2026-01-02T00:00:00Z", false, None)],
        };
        carry_current(&mut closed);
        assert_eq!(closed.history[0].2.as_ref().unwrap().name, "Open");
    }

    #[test]
    fn every_state_and_reason_pair_maps() {
        // NOT_PLANNED and DUPLICATE are synthetic: neither probed repository
        // holds one. stateReason is a closed enum the API documents,
        // and a wrong mapping degrades to a state label rather than a
        // crash.
        for (state, reason, kind, name) in [
            ("OPEN", None, StateKind::Started, "Open"),
            ("CLOSED", Some("COMPLETED"), StateKind::Completed, "Done"),
            (
                "CLOSED",
                Some("NOT_PLANNED"),
                StateKind::Canceled,
                "Not planned",
            ),
            (
                "CLOSED",
                Some("DUPLICATE"),
                StateKind::Canceled,
                "Duplicate",
            ),
            ("CLOSED", None, StateKind::Completed, "Done"),
        ] {
            let s = map_state(state, reason);
            assert_eq!(s.kind, kind, "{state}/{reason:?}");
            assert_eq!(s.name, name, "{state}/{reason:?}");
        }
    }

    #[test]
    fn a_rest_issue_parses_its_state_assignees_and_labels() {
        let v = serde_json::json!({
            "number": 6, "title": "Bug: crash on startup", "body": "It crashes.",
            "html_url": "https://github.com/me/widget/issues/6",
            "state": "closed", "state_reason": "not_planned",
            "assignees": [{ "login": "alice" }, { "login": "bob" }],
            "labels": [{ "name": "bug" }, { "name": "P1" }]
        });
        let d = parse_rest_issue(&v, "6").unwrap();
        assert_eq!(d.title, "Bug: crash on startup");
        assert_eq!(d.description, "It crashes.");
        assert_eq!(d.url, "https://github.com/me/widget/issues/6");
        assert_eq!(d.state, "Not planned");
        assert_eq!(d.assignee, "alice, bob");
        assert_eq!(d.labels, vec!["bug".to_string(), "P1".to_string()]);
    }

    #[test]
    fn an_open_rest_issue_with_a_null_body_has_an_empty_summary() {
        let v = serde_json::json!({
            "title": "t", "body": null, "state": "open", "state_reason": "reopened",
            "assignees": [], "labels": []
        });
        let d = parse_rest_issue(&v, "1").unwrap();
        assert_eq!(d.state, "Open");
        assert_eq!(d.description, "");
        assert_eq!(d.assignee, "");
    }

    /// The issues endpoint serves a pull request under the same number; it is
    /// no issue.
    #[test]
    fn a_pull_request_from_the_issues_endpoint_is_no_issue() {
        let v = serde_json::json!({
            "title": "t", "state": "open", "pull_request": { "url": "x" }
        });
        assert!(parse_rest_issue(&v, "7").is_none());
    }

    #[test]
    fn states_query_aliases_each_number() {
        let aliases = state_aliases(&["6".into(), "12".into()]);
        let q = states_query("me/widget", &aliases, None);
        assert!(q.contains("issue(number: 6)"));
        assert!(q.contains("issue(number: 12)"));
        assert_eq!(aliases.len(), 2);
    }

    #[test]
    fn states_query_drops_non_numeric_ids() {
        let aliases = state_aliases(&["not-a-number".into(), "6".into()]);
        let q = states_query("me/widget", &aliases, None);
        assert!(q.contains("issue(number: 6)"));
        assert_eq!(aliases.len(), 1);
    }

    #[test]
    fn no_numeric_ids_no_aliases() {
        assert!(state_aliases(&["nope".into()]).is_empty());
    }

    #[test]
    fn parse_states_maps_aliases_to_ids() {
        let resp = serde_json::json!({
            "data": { "repository": {
                "i0": { "state": "OPEN", "stateReason": null },
                "i1": { "state": "CLOSED", "stateReason": "COMPLETED" }
            } }
        });
        let mut aliases = BTreeMap::new();
        aliases.insert("i0".to_string(), "6".to_string());
        aliases.insert("i1".to_string(), "12".to_string());
        let states = parse_states(&resp, &aliases, None);
        assert_eq!(states["6"].kind, StateKind::Started);
        assert_eq!(states["12"].kind, StateKind::Completed);
    }

    #[test]
    fn a_cross_repository_link_is_returned_not_filtered() {
        // A linked PR is routinely in another repository — the ordinary fork
        // workflow. Filtering to PRs in the same repo would have reported
        // these issues as having no PR at all.
        let resp = fixture("gh_issue_cross_repo.json");
        let LinkedChoice::One(pr) = parse_issue_pr(&resp) else {
            panic!("expected one linked PR")
        };
        assert_eq!(pr.url, "https://github.com/upstream/widget/pull/185");
        assert_eq!(pr.number, 185);
    }

    #[test]
    fn no_link_parses_to_none() {
        assert!(matches!(
            parse_issue_pr(&fixture("gh_issue_no_pr.json")),
            LinkedChoice::None
        ));
    }

    #[test]
    fn an_issue_only_cross_referenced_by_another_issue_has_no_linked_pr() {
        // The query asks only for closedByPullRequestsReferences; a mention
        // from another issue never appears there, so it parses the same as no
        // link at all.
        assert!(matches!(
            parse_issue_pr(&fixture("gh_issue_only_issue_xref.json")),
            LinkedChoice::None
        ));
    }

    #[test]
    fn a_truncated_connection_is_refused_rather_than_ranked() {
        // A ranked window is worthless if the winner sits outside it, and a tie
        // that looks unique only because the second candidate was truncated is
        // worse than a visible tie.
        let mut resp = fixture("gh_issue_cross_repo.json");
        resp["data"]["repository"]["issue"]["closedByPullRequestsReferences"]["pageInfo"]["hasNextPage"] =
            serde_json::Value::Bool(true);
        assert!(matches!(parse_issue_pr(&resp), LinkedChoice::Truncated));
    }

    #[test]
    fn two_merged_prs_in_one_repository_rank_by_number() {
        // Number ordering only means something inside one repository, and there
        // it is a total order — the higher number is the later attempt, not a
        // tie.
        let c = rank_linked(&[
            linked(10, "MERGED", "me/widget"),
            linked(12, "MERGED", "me/widget"),
        ]);
        let LinkedChoice::One(pr) = c else {
            panic!("expected a ranked winner, got {c:?}")
        };
        assert_eq!(pr.number, 12);
    }

    #[test]
    fn two_merged_prs_across_repositories_are_ambiguous() {
        // #5 upstream is not "older" than #900 in a fork: the numbers are
        // unrelated.
        let c = rank_linked(&[
            linked(5, "MERGED", "upstream/widget"),
            linked(900, "MERGED", "me/widget"),
        ]);
        assert!(
            matches!(c, LinkedChoice::Ambiguous(ref v) if v.len() == 2),
            "{c:?}"
        );
    }

    #[test]
    fn a_merged_pr_beats_an_open_one() {
        let c = rank_linked(&[
            linked(3, "OPEN", "me/widget"),
            linked(1, "MERGED", "me/widget"),
        ]);
        let LinkedChoice::One(pr) = c else { panic!() };
        assert_eq!(pr.number, 1);
    }

    #[test]
    fn assigned_history_filters_on_the_viewer_login_not_the_repository_owner() {
        // filterBy takes a concrete login and has no @me. In the probed
        // repository every assigned issue belongs to the contributor, so
        // filtering on the repository owner returned nothing at all.
        let q = assigned_query("K-Nette/Widget", "contributor", None, None);
        assert!(q.contains(r#"assignee: "contributor""#), "{q}");
        assert!(!q.contains(r#"assignee: "K-Nette""#), "{q}");
        // The timeline nests inside the same query, so it stays one paginated
        // round trip per page.
        assert!(
            q.contains("CLOSED_EVENT") && q.contains("REOPENED_EVENT"),
            "{q}"
        );
    }

    #[test]
    fn a_nested_timeline_walk_appends_pages_in_order_and_terminates() {
        // fill_remaining_timeline loops parse_timeline_page across a real
        // multi-page walk: page one still has more, page two ends it.
        let (mut transitions, next) = parse_timeline_page(&fixture("gh_timeline_page_1.json"));
        assert_eq!(transitions.len(), 1);
        assert_eq!(transitions[0].0, "2026-03-01T00:00:00Z");
        assert_eq!(next.as_deref(), Some("cursorY"));

        let (page_two, next) = parse_timeline_page(&fixture("gh_timeline_page_2.json"));
        transitions.extend(page_two);
        assert_eq!(next, None);

        assert_eq!(transitions.len(), 2);
        assert_eq!(transitions[0].0, "2026-03-01T00:00:00Z");
        assert_eq!(transitions[1].0, "2026-03-02T00:00:00Z");
    }

    #[test]
    fn a_truncated_nested_timeline_is_paginated_not_cut() {
        // A connection nested inside a paginated one does not paginate with its
        // parent, so walking the outer pages truncates each inner list silently
        // — and a chart missing transitions looks entirely normal.
        let resp = fixture("gh_assigned_history.json");
        let (issues, more) = parse_assigned(&resp, None);
        assert_eq!(issues.len(), 2);
        assert_eq!(more, vec![("7".to_string(), "cursorX".to_string())]);
    }

    #[test]
    fn an_issue_url_outside_the_configured_repository_is_refused() {
        // IssueRef is shared with Linear, and widening it for a field only
        // GitHub fills would push GitHub's repository question into Linear's
        // type. The tracker is scoped to one repository by construction, so an
        // issue outside it is unanswerable rather than merely inconvenient.
        let t = GithubTracker::new(repo("me/widget"));
        let err = t
            .issue_ref("https://github.com/other/thing/issues/9")
            .unwrap_err()
            .to_string();
        assert!(
            err.contains("other/thing") && err.contains("me/widget"),
            "{err}"
        );
        // A project whose issues repository came from its origin remote never
        // wrote a `[github] issues_repo` key, so the message must not send the
        // reader to edit a setting they don't have.
        assert!(!err.contains("[github]"), "{err}");

        assert_eq!(t.issue_ref("9").unwrap().id, "9");
        assert_eq!(
            t.issue_ref("https://github.com/me/widget/issues/9")
                .unwrap()
                .id,
            "9"
        );
    }

    #[test]
    fn a_synced_ticket_key_names_its_issue() {
        let t = GithubTracker::new(repo("acme/widget"));
        assert_eq!(t.issue_ref("acme/Widget#42").unwrap().id, "42");
        let err = t.issue_ref("other/thing#9").unwrap_err().to_string();
        assert!(
            err.contains("other/thing") && err.contains("acme/widget"),
            "{err}"
        );
        assert!(t.issue_ref("acme/widget#x").is_err());
    }

    #[test]
    fn a_www_issue_url_is_a_github_issue_url() {
        let t = GithubTracker::new(repo("me/widget"));
        for (url, want) in [
            ("https://www.github.com/me/widget/issues/9", Some("9")),
            ("http://www.github.com/me/widget/issues/9", Some("9")),
            ("https://wwwgithub.com/me/widget/issues/9", None),
        ] {
            let got = t.issue_ref(url).ok().map(|r| r.id);
            assert_eq!(got.as_deref(), want, "{url}");
        }
    }

    #[test]
    fn an_issue_url_matches_the_configured_repository_case_blind() {
        // A slug comes verbatim from `[github] issues_repo` or an origin
        // remote, while a pasted URL carries GitHub's canonical casing. GitHub
        // treats the two as one repository, so the comparison must too.
        let t = GithubTracker::new(repo("acme/widget"));
        assert_eq!(
            t.issue_ref("https://github.com/acme/Widget/issues/42")
                .unwrap()
                .id,
            "42"
        );
    }

    #[test]
    fn issues_for_prs_query_resolves_each_url_through_the_resource_field() {
        let urls = vec![
            "https://github.com/o/r/pull/1".to_string(),
            "https://github.com/o/r/pull/2".to_string(),
        ];
        let batches = issues_for_prs_queries(&urls);
        assert_eq!(batches.len(), 1);
        let (q, aliases) = &batches[0];
        assert!(q.contains("resource(url:"), "{q}");
        assert!(q.contains("closingIssuesReferences"), "{q}");
        assert_eq!(aliases.len(), 2);
    }

    #[test]
    fn issues_for_prs_queries_chunk_at_25() {
        let urls: Vec<String> = (0..30)
            .map(|i| format!("https://github.com/o/r/pull/{i}"))
            .collect();
        let batches = issues_for_prs_queries(&urls);
        assert_eq!(batches.len(), 2);
        assert!(issues_for_prs_queries(&[]).is_empty());
    }

    #[test]
    fn parse_issues_for_prs_collects_closing_issue_numbers() {
        let resp = serde_json::json!({
            "data": {
                "p0": { "closingIssuesReferences": {
                    "pageInfo": { "hasNextPage": false },
                    "nodes": [
                        { "number": 6, "repository": { "nameWithOwner": "o/r" } },
                        { "number": 7, "repository": { "nameWithOwner": "o/r" } }
                    ]
                } },
                "p1": { "closingIssuesReferences": {
                    "pageInfo": { "hasNextPage": false },
                    "nodes": []
                } }
            }
        });
        let mut aliases = HashMap::new();
        aliases.insert(
            "p0".to_string(),
            "https://github.com/o/r/pull/1".to_string(),
        );
        aliases.insert(
            "p1".to_string(),
            "https://github.com/o/r/pull/2".to_string(),
        );
        let got = parse_issues_for_prs(&resp, &aliases, "o/r");
        assert_eq!(got["https://github.com/o/r/pull/1"], vec![
            "6".to_string(),
            "7".to_string()
        ]);
        assert!(!got.contains_key("https://github.com/o/r/pull/2"));
    }

    #[test]
    fn a_closing_issue_outside_the_tracker_repository_carries_its_own() {
        let resp = serde_json::json!({
            "data": { "p0": { "closingIssuesReferences": {
                "pageInfo": { "hasNextPage": false },
                "nodes": [
                    { "number": 6, "repository": { "nameWithOwner": "o/r" } },
                    { "number": 42, "repository": { "nameWithOwner": "other/repo" } }
                ]
            } } }
        });
        let mut aliases = HashMap::new();
        aliases.insert(
            "p0".to_string(),
            "https://github.com/o/r/pull/1".to_string(),
        );
        let got = parse_issues_for_prs(&resp, &aliases, "o/r");
        assert_eq!(got["https://github.com/o/r/pull/1"], vec![
            "6".to_string(),
            "other/repo#42".to_string()
        ]);
    }

    #[test]
    fn a_closing_issue_repository_matches_its_slug_case_insensitively() {
        // GitHub returns the canonical casing of a repository name, while the
        // slug came verbatim from `[github] issues_repo` or an origin remote.
        // Comparing them literally would qualify every issue in the project's
        // own repository for anyone whose config disagrees on case.
        let resp = serde_json::json!({
            "data": { "p0": { "closingIssuesReferences": {
                "pageInfo": { "hasNextPage": false },
                "nodes": [{ "number": 6, "repository": { "nameWithOwner": "O/R" } }]
            } } }
        });
        let mut aliases = HashMap::new();
        aliases.insert(
            "p0".to_string(),
            "https://github.com/o/r/pull/1".to_string(),
        );
        let got = parse_issues_for_prs(&resp, &aliases, "o/r");
        assert_eq!(got["https://github.com/o/r/pull/1"], vec!["6".to_string()]);
    }

    #[test]
    fn a_closing_issue_node_without_a_repository_stays_bare() {
        let resp = serde_json::json!({
            "data": { "p0": { "closingIssuesReferences": {
                "pageInfo": { "hasNextPage": false },
                "nodes": [{ "number": 6 }]
            } } }
        });
        let mut aliases = HashMap::new();
        aliases.insert(
            "p0".to_string(),
            "https://github.com/o/r/pull/1".to_string(),
        );
        let got = parse_issues_for_prs(&resp, &aliases, "o/r");
        assert_eq!(got["https://github.com/o/r/pull/1"], vec!["6".to_string()]);
    }

    #[test]
    fn issue_url_follows_a_qualified_id_to_its_own_repository() {
        let t = GithubTracker::new(repo("me/widget"));
        assert_eq!(
            t.issue_url("42").as_deref(),
            Some("https://github.com/me/widget/issues/42")
        );
        assert_eq!(
            t.issue_url("other/repo#42").as_deref(),
            Some("https://github.com/other/repo/issues/42")
        );
    }

    #[test]
    fn issues_for_prs_query_asks_for_each_closing_issues_repository() {
        let urls = vec!["https://github.com/o/r/pull/1".to_string()];
        let (q, _) = issues_for_prs_queries(&urls).remove(0);
        assert!(q.contains("nameWithOwner"), "{q}");
    }

    #[test]
    fn parse_issues_for_prs_ignores_unknown_aliases() {
        let resp = serde_json::json!({ "data": { "zzz": { "closingIssuesReferences": {
            "pageInfo": { "hasNextPage": false }, "nodes": [{ "number": 6 }]
        } } } });
        assert!(parse_issues_for_prs(&resp, &HashMap::new(), "o/r").is_empty());
    }

    #[test]
    fn a_truncated_closing_issues_connection_reports_incomplete_not_partial() {
        // A partial link list is worse than none: it feeds a column that is
        // better blank than wrong, so a truncated connection is dropped
        // entirely rather than reported as this PR's whole answer.
        let resp = serde_json::json!({
            "data": { "p0": { "closingIssuesReferences": {
                "pageInfo": { "hasNextPage": true },
                "nodes": [{ "number": 6 }]
            } } }
        });
        let mut aliases = HashMap::new();
        aliases.insert(
            "p0".to_string(),
            "https://github.com/o/r/pull/1".to_string(),
        );
        assert!(parse_issues_for_prs(&resp, &aliases, "o/r").is_empty());
    }

    #[test]
    fn a_closing_keyword_closes_the_issue_it_names_in_any_reference_form() {
        let closes = |body: &str, pr_repo: &str| closes(body, pr_repo, "o/r", "github.com", 3);
        assert!(closes("Closes #3.", "o/r"));
        assert!(closes("(resolved O/R#3)", "x/y"));
        assert!(closes("fixed https://github.com/o/r/issues/3", "x/y"));
        assert!(
            !closes("Fixes #3", "x/y"),
            "a bare number names the PR's own repository"
        );
        assert!(!closes("fixes #30", "o/r"));
        assert!(!closes("see #3", "o/r"));
        assert!(!closes("prefixes #3", "o/r"));
    }

    #[test]
    fn the_timeline_links_only_prs_whose_body_closes_the_issue() {
        let reference = |number: u64, body: &str| {
            serde_json::json!({
                "event": "cross-referenced",
                "source": { "type": "issue", "issue": {
                    "number": number,
                    "state": "open",
                    "body": body,
                    "html_url": format!("https://github.com/o/r/pull/{number}"),
                    "pull_request": { "merged_at": null },
                    "repository": { "full_name": "o/r" },
                }},
            })
        };
        let events = [
            reference(7, "Fixes #3"),
            reference(8, "see #3"),
            serde_json::json!({ "event": "connected", "actor": { "login": "me" } }),
        ];
        let prs = parse_closing_prs(&events, "o/r", "github.com", 3);
        let numbers: Vec<u64> = prs.iter().map(|p| p.number).collect();
        assert_eq!(numbers, [7]);
        assert_eq!(prs[0].state, "OPEN");
    }

    #[test]
    fn timeline_origin_searches_issues_by_created_at_ascending() {
        assert_eq!(
            timeline_origin_path("me/widget"),
            "/search/issues?q=repo%3Ame%2Fwidget%20is%3Aissue&sort=created&order=asc&per_page=1"
        );
    }

    #[test]
    fn timeline_origin_reads_the_earliest_issues_created_at() {
        let resp = serde_json::json!({ "items": [{ "created_at": "2020-01-01T00:00:00Z" }] });
        assert_eq!(
            parse_timeline_origin(&resp),
            Some("2020-01-01T00:00:00Z".to_string())
        );
    }

    #[test]
    fn no_issues_yields_no_timeline_origin() {
        let resp = serde_json::json!({ "total_count": 0, "items": [] });
        assert_eq!(parse_timeline_origin(&resp), None);
    }
}
