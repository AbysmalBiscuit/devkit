//! Writing and reading back an issue's declared ticket fields on GitHub: its
//! labels, assignees, milestone, type, parent and blockers, and its item in
//! `[github] project` with that item's fields. The [`GithubFieldWriter`] also
//! files issues and edits their title and body, through the REST API and
//! GraphQL.
//!
//! Split like `github_status.rs`: query builders and response parsers, tested
//! over recorded responses, and a networked [`GithubFieldWriter`] over them.

use std::collections::{BTreeMap, BTreeSet, HashMap};

use anyhow::{Context, Result, anyhow, bail};
use devkit_config::{FieldDecl, FieldType, Person, Place, ProjectRef, TrackerKind};
use serde_json::{Map, Value as Json, json};

use super::{
    github::{issue_path, parse_issue_url, rest_pages},
    github_status::{
        add_item_mutation, board_api, parse_added_item, scope_error, scope_remedy,
        set_field_mutation,
    },
    github_tickets::ticket_key,
    write::{
        CreateError, Created, Edited, Fields, Held, NotTaken, Origin, Text, Ticket, TicketWriter,
    },
};
use crate::{
    fields::{Current, Resolved, Value, stale_hint},
    forge::{Repo, rest::encode},
    github::{Api, Method, TokenSource, by_token, refused},
};

/// The id an issue's membership of `[github] project` reads as.
const MEMBER: &str = "member";

/// One query reading what the declared places hold on issue `number`, the
/// node ids of the issues in `refs`, and the project's id. A ref is an
/// issue number in `slug`, or the ticket key of an issue elsewhere.
pub fn read_query(
    slug: &str,
    number: u64,
    decls: &BTreeMap<String, FieldDecl>,
    project: Option<&ProjectRef>,
    refs: &BTreeSet<String>,
) -> String {
    let (owner, name) = slug.split_once('/').unwrap_or((slug, ""));
    let places: Vec<&Place> = decls.values().filter_map(|d| d.r#where.as_ref()).collect();
    let has = |p: &Place| places.contains(&p);
    let mut issue = vec!["id".to_string()];
    if has(&Place::Labels) {
        issue.push("labels(first: 100) { nodes { name } }".into());
    }
    if has(&Place::Assignees) {
        issue.push("assignees(first: 100) { nodes { login } }".into());
    }
    if has(&Place::Milestone) {
        issue.push("milestone { title }".into());
    }
    if has(&Place::IssueType) {
        issue.push("issueType { id name }".into());
    }
    if has(&Place::Parent) {
        issue.push("parent { id number }".into());
    }
    if has(&Place::BlockedBy) {
        issue.push(
            "blockedBy(first: 100) { nodes { id number repository { nameWithOwner } } }".into(),
        );
    }
    let on_project = places
        .iter()
        .any(|p| matches!(p, Place::Project | Place::ProjectField { .. }));
    if on_project {
        let common = "field { ... on ProjectV2FieldCommon { id } }";
        issue.push(format!(
            "projectItems(first: 100, includeArchived: true) {{ nodes {{ id project {{ id number }} \
             fieldValues(first: 100) {{ nodes {{ \
             ... on ProjectV2ItemFieldSingleSelectValue {{ optionId {common} }} \
             ... on ProjectV2ItemFieldTextValue {{ text {common} }} \
             ... on ProjectV2ItemFieldNumberValue {{ number {common} }} \
             ... on ProjectV2ItemFieldDateValue {{ date {common} }} }} }} }} }}"
        ));
    }
    let (local, foreign): (Vec<&String>, Vec<&String>) =
        refs.iter().partition(|r| r.parse::<u64>().is_ok());
    let local: String = local
        .iter()
        .map(|n| format!("\n    ref{n}: issue(number: {n}) {{ id }}"))
        .collect();
    let foreign = xref_aliases(&foreign);
    let board = match (on_project, project) {
        (true, Some(p)) => format!(
            "\n  repositoryOwner(login: {po}) {{ ... on ProjectV2Owner {{ projectV2(number: {n}) {{ id }} }} }}",
            po = Json::from(p.owner.as_deref().unwrap_or(owner)),
            n = p.number,
        ),
        _ => String::new(),
    };
    format!(
        "query {{\n  repository(owner: {o}, name: {n}) {{\n    issue(number: {number}) {{ {fields} }}{local}\n  }}{foreign}{board}\n}}",
        o = Json::from(owner),
        n = Json::from(name),
        fields = issue.join(" "),
    )
}

/// One query reading the node ids of the issues in `refs`, each named by its
/// ticket key in another repository.
pub fn foreign_refs_query(refs: &[&String]) -> String {
    format!("query {{{} }}", xref_aliases(refs))
}

/// The aliased lookups of the ticket keys in `keys`, one `xref` alias each.
fn xref_aliases(keys: &[&String]) -> String {
    keys.iter()
        .filter_map(|key| super::github::parse_ticket_key(key))
        .enumerate()
        .filter_map(|(i, (repo, n))| {
            let (o, r) = repo.split_once('/')?;
            Some(format!(
                "\n  xref{i}: repository(owner: {o}, name: {r}) {{ issue(number: {n}) {{ id number repository {{ nameWithOwner }} }} }}",
                o = Json::from(o),
                r = Json::from(r),
            ))
        })
        .collect()
}

/// What [`read_query`] read.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct IssueFields {
    pub issue_id: String,
    pub project_id: Option<String>,
    /// The issue's item in `[github] project`, when it has one.
    pub item_id: Option<String>,
    pub labels: Vec<String>,
    pub assignees: Vec<String>,
    pub milestone: Option<String>,
    pub issue_type: Option<String>,
    /// The parent's number and node id.
    pub parent: Option<(u64, String)>,
    /// Each blocker's ref and node id: its number in the issues repository,
    /// else its ticket key.
    pub blocked_by: Vec<(String, String)>,
    /// The item's field values by field id: an option id, text, number or
    /// date.
    pub project_values: BTreeMap<String, String>,
    /// Node ids of the issues the query was asked to resolve, by ref.
    pub refs: BTreeMap<String, String>,
}

