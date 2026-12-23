//! Reading and writing an issue's status in a GitHub Projects v2 project.
//!
//! Split like `github.rs`: query builders and response parsers, tested over
//! recorded responses, and a networked [`GithubWriter`] over them.

use anyhow::{Context, Result, anyhow};
use devkit_config::{EventTransition, IssueEvent, ProjectRef};
use serde_json::Value;

use super::{
    status::{Outcome, Reopen, Standing, StatusWriter, Statuses, apply},
    tickets::CloseReason,
};
use crate::{
    forge::Repo,
    github::{Api, TokenSource},
};

/// The project's status field, read through `repositoryOwner`, which resolves
/// a user or an organization alike. A bare project number belongs to the
/// owner of `slug`.
pub(super) fn board_fields(slug: &str, project: &ProjectRef, field: &str) -> String {
    let repo_owner = slug.split_once('/').map_or(slug, |(o, _)| o);
    format!(
        r#"repositoryOwner(login: {po}) {{
    ... on ProjectV2Owner {{
      projectV2(number: {p}) {{
        id
        field(name: {f}) {{ ... on ProjectV2SingleSelectField {{ id options {{ id name }} }} }}
      }}
    }}
  }}"#,
        po = Value::from(project.owner.as_deref().unwrap_or(repo_owner)),
        p = project.number,
        f = Value::from(field),
    )
}

/// The API that reads and writes `project`, with the token of the project's own
/// owner, which may not own `repo`.
pub(super) fn board_api(repo: &Repo, project: &ProjectRef) -> Api {
    Api::for_owner(
        &repo.host,
        project.owner.as_deref().unwrap_or_else(|| repo.owner()),
    )
}

/// One query reading the project's status field alone.
pub fn board_query(slug: &str, project: &ProjectRef, field: &str) -> String {
    format!("query {{\n  {}\n}}", board_fields(slug, project, field))
}

/// One query reading the issue's node id, its item in each project, and the
/// configured project's status field.
pub fn status_query(slug: &str, issue: u64, project: &ProjectRef, field: &str) -> String {
    let (owner, name) = slug.split_once('/').unwrap_or((slug, ""));
    format!(
        r#"query {{
  repository(owner: {o}, name: {n}) {{
    issue(number: {issue}) {{
      id
      projectItems(first: 100, includeArchived: true) {{
        nodes {{
          id
          project {{ id number }}
          fieldValueByName(name: {f}) {{ ... on ProjectV2ItemFieldSingleSelectValue {{ name optionId }} }}
        }}
      }}
    }}
  }}
  {board}
}}"#,
        o = Value::from(owner),
        n = Value::from(name),
        f = Value::from(field),
        board = board_fields(slug, project, field),
    )
}

/// The configured project and its status field.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Board {
    pub project_id: String,
    pub field_id: String,
    pub options: Statuses,
}

/// What [`status_query`] read: everything a status write needs.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct StatusRead {
    pub issue_id: String,
    /// The issue's item in the configured project; `None` when the issue is
    /// not in it.
    pub item_id: Option<String>,
    /// The item's status, `None` when it has no item or the field is unset.
    pub current: Option<String>,
    pub board: Board,
}

impl Board {
    /// The id of the option named `to`, matched case-insensitively.
    pub fn option_id(&self, to: &str, field: &str) -> Result<&str> {
        self.options.id(to).with_context(|| {
            format!(
                "no option `{to}` in `{field}`; options: {}",
                self.options.names()
            )
        })
    }
}

fn str_at<'a>(v: &'a Value, pointer: &str) -> Option<&'a str> {
    v.pointer(pointer).and_then(Value::as_str)
}

/// The [`Board`] in a [`board_query`] or [`status_query`] response.
pub fn parse_board(resp: &Value, field: &str) -> Result<Board> {
    let project = resp
        .pointer("/data/repositoryOwner/projectV2")
        .filter(|p| !p.is_null())
        .context("no such Projects v2 project ([github] project), or the token cannot see it")?;
    let project_id = str_at(project, "/id").context("project without an id")?;
    let field_value = project
        .get("field")
        .filter(|f| !f.is_null())
        .with_context(|| format!("the project has no field `{field}` ([github] status_field)"))?;
    let field_id = str_at(field_value, "/id").with_context(|| {
        format!("`{field}` is not a single-select field ([github] status_field)")
    })?;
    Ok(Board {
        project_id: project_id.to_string(),
        field_id: field_id.to_string(),
        options: Statuses::from_nodes(&field_value["options"]),
    })
}