fn strs(v: &Json, list: &str, key: &str) -> Vec<String> {
    v.pointer(list)
        .and_then(Json::as_array)
        .into_iter()
        .flatten()
        .filter_map(|n| n[key].as_str().map(String::from))
        .collect()
}

fn number_text(n: f64) -> String {
    format!("{n}")
}

/// How `devkit` refers to the issue `v` holds: its number when it is in
/// `slug`, else its ticket key.
fn issue_ref(v: &Json, slug: &str) -> Option<String> {
    let number = v["number"].as_u64()?;
    match v
        .pointer("/repository/nameWithOwner")
        .and_then(Json::as_str)
    {
        Some(repo) if !repo.eq_ignore_ascii_case(slug) => {
            Some(super::github_tickets::ticket_key(repo, number))
        }
        _ => Some(number.to_string()),
    }
}

/// The node id of each ticket key a [`foreign_refs_query`] response names.
pub fn parse_foreign_refs(resp: &Json, slug: &str) -> BTreeMap<String, String> {
    resp.pointer("/data")
        .and_then(Json::as_object)
        .into_iter()
        .flatten()
        .filter(|(k, _)| k.starts_with("xref"))
        .filter_map(|(_, v)| {
            let issue = &v["issue"];
            Some((issue_ref(issue, slug)?, issue["id"].as_str()?.to_string()))
        })
        .collect()
}

/// The [`IssueFields`] of an issue in `slug`, from a [`read_query`] response.
pub fn parse_read(resp: &Json, slug: &str) -> Result<IssueFields> {
    let issue = resp
        .pointer("/data/repository/issue")
        .filter(|i| !i.is_null())
        .context("the issue was not found in [github] issues_repo")?;
    let project_id = resp
        .pointer("/data/repositoryOwner/projectV2/id")
        .and_then(Json::as_str)
        .map(String::from);
    let item = issue
        .pointer("/projectItems/nodes")
        .and_then(Json::as_array)
        .into_iter()
        .flatten()
        .find(|n| {
            project_id.is_some()
                && n.pointer("/project/id").and_then(Json::as_str) == project_id.as_deref()
        });
    let mut project_values = BTreeMap::new();
    for v in item
        .and_then(|i| i.pointer("/fieldValues/nodes"))
        .and_then(Json::as_array)
        .into_iter()
        .flatten()
    {
        let Some(field) = v.pointer("/field/id").and_then(Json::as_str) else {
            continue;
        };
        let value = match (&v["optionId"], &v["text"], &v["number"], &v["date"]) {
            (Json::String(o), ..) => o.clone(),
            (_, Json::String(t), ..) => t.clone(),
            (_, _, Json::Number(n), _) => number_text(n.as_f64().unwrap_or_default()),
            (.., Json::String(d)) => d.clone(),
            _ => continue,
        };
        project_values.insert(field.to_string(), value);
    }
    let pair = |n: &Json| Some((n["number"].as_u64()?, n["id"].as_str()?.to_string()));
    let local = resp
        .pointer("/data/repository")
        .and_then(Json::as_object)
        .into_iter()
        .flatten()
        .filter_map(|(k, v)| {
            let n: u64 = k.strip_prefix("ref")?.parse().ok()?;
            Some((n.to_string(), v["id"].as_str()?.to_string()))
        });
    let refs = local.chain(parse_foreign_refs(resp, slug)).collect();
    Ok(IssueFields {
        issue_id: issue["id"]
            .as_str()
            .context("issue without an id")?
            .to_string(),
        project_id,
        item_id: item.and_then(|i| i["id"].as_str()).map(String::from),
        labels: strs(issue, "/labels/nodes", "name"),
        assignees: strs(issue, "/assignees/nodes", "login"),
        milestone: issue
            .pointer("/milestone/title")
            .and_then(Json::as_str)
            .map(String::from),
        issue_type: issue
            .pointer("/issueType/id")
            .and_then(Json::as_str)
            .map(String::from),
        parent: pair(&issue["parent"]),
        blocked_by: issue
            .pointer("/blockedBy/nodes")
            .and_then(Json::as_array)
            .into_iter()
            .flatten()
            .filter_map(|n| Some((issue_ref(n, slug)?, n["id"].as_str()?.to_string())))
            .collect(),
        project_values,
        refs,
    })
}

impl IssueFields {
    /// What `place` holds, as the ids devkit writes there.
    pub fn ids(&self, place: &Place) -> Vec<String> {
        match place {
            Place::Labels => self.labels.clone(),
            Place::Assignees => self.assignees.clone(),
            Place::Milestone => self.milestone.iter().cloned().collect(),
            Place::IssueType => self.issue_type.iter().cloned().collect(),
            Place::Parent => self.parent.iter().map(|(n, _)| n.to_string()).collect(),
            Place::BlockedBy => self.blocked_by.iter().map(|(r, _)| r.clone()).collect(),
            Place::Project => self.item_id.iter().map(|_| MEMBER.to_string()).collect(),
            Place::ProjectField { id, .. } => {
                self.project_values.get(id).cloned().into_iter().collect()
            }
            _ => Vec::new(),
        }
    }

    /// The fields' present values by field name, as names: an enum value's
    /// declared name where its id is declared, a `user` login's `[people]`
    /// alias, else what GitHub holds.
    pub fn current(
        &self,
        decls: &BTreeMap<String, FieldDecl>,
        people: &HashMap<String, Person>,
    ) -> Current {
        let mut out = BTreeMap::new();
        for (name, decl) in decls {
            let Some(place) = &decl.r#where else { continue };
            let names: Vec<String> = self
                .ids(place)
                .into_iter()
                .map(|id| match decl.r#type {
                    Some(FieldType::User) => alias_of(people, &id),
                    _ => value_name(decl, place, &id),
                })
                .collect();
            if !names.is_empty() {
                out.insert(name.clone(), names);
            }
        }
        Current(out)
    }
}

/// The `[people]` alias whose GitHub login is `login`, else `login`.
fn alias_of(people: &HashMap<String, Person>, login: &str) -> String {
    people
        .iter()
        .filter(|(_, p)| {
            p.github
                .as_deref()
                .is_some_and(|g| g.eq_ignore_ascii_case(login))
        })
        .map(|(alias, _)| alias)
        .min()
        .map_or_else(|| login.to_string(), Clone::clone)
}