/// The [`StatusRead`] in a [`status_query`] response. Only the item in the
/// configured project counts: an issue in several projects has an item, and a
/// status, in each.
pub fn parse_status(resp: &Value, field: &str) -> Result<StatusRead> {
    let board = parse_board(resp, field)?;
    let issue = resp
        .pointer("/data/repository/issue")
        .filter(|i| !i.is_null())
        .context("the issue was not found in [github] issues_repo")?;
    let item = issue
        .pointer("/projectItems/nodes")
        .and_then(Value::as_array)
        .into_iter()
        .flatten()
        .find(|n| str_at(n, "/project/id") == Some(board.project_id.as_str()));
    Ok(StatusRead {
        issue_id: str_at(issue, "/id")
            .context("issue without an id")?
            .to_string(),
        item_id: item.and_then(|i| str_at(i, "/id")).map(String::from),
        current: item
            .and_then(|i| str_at(i, "/fieldValueByName/name"))
            .map(String::from),
        board,
    })
}

/// The error for a token without Projects access, naming the remedy for
/// where the token came from.
pub fn scope_remedy(source: TokenSource) -> anyhow::Error {
    match source {
        TokenSource::Env(var) => anyhow!(
            "the GitHub token in {var} lacks the `project` scope; reissue {var} with `project`"
        ),
        TokenSource::Stored(whose) => {
            let owner = whose.rsplit('/').next().unwrap_or(whose);
            anyhow!(
                "the GitHub token stored for {whose} cannot use projects; store one that can with `devkit auth github --token <token> --owner {owner}`"
            )
        }
        TokenSource::Gh | TokenSource::None => {
            anyhow!("the GitHub token lacks the `project` scope; run `gh auth refresh -s project`")
        }
    }
}

/// [`scope_remedy`] when `resp` reports missing scopes, else `None`.
pub fn scope_error(resp: &Value, source: TokenSource) -> Option<anyhow::Error> {
    let insufficient = resp["errors"]
        .as_array()?
        .iter()
        .any(|e| e["type"].as_str() == Some("INSUFFICIENT_SCOPES"));
    insufficient.then(|| scope_remedy(source))
}

/// Fail on a response's errors: a scope error with its remedy, or any error
/// but `NOT_FOUND`, which the parsers report as the config key at fault.
pub fn check(resp: &Value, source: TokenSource) -> Result<()> {
    if let Some(e) = scope_error(resp, source) {
        return Err(e);
    }
    let fatal = resp["errors"]
        .as_array()
        .into_iter()
        .flatten()
        .find(|e| e["type"].as_str() != Some("NOT_FOUND"));
    match fatal {
        Some(e) => Err(crate::github::graphql_failure(
            e,
            "GitHub GraphQL error",
            source,
        )),
        None => Ok(()),
    }
}

/// Add the issue `content_id` to the project as an item.
pub fn add_item_mutation(project_id: &str, content_id: &str) -> String {
    format!(
        "mutation {{ addProjectV2ItemById(input: {{projectId: {p}, contentId: {c}}}) {{ item {{ id }} }} }}",
        p = Value::from(project_id),
        c = Value::from(content_id),
    )
}

/// The new item's id from an [`add_item_mutation`] response.
pub fn parse_added_item(resp: &Value) -> Result<String> {
    str_at(resp, "/data/addProjectV2ItemById/item/id")
        .map(String::from)
        .context("adding the issue to [github] project returned no item")
}

/// Set the item's single-select field to the option `option_id`.
pub fn set_field_mutation(
    project_id: &str,
    item_id: &str,
    field_id: &str,
    option_id: &str,
) -> String {
    format!(
        "mutation {{ updateProjectV2ItemFieldValue(input: {{projectId: {p}, itemId: {i}, fieldId: {f}, value: {{singleSelectOptionId: {o}}}}}) {{ projectV2Item {{ id }} }} }}",
        p = Value::from(project_id),
        i = Value::from(item_id),
        f = Value::from(field_id),
        o = Value::from(option_id),
    )
}