/// Whether ids `a` and `b` name the same thing at `place`: GitHub matches
/// label names and logins ignoring case.
fn same_id(place: &Place, a: &str, b: &str) -> bool {
    match place {
        Place::Labels | Place::Assignees => a.eq_ignore_ascii_case(b),
        _ => a == b,
    }
}

/// The declared name of the value whose id is `id` at `place`, else `id`.
fn value_name(decl: &FieldDecl, place: &Place, id: &str) -> String {
    decl.values
        .iter()
        .find(|v| same_id(place, &v.id, id))
        .map_or_else(|| id.to_string(), |v| v.name.clone())
}

/// The ids a field's resolved values are written as.
pub fn written_ids(place: &Place, values: &[Value]) -> Vec<String> {
    values
        .iter()
        .map(|v| match (place, v) {
            (Place::Project, _) => MEMBER.to_string(),
            (_, Value::Enum { id, .. } | Value::User { id, .. }) => id.clone(),
            (_, Value::Number(n)) => number_text(*n),
            (_, Value::Text(s) | Value::Date(s) | Value::Issue(s)) => s.clone(),
        })
        .collect()
}

/// Set the issue's type, or clear it with `None`.
pub fn issue_type_mutation(issue_id: &str, type_id: Option<&str>) -> String {
    format!(
        "mutation {{ updateIssueIssueType(input: {{issueId: {i}, issueTypeId: {t}}}) {{ issue {{ id }} }} }}",
        i = Json::from(issue_id),
        t = type_id.map_or(Json::Null, Json::from),
    )
}

/// Make `child` a sub-issue of `parent`; with `replace`, moving it from any
/// other parent, else failing while it has one.
pub fn add_sub_issue_mutation(parent: &str, child: &str, replace: bool) -> String {
    format!(
        "mutation {{ addSubIssue(input: {{issueId: {p}, subIssueId: {c}, replaceParent: {replace}}}) {{ issue {{ id }} }} }}",
        p = Json::from(parent),
        c = Json::from(child),
    )
}

/// Take `child` out of `parent`'s sub-issues.
pub fn remove_sub_issue_mutation(parent: &str, child: &str) -> String {
    format!(
        "mutation {{ removeSubIssue(input: {{issueId: {p}, subIssueId: {c}}}) {{ issue {{ id }} }} }}",
        p = Json::from(parent),
        c = Json::from(child),
    )
}

/// Mark `issue` blocked by `blocker`, or with `add` false, no longer.
pub fn blocked_by_mutation(issue: &str, blocker: &str, add: bool) -> String {
    format!(
        "mutation {{ {m}(input: {{issueId: {i}, blockingIssueId: {b}}}) {{ issue {{ id }} }} }}",
        m = if add {
            "addBlockedBy"
        } else {
            "removeBlockedBy"
        },
        i = Json::from(issue),
        b = Json::from(blocker),
    )
}

/// Set a project item's text, number or date field.
pub fn set_value_mutation(
    project: &str,
    item: &str,
    field: &str,
    ty: FieldType,
    raw: &str,
) -> Result<String> {
    let value = match ty {
        FieldType::Number => format!(
            "number: {}",
            raw.parse::<f64>()
                .ok()
                .filter(|n| n.is_finite())
                .map(number_text)
                .with_context(|| format!("`{raw}` is not a number"))?
        ),
        FieldType::Date => format!("date: {}", Json::from(raw)),
        FieldType::String => format!("text: {}", Json::from(raw)),
        other => bail!("a project field cannot hold a `{}` value", other.as_str()),
    };
    Ok(format!(
        "mutation {{ updateProjectV2ItemFieldValue(input: {{projectId: {p}, itemId: {i}, fieldId: {f}, value: {{{value}}}}}) {{ projectV2Item {{ id }} }} }}",
        p = Json::from(project),
        i = Json::from(item),
        f = Json::from(field),
    ))
}

/// Clear a project item's field.
pub fn clear_value_mutation(project: &str, item: &str, field: &str) -> String {
    format!(
        "mutation {{ clearProjectV2ItemFieldValue(input: {{projectId: {p}, itemId: {i}, fieldId: {f}}}) {{ projectV2Item {{ id }} }} }}",
        p = Json::from(project),
        i = Json::from(item),
        f = Json::from(field),
    )
}

/// Remove the issue's item from the project.
pub fn delete_item_mutation(project: &str, item: &str) -> String {
    format!(
        "mutation {{ deleteProjectV2Item(input: {{projectId: {p}, itemId: {i}}}) {{ deletedItemId }} }}",
        p = Json::from(project),
        i = Json::from(item),
    )
}

/// Fail on any error in a mutation's response, a scope error with its
/// remedy: a mutation that names an id GitHub cannot resolve did not take.
pub(super) fn check_mutation(resp: &Json, source: TokenSource) -> Result<()> {
    if let Some(e) = scope_error(resp, source) {
        return Err(e);
    }
    match resp["errors"].as_array().and_then(|e| e.first()) {
        Some(e) => Err(crate::github::graphql_failure(
            e,
            "GitHub refused the write",
            source,
        )),
        None => Ok(()),
    }
}

/// The scope remedy for a failure `gh` reported as missing scopes.
fn with_scope_remedy(e: anyhow::Error, source: TokenSource) -> anyhow::Error {
    let e = match crate::cmd::failed_stderr(&e) {
        Some(stderr) => anyhow::anyhow!("`gh api graphql` failed: {}", stderr.trim()),
        None => e,
    };
    let text = format!("{e:#}");
    if !(text.contains("INSUFFICIENT_SCOPES") || text.contains("required scopes")) {
        return e;
    }
    e.context(scope_remedy(source))
}

/// The create's payload, with `milestone` the milestone's number.
pub fn create_body(
    title: &str,
    body: &str,
    labels: &[String],
    assignees: &[String],
    milestone: Option<u64>,
) -> Json {
    let mut out = json!({ "title": title, "body": body });
    if !labels.is_empty() {
        out["labels"] = json!(labels);
    }
    if !assignees.is_empty() {
        out["assignees"] = json!(assignees);
    }
    if let Some(number) = milestone {
        out["milestone"] = json!(number);
    }
    out
}