/// One query reading issue `number`'s node id, which `closeIssue` takes.
pub fn issue_id_query(slug: &str, number: u64) -> String {
    let (owner, name) = slug.split_once('/').unwrap_or((slug, ""));
    format!(
        "query {{ repository(owner: {o}, name: {n}) {{ issue(number: {number}) {{ id }} }} }}",
        o = Value::from(owner),
        n = Value::from(name),
    )
}

/// The issue's node id in an [`issue_id_query`] response.
pub fn parse_issue_id(resp: &Value, slug: &str, number: u64) -> Result<String> {
    str_at(resp, "/data/repository/issue/id")
        .map(String::from)
        .with_context(|| format!("{slug}#{number} was not found, or the token cannot see it"))
}

/// Close the issue with node id `issue_id` for `reason`.
pub fn close_mutation(issue_id: &str, reason: CloseReason) -> String {
    let reason = match reason {
        CloseReason::Completed => "COMPLETED",
        CloseReason::NotPlanned => "NOT_PLANNED",
        CloseReason::Duplicate => "DUPLICATE",
    };
    format!(
        "mutation {{ closeIssue(input: {{issueId: {i}, stateReason: {reason}}}) {{ issue {{ state stateReason }} }} }}",
        i = Value::from(issue_id),
    )
}

/// The status of issues in `repo`, kept in `project`'s single-select `field`.
/// The project is needed only to move a status; closing an issue needs none.
pub struct GithubWriter {
    repo: Repo,
    /// For the project board.
    api: Api,
    /// For the issue alone.
    issues: Api,
    project: ProjectRef,
    field: String,
}

impl GithubWriter {
    pub fn new(repo: Repo, project: ProjectRef, field: String) -> Self {
        let api = board_api(&repo, &project);
        let issues = Api::for_repo(&repo);
        GithubWriter {
            repo,
            api,
            issues,
            project,
            field,
        }
    }

    fn read(&self, n: u64) -> Result<StatusRead> {
        let resp = send(
            &self.api,
            &status_query(&self.repo.slug, n, &self.project, &self.field),
        )?;
        let read = parse_status(&resp, &self.field);
        let hidden = resp
            .pointer("/data/repository/issue")
            .is_none_or(Value::is_null);
        if hidden && !self.api.same_token(&self.issues) {
            return read.with_context(|| {
                format!(
                    "the token for the project's owner cannot see {}#{n}",
                    self.repo.slug
                )
            });
        }
        read
    }
}

/// Send `query` with the host's token, or through `gh` when none resolves,
/// and fail on the errors [`check`] rejects.
pub(super) fn send(api: &Api, query: &str) -> Result<Value> {
    let resp = api.graphql_or_gh(query, Api::graphql_value)?;
    check(&resp, api.token_source())?;
    Ok(resp)
}

/// The issue number `id` names in `slug`: `65`, `#65` or `slug#65`. An
/// `owner/repo#65` of another repository is refused, so a write never lands
/// on the same number in the wrong repository.
pub fn number(id: &str, slug: &str) -> Result<u64> {
    let id = id.trim();
    let parsed = match id.strip_prefix('#').unwrap_or(id).parse() {
        Ok(n) => Some(n),
        Err(_) if id.contains('#') => super::github_tickets::key_number(id, slug),
        Err(_) => None,
    };
    parsed.with_context(|| format!("`{id}` is not an issue number of {slug}"))
}

impl StatusWriter for GithubWriter {
    fn move_status(
        &self,
        id: &str,
        event: IssueEvent,
        t: &EventTransition,
        reopen: Reopen,
    ) -> Result<Outcome> {
        let read = self.read(number(id, &self.repo.slug)?)?;
        apply(
            event,
            t,
            Standing::open(read.current.clone()),
            reopen,
            |to| self.write(&read, to),
        )
    }

    fn can_move(&self) -> Result<()> {
        Ok(())
    }

    fn check_events(&self, transitions: &[(IssueEvent, &EventTransition)]) -> Result<()> {
        let resp = send(
            &self.api,
            &board_query(&self.repo.slug, &self.project, &self.field),
        )?;
        let board = parse_board(&resp, &self.field)?;
        for (event, t) in transitions {
            for from in t.from.iter().filter(|f| !matches!(f.trim(), "" | "*")) {
                board
                    .option_id(from, &self.field)
                    .with_context(|| format!("[ticket.events.{event}] from"))?;
            }
            board
                .option_id(&t.to, &self.field)
                .with_context(|| format!("[ticket.events.{event}] to"))?;
        }
        Ok(())
    }