/// Whether GitHub's create takes what a field writes at `place`.
fn create_takes(place: &Place) -> bool {
    matches!(place, Place::Labels | Place::Assignees | Place::Milestone)
}

/// The ids `fields` writes at `place`.
fn ids_at(fields: Fields<'_>, place: &Place) -> Vec<String> {
    let decls = fields.decls;
    fields
        .resolved
        .fields
        .iter()
        .filter(|(name, _)| decls.get(*name).and_then(|d| d.r#where.as_ref()) == Some(place))
        .flat_map(|(_, values)| written_ids(place, values))
        .collect()
}

fn number(id: &str) -> Result<u64> {
    id.parse()
        .with_context(|| format!("`{id}` is not a GitHub issue number"))
}

/// Split `decls` into the places a project item holds and every other place.
fn split_decls(
    decls: &BTreeMap<String, FieldDecl>,
) -> (BTreeMap<String, FieldDecl>, BTreeMap<String, FieldDecl>) {
    let (own, project): (BTreeMap<_, _>, BTreeMap<_, _>) = decls
        .iter()
        .map(|(name, d)| (name.clone(), d.clone()))
        .partition(|(_, d)| {
            !matches!(d.r#where, Some(Place::Project | Place::ProjectField { .. }))
        });
    (own, project)
}

/// Take the project's item and field values from `project`, a read of the
/// same issue on the project owner's token, into `own`.
fn merge_project_read(own: IssueFields, project: IssueFields) -> IssueFields {
    IssueFields {
        project_id: project.project_id,
        item_id: project.item_id,
        project_values: project.project_values,
        ..own
    }
}

/// The ticket fields and text of issues in `repo`, with project fields on
/// `project`.
pub struct GithubFieldWriter {
    repo: Repo,
    api: Api,
    project: Option<ProjectRef>,
    board: Option<Api>,
}

impl GithubFieldWriter {
    pub fn new(repo: Repo, project: Option<ProjectRef>) -> Self {
        let api = Api::for_repo(&repo);
        let board = project.as_ref().map(|p| board_api(&repo, p));
        GithubFieldWriter {
            repo,
            api,
            project,
            board,
        }
    }

    /// The API that reads and writes the project, with its owner's token.
    fn board(&self) -> &Api {
        self.board.as_ref().unwrap_or(&self.api)
    }

    fn query(&self, api: &Api, query: &str) -> Result<Json> {
        let source = api.token_source();
        let resp = api
            .graphql_or_gh(query, Api::graphql_value)
            .map_err(|e| with_scope_remedy(e, source))?;
        super::github_status::check(&resp, source)?;
        Ok(resp)
    }

    fn mutate(&self, api: &Api, query: &str) -> Result<Json> {
        let source = api.token_source();
        let resp = api
            .graphql_or_gh(query, Api::graphql_value)
            .map_err(|e| with_scope_remedy(e, source))?;
        check_mutation(&resp, source)?;
        Ok(resp)
    }

    /// Read what issue `number`'s declared places hold, resolving the node
    /// ids of the issues `resolved` names as parent or blockers.
    fn read_fields(
        &self,
        number: u64,
        decls: &BTreeMap<String, FieldDecl>,
        resolved: Option<&Resolved>,
    ) -> Result<IssueFields> {
        let mut refs = BTreeSet::new();
        for (name, values) in resolved.map(|r| &r.fields).into_iter().flatten() {
            if matches!(
                decls.get(name).and_then(|d| d.r#where.as_ref()),
                Some(Place::Parent | Place::BlockedBy)
            ) {
                refs.extend(values.iter().map(Value::name));
            }
        }
        let api_for_ref = |key: &String| match super::github::parse_ticket_key(key) {
            Some((slug, _)) => Api::for_repo(&Repo {
                host: self.repo.host.clone(),
                slug: slug.to_string(),
            }),
            None => Api::for_repo(&self.repo),
        };
        let (same, other): (Vec<&String>, Vec<&String>) = refs
            .iter()
            .partition(|r| r.parse::<u64>().is_ok() || api_for_ref(r).same_token(&self.api));
        let same: BTreeSet<String> = same.into_iter().cloned().collect();
        let slug = &self.repo.slug;
        let (own, project_decls) = split_decls(decls);
        let mut fields = if self.board().same_token(&self.api) || project_decls.is_empty() {
            let resp = self.query(
                &self.api,
                &read_query(slug, number, decls, self.project.as_ref(), &same),
            )?;
            parse_read(&resp, slug)?
        } else {
            let resp = self.query(&self.api, &read_query(slug, number, &own, None, &same))?;
            let own = parse_read(&resp, slug)?;
            let project = self
                .query(
                    self.board(),
                    &read_query(
                        slug,
                        number,
                        &project_decls,
                        self.project.as_ref(),
                        &BTreeSet::new(),
                    ),
                )
                .and_then(|resp| parse_read(&resp, slug))
                .with_context(|| {
                    format!(
                        "reading the [github] project fields of {slug}#{number} with the token for the project's owner"
                    )
                })?;
            merge_project_read(own, project)
        };
        for (api, positions) in by_token(other.iter().map(|key| api_for_ref(key))) {
            let group: Vec<&String> = positions.iter().map(|&i| other[i]).collect();
            let resp = self.query(&api, &foreign_refs_query(&group))?;
            fields
                .refs
                .extend(parse_foreign_refs(&resp, &self.repo.slug));
        }
        Ok(fields)
    }

    /// Write every field in `resolved` and every `--none` clear onto issue
    /// `number`, which held `before`, skipping the fields `skip` names.
    /// Returns each field that did not take, with why.
    fn apply(
        &self,
        number: u64,
        decls: &BTreeMap<String, FieldDecl>,
        resolved: &Resolved,
        before: &IssueFields,
        skip: &BTreeSet<String>,
    ) -> Vec<(String, anyhow::Error)> {
        let mut failed = Vec::new();
        let mut item = before.item_id.clone();
        let names: BTreeSet<&String> = resolved.fields.keys().chain(&resolved.nones).collect();
        for name in names.into_iter().filter(|n| !skip.contains(*n)) {
            let Some(decl) = decls.get(name) else {
                continue;
            };
            let Some(place) = &decl.r#where else { continue };
            let values = resolved
                .fields
                .get(name)
                .map(Vec::as_slice)
                .unwrap_or_default();
            let want = written_ids(place, values);
            if let Err(e) = self.write(number, decl, place, &want, before, &mut item) {
                failed.push((name.clone(), e));
            }
        }
        failed
    }

    fn ensure_item(
        &self,
        before: &IssueFields,
        item: &mut Option<String>,
    ) -> Result<(String, String)> {
        let project = before
            .project_id
            .clone()
            .context("no Projects v2 project to write to: set [github] project")?;
        if let Some(i) = item {
            return Ok((project, i.clone()));
        }
        let added = parse_added_item(
            &self.mutate(self.board(), &add_item_mutation(&project, &before.issue_id))?,
        )?;
        *item = Some(added.clone());
        Ok((project, added))
    }

    /// Send a write to issue `number`, at `tail` under its path.
    fn send(&self, method: Method, number: u64, tail: &str, body: &Json) -> Result<Json> {
        let slug = &self.repo.slug;
        let path = format!("{}{tail}", issue_path(slug, number));
        self.api
            .rest(method, &path, Some(body))?
            .with_context(|| format!("issue #{number} was not found in {slug}"))
    }

    /// Refuse a label the repository lacks: GitHub creates a label that a
    /// write names and the repository does not have.
    fn ensure_label(&self, name: &str) -> Result<()> {
        let slug = &self.repo.slug;
        let path = format!("/repos/{slug}/labels/{}", encode(name));
        self.api
            .rest(Method::GET, &path, None)?
            .map(|_| ())
            .with_context(|| format!("label `{name}` was not found in {slug}"))
    }

    /// The number of the open milestone titled `title`, which GitHub's writes
    /// take in place of the title.
    fn milestone_number(&self, title: &str) -> Result<u64> {
        let slug = &self.repo.slug;
        rest_pages(&self.api, &format!("/repos/{slug}/milestones?state=open"))?
            .iter()
            .find(|m| {
                m["title"]
                    .as_str()
                    .is_some_and(|t| t.eq_ignore_ascii_case(title))
            })
            .and_then(|m| m["number"].as_u64())
            .with_context(|| format!("open milestone `{title}` was not found in {slug}"))
    }

    fn ticket(&self, number: u64, link: String, held: Option<IssueFields>) -> Ticket {
        Ticket {
            id: number.to_string(),
            key: ticket_key(&self.repo.slug, number),
            link,
            title: None,
            archived: false,
            held: Held::Github(held.map(Box::new)),
        }
    }

    fn node(&self, before: &IssueFields, issue: &str) -> Result<String> {
        before
            .refs
            .get(issue)
            .cloned()
            .with_context(|| match issue.parse::<u64>() {
                Ok(n) => format!("issue #{n} was not found in [github] issues_repo"),
                Err(_) => format!("issue {issue} was not found"),
            })
    }

    fn write(
        &self,
        number: u64,
        decl: &FieldDecl,
        place: &Place,
        want: &[String],
        before: &IssueFields,
        item: &mut Option<String>,
    ) -> Result<()> {
        let have = before.ids(place);
        let added: Vec<&String> = want
            .iter()
            .filter(|w| !have.iter().any(|h| same_id(place, h, w)))
            .collect();
        let removed: Vec<&String> = have
            .iter()
            .filter(|h| !want.iter().any(|w| same_id(place, h, w)))
            .collect();
        match place {
            Place::Labels => {
                for a in &added {
                    self.ensure_label(a)?;
                }
                if !added.is_empty() {
                    self.send(Method::POST, number, "/labels", &json!({ "labels": added }))?;
                }
                for r in &removed {
                    // A 404 is a label the issue lost since it was read.
                    let issue = issue_path(&self.repo.slug, number);
                    let path = format!("{issue}/labels/{}", encode(r));
                    self.api.rest(Method::DELETE, &path, None)?;
                }
            }
            Place::Assignees => {
                for (method, logins) in [(Method::POST, &added), (Method::DELETE, &removed)] {
                    if !logins.is_empty() {
                        let body = json!({ "assignees": logins });
                        self.send(method, number, "/assignees", &body)?;
                    }
                }
            }
            Place::Milestone => {
                if have.first() != want.first() {
                    let milestone = want.first().map(|m| self.milestone_number(m)).transpose()?;
                    let body = json!({ "milestone": milestone });
                    self.send(Method::PATCH, number, "", &body)?;
                }
            }
            Place::IssueType => {
                if have.first() != want.first() {
                    self.mutate(
                        &self.api,
                        &issue_type_mutation(&before.issue_id, want.first().map(String::as_str)),
                    )?;
                }
            }
            Place::Parent => match (want.first(), &before.parent) {
                (Some(w), Some((n, _))) if *w == n.to_string() => {}
                (Some(w), _) => {
                    let parent = self.node(before, w)?;
                    self.mutate(
                        &self.api,
                        &add_sub_issue_mutation(&parent, &before.issue_id, true),
                    )?;
                }
                (None, Some((_, parent))) => {
                    self.mutate(
                        &self.api,
                        &remove_sub_issue_mutation(parent, &before.issue_id),
                    )?;
                }
                (None, None) => {}
            },
            Place::BlockedBy => {
                for a in &added {
                    let blocker = self.node(before, a)?;
                    self.mutate(
                        &self.api,
                        &blocked_by_mutation(&before.issue_id, &blocker, true),
                    )?;
                }
                for r in &removed {
                    let blocker = before
                        .blocked_by
                        .iter()
                        .find(|(b, _)| b == *r)
                        .map(|(_, id)| id.clone())
                        .context("a blocker without a node id")?;
                    self.mutate(
                        &self.api,
                        &blocked_by_mutation(&before.issue_id, &blocker, false),
                    )?;
                }
            }
            Place::Project => match (want.is_empty(), item.clone()) {
                (false, _) => {
                    self.ensure_item(before, item)?;
                }
                (true, Some(i)) => {
                    let project = before.project_id.clone().context("no project id")?;
                    self.mutate(self.board(), &delete_item_mutation(&project, &i))?;
                    *item = None;
                }
                (true, None) => {}
            },
            Place::ProjectField { id: field, .. } => {
                if have.first() == want.first() && item.is_some() {
                    return Ok(());
                }
                match want.first() {
                    Some(v) => {
                        let (project, item) = self.ensure_item(before, item)?;
                        let q = match decl.r#type {
                            Some(FieldType::Enum) => set_field_mutation(&project, &item, field, v),
                            Some(ty) => set_value_mutation(&project, &item, field, ty, v)?,
                            None => bail!("the field has no `type`"),
                        };
                        self.mutate(self.board(), &q)?;
                    }
                    None => {
                        if let Some(i) = item.clone() {
                            let project = before.project_id.clone().context("no project id")?;
                            self.mutate(self.board(), &clear_value_mutation(&project, &i, field))?;
                        }
                    }
                }
            }
            other => bail!("`{}` is not a place on GitHub issues", other.label()),
        }
        Ok(())
    }

    /// Each field of `resolved` whose read-back `after` differs from what was
    /// written, with what it reads as. A list compares as a set, and a
    /// `--none` field must read empty.
    pub fn verify(
        decls: &BTreeMap<String, FieldDecl>,
        resolved: &Resolved,
        after: &IssueFields,
    ) -> Vec<(String, String)> {
        let mut out = Vec::new();
        for name in resolved.fields.keys().chain(&resolved.nones) {
            let Some(decl) = decls.get(name) else {
                continue;
            };
            let Some(place) = &decl.r#where else { continue };
            let values = resolved
                .fields
                .get(name)
                .map(Vec::as_slice)
                .unwrap_or_default();
            let want = written_ids(place, values);
            let have = after.ids(place);
            let covers = |a: &[String], b: &[String]| {
                a.iter().all(|x| b.iter().any(|y| same_id(place, x, y)))
            };
            if !(covers(&want, &have) && covers(&have, &want)) {
                let reads: Vec<String> =
                    have.iter().map(|id| value_name(decl, place, id)).collect();
                let reads = if reads.is_empty() {
                    "nothing".to_string()
                } else {
                    reads.join(", ")
                };
                out.push((name.clone(), reads));
            }
        }
        out
    }

    /// Write the fields other than those `skip` holds for onto issue
    /// `number`, which held `before` (or is read first when `None`), then
    /// read it back.
    fn settle(
        &self,
        number: u64,
        fields: Fields<'_>,
        before: Option<IssueFields>,
        skip: impl Fn(&str) -> bool,
    ) -> Vec<NotTaken> {
        let Fields { decls, resolved } = fields;
        let named: Vec<&String> = resolved.fields.keys().chain(&resolved.nones).collect();
        let skipped: BTreeSet<String> = named
            .iter()
            .filter(|n| skip(n))
            .map(|n| n.to_string())
            .collect();
        let to_write: Vec<&String> = named
            .iter()
            .copied()
            .filter(|n| !skipped.contains(*n))
            .collect();
        let mut out = Vec::new();
        let mut failed = BTreeSet::new();
        if !to_write.is_empty() {
            let before = match before {
                Some(before) => Ok(before),
                None => self.read_fields(number, decls, Some(resolved)),
            };
            match before {
                Ok(before) => {
                    for (field, e) in self.apply(number, decls, resolved, &before, &skipped) {
                        let hint = decls
                            .get(&field)
                            .and_then(|d| stale_hint(TrackerKind::Github, &field, d, &e));
                        let error = match hint {
                            Some(hint) => anyhow!("{e:#}; {hint}"),
                            None => e,
                        };
                        failed.insert(field.clone());
                        out.push(NotTaken::Failed { field, error });
                    }
                }
                Err(e) => {
                    for field in to_write {
                        failed.insert(field.clone());
                        out.push(NotTaken::Failed {
                            field: field.clone(),
                            error: anyhow!("not written, reading issue #{number} failed: {e:#}"),
                        });
                    }
                }
            }
        }
        if named.iter().all(|n| failed.contains(*n)) {
            return out;
        }
        match self.read_fields(number, decls, None) {
            Ok(after) => out.extend(
                Self::verify(decls, resolved, &after)
                    .into_iter()
                    .filter(|(field, _)| !failed.contains(field))
                    .map(|(field, reads)| NotTaken::Differs { field, reads }),
            ),
            Err(e) => out.push(NotTaken::Unread(e.context(format!(
                "issue #{number} could not be read back to confirm its fields"
            )))),
        }
        out
    }
}

impl TicketWriter for GithubFieldWriter {
    /// Makes no request without `fields`: an issue's text is replaced by its
    /// number alone.
    fn read(&self, id: &str, fields: Option<Fields<'_>>) -> Result<Ticket> {
        let number = number(id)?;
        let held = fields
            .map(|f| self.read_fields(number, f.decls, Some(f.resolved)))
            .transpose()?;
        let link = format!(
            "https://{}/{}/issues/{number}",
            self.repo.host, self.repo.slug
        );
        Ok(self.ticket(number, link, held))
    }

    fn create(
        &self,
        title: &str,
        body: &str,
        fields: Fields<'_>,
    ) -> std::result::Result<Created, CreateError> {
        let slug = &self.repo.slug;
        let labels = ids_at(fields, &Place::Labels);
        let assignees = ids_at(fields, &Place::Assignees);
        let milestone = labels
            .iter()
            .try_for_each(|l| self.ensure_label(l))
            .and_then(|()| {
                ids_at(fields, &Place::Milestone)
                    .first()
                    .map(|m| self.milestone_number(m))
                    .transpose()
            })
            .map_err(CreateError::RepeatSafe)?;
        let payload = create_body(title, body, &labels, &assignees, milestone);
        let maybe_filed = |error| CreateError::MaybeFiled {
            place: slug.clone(),
            error,
        };
        let sent = self.api.rest(
            Method::POST,
            &format!("/repos/{slug}/issues"),
            Some(&payload),
        );
        let issue = match sent {
            Ok(Some(issue)) => issue,
            Ok(None) => {
                return Err(CreateError::RepeatSafe(anyhow!(
                    "GitHub has no repository {slug} that takes issues from this account"
                )));
            }
            Err(e) if refused(&e) => {
                return Err(CreateError::RepeatSafe(
                    e.context(format!("no issue was filed in {slug}")),
                ));
            }
            Err(e) => return Err(maybe_filed(e)),
        };
        let url = issue["html_url"]
            .as_str()
            .context("GitHub's answer names no issue URL")
            .map_err(maybe_filed)?;
        match parse_issue_url(url, &self.repo.host) {
            Some((repo, number)) if repo.eq_ignore_ascii_case(slug) => Ok(Created {
                ticket: self.ticket(number, url.to_string(), None),
                origin: Origin::This,
            }),
            _ => Err(CreateError::Elsewhere {
                url: url.to_string(),
                error: anyhow!("that is outside this project's issues repository, {slug}"),
            }),
        }
    }

    fn finish(&self, ticket: Ticket, fields: Fields<'_>) -> Vec<NotTaken> {
        let number = match number(&ticket.id) {
            Ok(number) => number,
            Err(e) => return vec![NotTaken::Unread(e)],
        };
        self.settle(number, fields, None, |name| {
            let place = fields.decls.get(name).and_then(|d| d.r#where.as_ref());
            place.is_some_and(create_takes)
        })
    }

    fn edit(&self, before: Ticket, text: Text<'_>, fields: Fields<'_>) -> Result<Edited> {
        let mut ticket = before;
        let number = number(&ticket.id)?;
        let mut patch = Map::new();
        for (key, value) in [("title", text.title), ("body", text.body)] {
            if let Some(value) = value {
                patch.insert(key.into(), json!(value));
            }
        }
        if !patch.is_empty() {
            let issue = self
                .send(Method::PATCH, number, "", &Json::Object(patch))
                .with_context(|| format!("editing issue #{number}"))?;
            if let Some(url) = issue["html_url"].as_str() {
                ticket.link = url.to_string();
            }
        }
        let held = match &mut ticket.held {
            Held::Github(held) => held.take().map(|h| *h),
            Held::Linear { .. } => None,
        };
        let not_taken = self.settle(number, fields, held, |_| false);
        Ok(Edited { ticket, not_taken })
    }

    fn repeats_safely(&self) -> bool {
        false
    }
}

#[cfg(test)]
mod tests {
    use devkit_config::Config;

    use super::*;
    use crate::tracker::fixture;

    #[test]
    fn create_body_sends_only_the_fields_given() {
        let bare = create_body("t", "b", &[], &[], None);
        assert_eq!(bare, json!({ "title": "t", "body": "b" }));

        let full = create_body(
            "t",
            "b",
            &["bug".to_string()],
            &["lev".to_string()],
            Some(7),
        );
        assert_eq!(
            full,
            json!({
                "title": "t",
                "body": "b",
                "labels": ["bug"],
                "assignees": ["lev"],
                "milestone": 7,
            })
        );
    }

    fn decls() -> BTreeMap<String, FieldDecl> {
        Config::parse(
            r#"
[ticket.fields.github.labels]
type = "string"
list = true
where = "labels"
[ticket.fields.github.assignee]
type = "user"
where = "assignees"
[ticket.fields.github.milestone]
type = "string"
where = "milestone"
[ticket.fields.github.type]
type = "enum"
where = "issue_type"
values = [{ name = "Bug", id = "IT_bug" }]
[ticket.fields.github.parent]
type = "issue"
where = "parent"
[ticket.fields.github.blocked_by]
type = "issue"
list = true
where = "blocked_by"
[ticket.fields.github.priority]
type = "enum"
where = { project_field = "PVTSSF_p", name = "Priority" }
values = [{ name = "P0", id = "opt_p0" }, { name = "P1", id = "opt_p1" }]
[ticket.fields.github.estimate]
type = "number"
where = { project_field = "PVTF_e", name = "Estimate" }
"#,
        )
        .unwrap()
        .ticket
        .fields
        .github
    }

    #[test]
    fn foreign_refs_query_names_each_ticket_repository_and_no_other() {
        let app = "acme/app#7".to_string();
        let lib = "acme/lib#8".to_string();
        let q = foreign_refs_query(&[&app, &lib]);
        assert!(q.contains("repository(owner: \"acme\", name: \"app\") { issue(number: 7)"));
        assert!(q.contains("repository(owner: \"acme\", name: \"lib\") { issue(number: 8)"));
        assert_eq!(q.matches("repository(owner:").count(), 2);
    }

    #[test]
    fn parse_foreign_refs_maps_each_ticket_key_to_its_node_id() {
        let resp = json!({"data": {
            "xref0": {"issue": {"id": "I_7", "number": 7, "repository": {"nameWithOwner": "acme/app"}}},
            "xref1": {"issue": {"id": "I_8", "number": 8, "repository": {"nameWithOwner": "acme/lib"}}}
        }});
        assert_eq!(
            parse_foreign_refs(&resp, "o/r"),
            BTreeMap::from([
                ("acme/app#7".to_string(), "I_7".to_string()),
                ("acme/lib#8".to_string(), "I_8".to_string()),
            ])
        );
    }

    #[test]
    fn read_query_reads_labels_assignees_milestone_type_parent_blockers_and_the_project_item() {
        let project = ProjectRef {
            owner: Some("org".into()),
            number: 3,
        };
        let q = read_query(
            "o/r",
            42,
            &decls(),
            Some(&project),
            &BTreeSet::from(["12".to_string()]),
        );
        for part in [
            "repository(owner: \"o\", name: \"r\")",
            "issue(number: 42)",
            "labels(first: 100)",
            "assignees(first: 100)",
            "milestone { title }",
            "issueType { id name }",
            "parent { id number }",
            "blockedBy(first: 100)",
            "projectItems(first: 100",
            "ProjectV2ItemFieldSingleSelectValue { optionId",
            "ref12: issue(number: 12) { id }",
            "repositoryOwner(login: \"org\")",
            "projectV2(number: 3)",
        ] {
            assert!(q.contains(part), "missing {part}: {q}");
        }
        let bare = read_query(
            "o/r",
            42,
            &BTreeMap::new(),
            Some(&project),
            &BTreeSet::new(),
        );
        assert!(
            !bare.contains("labels")
                && !bare.contains("projectItems")
                && !bare.contains("repositoryOwner"),
            "only what is declared: {bare}"
        );
    }

    #[test]
    fn parse_read_maps_project_field_options_back_to_value_ids() {
        let r = parse_read(&fixture("github_fields_read.json"), "o/r").unwrap();
        assert_eq!(r.issue_id, "I_42");
        assert_eq!(
            r.item_id.as_deref(),
            Some("PVTI_3"),
            "the configured project's item"
        );
        assert_eq!(r.project_values["PVTSSF_p"], "opt_p1");
        assert_eq!(r.project_values["PVTF_e"], "3");
        assert_eq!(r.labels, ["bug", "enhancement"]);
        assert_eq!(r.parent, Some((12, "I_12".into())));
        assert_eq!(r.blocked_by, [("13".into(), "I_13".into())]);
        assert_eq!(r.refs["14"], "I_14");
        let d = decls();
        let current = r.current(&d, &HashMap::new());
        assert_eq!(current.0["priority"], ["P1"]);
        assert_eq!(current.0["type"], ["Bug"]);
        assert_eq!(current.0["milestone"], ["v1.0"]);
    }

    #[test]
    fn blocked_by_and_parent_mutations_carry_node_ids() {
        let add = blocked_by_mutation("I_42", "I_13", true);
        assert!(
            add.starts_with("mutation")
                && add.contains(
                    "addBlockedBy(input: {issueId: \"I_42\", blockingIssueId: \"I_13\"})"
                ),
            "{add}"
        );
        assert!(blocked_by_mutation("I_42", "I_13", false).contains("removeBlockedBy("));
        let parent = add_sub_issue_mutation("I_12", "I_42", true);
        assert!(
            parent.contains(
                "addSubIssue(input: {issueId: \"I_12\", subIssueId: \"I_42\", replaceParent: true})"
            ),
            "{parent}"
        );
        assert!(remove_sub_issue_mutation("I_12", "I_42").contains("removeSubIssue("));
        assert!(issue_type_mutation("I_42", None).contains("issueTypeId: null"));
        let n = set_value_mutation("P", "I", "F", FieldType::Number, "3").unwrap();
        assert!(n.contains("value: {number: 3}"), "{n}");
        assert!(set_value_mutation("P", "I", "F", FieldType::User, "x").is_err());
    }

    #[test]
    fn verify_compares_lists_as_sets_and_names_what_reads_back() {
        let d = decls();
        let resolved = Resolved {
            fields: BTreeMap::from([
                ("labels".to_string(), vec![
                    Value::Text("enhancement".into()),
                    Value::Text("bug".into()),
                ]),
                ("priority".to_string(), vec![Value::Enum {
                    name: "P0".into(),
                    id: "opt_p0".into(),
                }]),
            ]),
            nones: BTreeSet::from(["milestone".to_string()]),
        };
        let after = parse_read(&fixture("github_fields_read.json"), "o/r").unwrap();
        let bad = GithubFieldWriter::verify(&d, &resolved, &after);
        assert_eq!(bad, [
            ("priority".to_string(), "P1".to_string()),
            ("milestone".to_string(), "v1.0".to_string())
        ]);
    }

    #[test]
    fn a_label_reads_as_its_declared_name_ignoring_case() {
        let d = Config::parse(
            r#"
[ticket.fields.github.kind]
type = "enum"
list = true
where = "labels"
values = [{ name = "Defect", id = "bug" }, { name = "Feature", id = "enhancement" }]
"#,
        )
        .unwrap()
        .ticket
        .fields
        .github;
        let after = IssueFields {
            labels: vec!["Bug".into()],
            ..IssueFields::default()
        };
        assert_eq!(after.current(&d, &HashMap::new()).0["kind"], ["Defect"]);
        let resolved = Resolved {
            fields: BTreeMap::from([("kind".to_string(), vec![Value::Enum {
                name: "Feature".into(),
                id: "enhancement".into(),
            }])]),
            nones: BTreeSet::new(),
        };
        assert_eq!(GithubFieldWriter::verify(&d, &resolved, &after), [(
            "kind".to_string(),
            "Defect".to_string()
        )]);
    }

    #[test]
    fn split_decls_keeps_project_places_apart() {
        let (own, project) = split_decls(&decls());
        assert_eq!(project.keys().map(String::as_str).collect::<Vec<_>>(), [
            "estimate", "priority"
        ]);
        assert!(own.contains_key("labels") && own.contains_key("blocked_by"));
        assert!(!own.contains_key("priority") && !own.contains_key("estimate"));
    }

    #[test]
    fn merged_split_reads_match_one_combined_read() {
        let issue_labels = json!({ "nodes": [{ "name": "bug" }] });
        let items = json!({ "nodes": [{
            "id": "PVTI_1",
            "project": { "id": "PVT_1" },
            "fieldValues": { "nodes": [
                { "optionId": "opt_p1", "field": { "id": "PVTSSF_p" } },
                { "number": 3, "field": { "id": "PVTF_e" } }
            ] }
        }] });
        let combined = json!({ "data": {
            "repository": { "issue": { "id": "I_1", "labels": issue_labels, "projectItems": items } },
            "repositoryOwner": { "projectV2": { "id": "PVT_1" } }
        } });
        let own = json!({ "data": { "repository": { "issue": {
            "id": "I_1", "labels": issue_labels
        } } } });
        let project = json!({ "data": {
            "repository": { "issue": { "id": "I_1", "projectItems": items } },
            "repositoryOwner": { "projectV2": { "id": "PVT_1" } }
        } });
        assert_eq!(
            merge_project_read(
                parse_read(&own, "o/r").unwrap(),
                parse_read(&project, "o/r").unwrap()
            ),
            parse_read(&combined, "o/r").unwrap()
        );
    }
}