    fn close_covers(&self, _: CloseReason, _: IssueEvent, _: &EventTransition) -> Result<bool> {
        Ok(false)
    }

    fn close(&self, id: &str, reason: CloseReason) -> Result<()> {
        close_issue(&self.issues, &self.repo, id, reason)
    }
}

/// Close the issue `id` names in `repo`, through its open state alone.
pub(super) fn close_issue(api: &Api, repo: &Repo, id: &str, reason: CloseReason) -> Result<()> {
    let slug = &repo.slug;
    let number = number(id, slug)?;
    let issue_id = parse_issue_id(&send(api, &issue_id_query(slug, number))?, slug, number)?;
    send(api, &close_mutation(&issue_id, reason))
        .with_context(|| format!("closing {slug}#{number}"))?;
    Ok(())
}

impl GithubWriter {
    /// Set the issue's status to `to`, adding it to the project first when
    /// it has no item there.
    fn write(&self, read: &StatusRead, to: &str) -> Result<()> {
        let board = &read.board;
        let option = board.option_id(to, &self.field)?;
        let item = match &read.item_id {
            Some(item) => item.clone(),
            None => parse_added_item(&send(
                &self.api,
                &add_item_mutation(&board.project_id, &read.issue_id),
            )?)?,
        };
        send(
            &self.api,
            &set_field_mutation(&board.project_id, &item, &board.field_id, option),
        )?;
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::tracker::fixture;

    #[test]
    fn reads_the_configured_projects_item_only() {
        let r = parse_status(&fixture("github_status_two_projects.json"), "Status").unwrap();
        assert_eq!(
            (r.item_id.as_deref(), r.current.as_deref()),
            (Some("PVTI_3"), Some("Todo"))
        );
        assert_eq!(
            (r.issue_id.as_str(), r.board.project_id.as_str()),
            ("I_65", "PVT_3")
        );
        assert_eq!(r.board.field_id, "PVTSSF_status");
        assert_eq!(r.board.options.names(), "Todo, In progress, Done");
    }

    #[test]
    fn the_board_query_reads_the_project_alone() {
        let project = ProjectRef {
            owner: None,
            number: 3,
        };
        let q = board_query("me/repo", &project, "Status");
        assert!(
            q.contains("repositoryOwner(login: \"me\")") && !q.contains("issue("),
            "{q}"
        );
        let board = parse_board(&fixture("github_status_two_projects.json"), "Status").unwrap();
        assert_eq!(board.project_id, "PVT_3");
        let e = parse_board(&fixture("github_status_no_project.json"), "Status").unwrap_err();
        assert!(e.to_string().contains("[github] project"), "{e}");
    }

    #[test]
    fn an_issue_outside_the_project_has_no_item_and_no_status() {
        let r = parse_status(&fixture("github_status_no_item.json"), "Status").unwrap();
        assert_eq!((r.item_id, r.current), (None, None));
    }

    #[test]
    fn a_field_that_is_not_single_select_names_the_key() {
        let e =
            parse_status(&fixture("github_status_not_single_select.json"), "Status").unwrap_err();
        assert!(e.to_string().contains("[github] status_field"), "{e}");
    }

    #[test]
    fn a_missing_project_names_the_key() {
        let e = parse_status(&fixture("github_status_no_project.json"), "Status").unwrap_err();
        assert!(e.to_string().contains("[github] project"), "{e}");
    }

    #[test]
    fn insufficient_scopes_names_the_remedy_for_each_token_source() {
        let v = fixture("github_status_insufficient_scopes.json");
        let gh = scope_error(&v, TokenSource::Gh).unwrap().to_string();
        assert!(
            gh.contains("lacks the `project` scope") && gh.contains("gh auth refresh -s project"),
            "{gh}"
        );
        let env = scope_error(&v, TokenSource::Env("GH_TOKEN"))
            .unwrap()
            .to_string();
        assert!(
            env.contains("reissue GH_TOKEN") && !env.contains("gh auth refresh"),
            "{env}"
        );
        assert!(
            scope_error(&fixture("github_status_two_projects.json"), TokenSource::Gh).is_none()
        );
    }

    #[test]
    fn a_scope_error_wins_over_the_missing_data() {
        let e = check(
            &fixture("github_status_insufficient_scopes.json"),
            TokenSource::Gh,
        )
        .unwrap_err();
        assert!(e.to_string().contains("gh auth refresh -s project"), "{e}");
    }

    #[test]
    fn the_query_reads_the_named_owners_project() {
        let q = status_query(
            "me/repo",
            65,
            &ProjectRef {
                owner: Some("org".into()),
                number: 7,
            },
            "Status",
        );
        assert!(q.contains("repositoryOwner(login: \"org\")"), "{q}");
        assert!(
            q.contains("projectItems(first: 100"),
            "a full page of items: {q}"
        );
        assert!(
            q.contains("projectV2(number: 7)") && q.contains("issue(number: 65)"),
            "{q}"
        );
        let bare = status_query(
            "me/repo",
            65,
            &ProjectRef {
                owner: None,
                number: 3,
            },
            "Stage",
        );
        assert!(
            bare.contains("repositoryOwner(login: \"me\")") && bare.contains("\"Stage\""),
            "{bare}"
        );
    }

    #[test]
    fn options_resolve_case_insensitively_and_an_unknown_one_lists_them() {
        let r = parse_status(&fixture("github_status_two_projects.json"), "Status").unwrap();
        assert_eq!(
            r.board.option_id(" in PROGRESS", "Status").unwrap(),
            "opt_doing"
        );
        let e = r
            .board
            .option_id("Shipping", "Status")
            .unwrap_err()
            .to_string();
        assert!(
            e.contains("no option `Shipping` in `Status`") && e.contains("Todo, In progress, Done"),
            "{e}"
        );
    }

    #[test]
    fn close_issue_sends_state_reason_not_planned() {
        let m = close_mutation("I_65", CloseReason::NotPlanned);
        assert!(
            m.contains("closeIssue(input: {issueId: \"I_65\", stateReason: NOT_PLANNED})"),
            "{m}"
        );
        let m = close_mutation("I_65", CloseReason::Completed);
        assert!(m.contains("stateReason: COMPLETED"), "{m}");
    }

    #[test]
    fn close_issue_needs_no_project() {
        let q = issue_id_query("o/r", 65);
        assert!(
            q.contains("repository(owner: \"o\", name: \"r\")")
                && q.contains("issue(number: 65)")
                && !q.contains("projectV2"),
            "{q}"
        );
        let resp = serde_json::json!({ "data": { "repository": { "issue": { "id": "I_65" } } } });
        assert_eq!(parse_issue_id(&resp, "o/r", 65).unwrap(), "I_65");
        let gone = serde_json::json!({ "data": { "repository": { "issue": null } } });
        let e = parse_issue_id(&gone, "o/r", 65).unwrap_err().to_string();
        assert!(e.contains("o/r#65"), "{e}");
    }

    #[test]
    fn an_issue_number_reads_from_a_key() {
        assert_eq!(number("o/r#65", "o/r").unwrap(), 65);
        assert_eq!(number("O/R#65", "o/r").unwrap(), 65);
        assert_eq!(number(" #7", "o/r").unwrap(), 7);
        assert_eq!(number("12", "o/r").unwrap(), 12);
        assert!(number("o/r", "o/r").is_err());
        assert!(number("", "o/r").is_err());
    }

    #[test]
    fn an_issue_key_of_another_repository_is_refused() {
        let e = number("x/y#65", "o/r").unwrap_err().to_string();
        assert!(e.contains("x/y#65") && e.contains("o/r"), "{e}");
    }

    #[test]
    fn mutations_carry_their_ids_and_the_added_item_parses() {
        let add = add_item_mutation("PVT_3", "I_65");
        assert!(
            add.contains("addProjectV2ItemById")
                && add.contains("\"PVT_3\"")
                && add.contains("\"I_65\"")
        );
        let set = set_field_mutation("PVT_3", "PVTI_3", "PVTSSF_status", "opt_doing");
        assert!(
            set.contains("updateProjectV2ItemFieldValue")
                && set.contains("singleSelectOptionId: \"opt_doing\"")
        );
        let added = serde_json::json!({ "data": { "addProjectV2ItemById": { "item": { "id": "PVTI_new" } } } });
        assert_eq!(parse_added_item(&added).unwrap(), "PVTI_new");
    }
}
