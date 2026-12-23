//! A GitHub issue's own status, from GitHub's issue statuses. The feature is in
//! public preview, so every name, category, and path GitHub gives it stays in
//! this module.

use std::cell::OnceCell;

use anyhow::{Context, Result, anyhow, bail};
use devkit_config::{EventTransition, IssueEvent, MappedStatus};
use serde_json::{Value, json};

use super::{
    State, StateKind,
    github::issue_path,
    github_status::{close_issue, number},
    status::{Outcome, Reopen, Standing, StatusWriter, apply, same_status},
    tickets::CloseReason,
};
use crate::{
    forge::Repo,
    github::{Api, Method},
};

/// The GraphQL fields of an issue that [`read`] reads.
pub const FIELDS: &str = "status { name category { key } }";

/// An issue's status as GitHub names it.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct IssueStatus {
    pub name: String,
    category: String,
}

impl IssueStatus {
    /// The state of an open issue in this status. A category GitHub adds later
    /// says only that the issue is open, so it is unstarted.
    pub fn into_open_state(self) -> State {
        let kind = match self.category.as_str() {
            "backlog" => StateKind::Backlog,
            "started" => StateKind::Started,
            _ => StateKind::Unstarted,
        };
        State {
            kind,
            name: self.name,
            color: None,
        }
    }

    /// The todo status this status of an open issue stands for. A category
    /// GitHub adds later says only that the issue is open, so it is pending.
    pub fn todo_status(&self) -> MappedStatus {
        match self.category.as_str() {
            "started" => MappedStatus::InProgress,
            _ => MappedStatus::Pending,
        }
    }
}

/// The status of an issue, from a REST issue or a GraphQL `status` node.
pub fn read(issue: &Value) -> Option<IssueStatus> {
    status_from(&issue["status"])
}

/// Whether GitHub rejected a query because the server's issues have no `status`
/// field.
pub fn field_missing(e: &anyhow::Error) -> bool {
    format!("{e:#}").contains("Field 'status' doesn't exist on type 'Issue'")
}

/// The error for a repository whose issues have no statuses.
pub fn unavailable(slug: &str) -> anyhow::Error {
    anyhow!(
        "{slug} has no issue statuses, which [github] status_source = \"issue\" reads; set it to \"project\" to keep the status in [github] project"
    )
}

/// The statuses a repository's issues may hold.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct IssueStatuses(Vec<IssueStatus>);

impl IssueStatuses {
    pub fn parse(value: &Value) -> Result<Self> {
        let nodes = value
            .as_array()
            .context("the issue statuses are not a list")?;
        Ok(Self(nodes.iter().filter_map(status_from).collect()))
    }

    pub fn names(&self) -> impl Iterator<Item = &str> {
        self.0.iter().map(|s| s.name.as_str())
    }

    /// The name of the status `to` names, which an event may move an issue to.
    pub fn movable(&self, to: &str) -> Result<&str> {
        let Some(status) = self.find(to) else {
            bail!(
                "no issue status `{to}`; statuses: {}",
                self.names().collect::<Vec<_>>().join(", ")
            )
        };
        if status.category == "duplicate" {
            bail!(
                "`{}` needs the original issue, so an event cannot move an issue to it",
                status.name
            );
        }
        Ok(&status.name)
    }

    /// The name of the status that closing for `reason` leaves the issue in.
    pub fn closing(&self, reason: CloseReason) -> Result<&str> {
        let category = match reason {
            CloseReason::Completed => "completed",
            CloseReason::NotPlanned => "not_planned",
            CloseReason::Duplicate => {
                bail!("closing as a duplicate needs the original issue, not an issue status")
            }
        };
        self.0
            .iter()
            .find(|s| s.category == category)
            .map(|s| s.name.as_str())
            .ok_or_else(|| {
                anyhow!("no issue status in category `{category}` to close the issue with")
            })
    }

    /// Confirm that every `from` names a known status and every `to` is
    /// movable.
    pub fn check(&self, transitions: &[(IssueEvent, &EventTransition)]) -> Result<()> {
        for (event, t) in transitions {
            for from in &t.from {
                if matches!(from.trim(), "" | "*") {
                    continue;
                }
                self.find(from)
                    .ok_or_else(|| anyhow!("no issue status `{from}`"))
                    .with_context(|| format!("[ticket.events.{event}] from"))?;
            }
            self.movable(&t.to)
                .with_context(|| format!("[ticket.events.{event}] to"))?;
        }
        Ok(())
    }

    /// Confirm that closing for `reason` already puts the issue at `t.to`.
    pub fn covers(
        &self,
        reason: CloseReason,
        event: IssueEvent,
        t: &EventTransition,
    ) -> Result<()> {
        let closing = self.closing(reason)?;
        let to = &t.to;
        if same_status(to, closing) {
            return Ok(());
        }
        bail!(
            "[ticket.events.{event}] to: `{to}` is not the status a todo change closes the issue with; name `{closing}`"
        )
    }

    fn find(&self, wanted: &str) -> Option<&IssueStatus> {
        self.0.iter().find(|s| same_status(&s.name, wanted))
    }
}

/// Confirm that the issue `issue` reports the status `wanted`, as a write
/// returned it.
pub fn landed(issue: &Value, wanted: &str) -> Result<()> {
    let got = read(issue);
    if got.as_ref().is_some_and(|s| same_status(&s.name, wanted)) {
        return Ok(());
    }
    let got = got.map_or_else(|| "(none)".to_string(), |s| s.name);
    bail!("asked GitHub for the status `{wanted}`, but the issue is at `{got}`")
}

/// The standing of a REST issue.
pub fn standing(issue: &Value) -> Standing {
    Standing {
        status: read(issue).map(|s| s.name),
        closed: issue["state"] == "closed",
    }
}

/// Fetch the repository's issue statuses. `explicit` means the config names
/// this source rather than defaulting to it, so a repository without the list
/// is an error; otherwise the answer is `None`.
pub fn fetch(api: &Api, slug: &str, explicit: bool) -> Result<Option<IssueStatuses>> {
    let path = format!("/repos/{slug}/planning-statuses");
    let body = api
        .rest(Method::GET, &path, None)
        .with_context(|| format!("reading the issue statuses of {slug}"))?;
    match body {
        Some(body) => IssueStatuses::parse(&body).map(Some),
        None if explicit => Err(unavailable(slug)),
        None => Ok(None),
    }
}

/// Moves and closes issues through their own statuses.
pub struct IssueStatusWriter {
    repo: Repo,
    api: Api,
    explicit: bool,
    statuses: OnceCell<Option<IssueStatuses>>,
}

impl IssueStatusWriter {
    pub fn new(repo: Repo, explicit: bool) -> Self {
        let api = Api::for_repo(&repo);
        Self {
            repo,
            api,
            explicit,
            statuses: OnceCell::new(),
        }
    }

    fn statuses(&self) -> Result<Option<&IssueStatuses>> {
        if let Some(cached) = self.statuses.get() {
            return Ok(cached.as_ref());
        }
        let fetched = fetch(&self.api, &self.repo.slug, self.explicit)?;
        Ok(self.statuses.get_or_init(|| fetched).as_ref())
    }

    fn required(&self) -> Result<&IssueStatuses> {
        self.statuses()?.ok_or_else(|| {
            anyhow!(
                "{} has no issue statuses; set [github] project to the Projects v2 project that holds the issues' status",
                self.repo.slug
            )
        })
    }

    fn write(&self, number: u64, to: &str) -> Result<()> {
        let slug = &self.repo.slug;
        let body = json!({ "status": to });
        let issue = self
            .api
            .rest(Method::PATCH, &issue_path(slug, number), Some(&body))
            .with_context(|| format!("setting {slug}#{number} to `{to}`"))?
            .ok_or_else(|| anyhow!("{slug}#{number} was not found"))?;
        landed(&issue, to)
    }
}

impl StatusWriter for IssueStatusWriter {
    fn move_status(
        &self,
        id: &str,
        event: IssueEvent,
        t: &EventTransition,
        reopen: Reopen,
    ) -> Result<Outcome> {
        let slug = &self.repo.slug;
        let number = number(id, slug)?;
        let issue = self
            .api
            .rest(Method::GET, &issue_path(slug, number), None)
            .with_context(|| format!("reading {slug}#{number}"))?
            .ok_or_else(|| anyhow!("{slug}#{number} was not found"))?;
        apply(event, t, standing(&issue), reopen, |to| {
            self.write(number, self.required()?.movable(to)?)
        })
    }

    fn can_move(&self) -> Result<()> {
        self.required().map(|_| ())
    }

    fn check_events(&self, transitions: &[(IssueEvent, &EventTransition)]) -> Result<()> {
        self.required()?.check(transitions)
    }

    fn close_covers(
        &self,
        reason: CloseReason,
        event: IssueEvent,
        t: &EventTransition,
    ) -> Result<bool> {
        self.required()?.covers(reason, event, t).map(|()| true)
    }

    fn close(&self, id: &str, reason: CloseReason) -> Result<()> {
        let slug = &self.repo.slug;
        match self.statuses()? {
            Some(statuses) => {
                let number = number(id, slug)?;
                self.write(number, statuses.closing(reason)?)
                    .with_context(|| format!("closing {slug}#{number}"))
            }
            None => close_issue(&self.api, &self.repo, id, reason),
        }
    }
}

fn status_from(node: &Value) -> Option<IssueStatus> {
    let name = node["name"].as_str()?.to_string();
    let category = match &node["category"] {
        Value::String(key) => key.clone(),
        category => category["key"].as_str()?.to_string(),
    };
    Some(IssueStatus { name, category })
}

#[cfg(test)]
mod tests {
    use super::*;

    fn statuses() -> IssueStatuses {
        IssueStatuses::parse(&json!([
            { "name": "Backlog", "category": "triage" },
            { "name": "In progress", "category": "started" },
            { "name": "Done", "category": "completed" },
            { "name": "Won't do", "category": "not_planned" },
            { "name": "Duplicate", "category": "duplicate" }
        ]))
        .unwrap()
    }

    fn transition(from: &[&str], to: &str) -> EventTransition {
        EventTransition {
            from: from.iter().map(|s| s.to_string()).collect(),
            to: to.to_string(),
        }
    }

    #[test]
    fn read_takes_rest_and_graphql_shapes_and_null() {
        let rest = json!({ "status": { "name": "Done", "category": "completed" } });
        let graphql = json!({ "status": { "name": "Done", "category": { "key": "completed" } } });
        let none = json!({ "status": null });

        assert_eq!(read(&rest), read(&graphql));
        assert_eq!(read(&rest).unwrap().name, "Done");
        assert_eq!(read(&none), None);
    }

    #[test]
    fn todo_status_maps_started_and_treats_other_categories_as_pending() {
        let status = |category: &str| IssueStatus {
            name: "x".to_string(),
            category: category.to_string(),
        };
        assert_eq!(status("started").todo_status(), MappedStatus::InProgress);
        assert_eq!(status("triage").todo_status(), MappedStatus::Pending);
        assert_eq!(
            status("added_in_a_future_category").todo_status(),
            MappedStatus::Pending
        );
    }

    #[test]
    fn an_open_status_keeps_its_name_and_takes_its_categorys_kind() {
        let status = |category: &str| IssueStatus {
            name: "Triaged".to_string(),
            category: category.to_string(),
        };
        for (category, kind) in [
            ("backlog", StateKind::Backlog),
            ("planned", StateKind::Unstarted),
            ("started", StateKind::Started),
            ("added_in_a_future_category", StateKind::Unstarted),
        ] {
            let state = status(category).into_open_state();
            assert_eq!(state.kind, kind);
            assert_eq!(state.name, "Triaged");
            assert_eq!(state.color, None);
            assert!(state.kind.is_open());
        }
    }

    #[test]
    fn movable_matches_case_insensitively_and_rejects_duplicate() {
        let statuses = statuses();
        assert_eq!(statuses.movable("in PROGRESS ").unwrap(), "In progress");
        assert!(
            statuses
                .movable("Nope")
                .unwrap_err()
                .to_string()
                .contains("statuses: Backlog, In progress")
        );
        assert!(statuses.movable("Duplicate").is_err());
    }

    #[test]
    fn closing_picks_the_status_for_each_reason() {
        let statuses = statuses();
        assert_eq!(statuses.closing(CloseReason::Completed).unwrap(), "Done");
        assert_eq!(
            statuses.closing(CloseReason::NotPlanned).unwrap(),
            "Won't do"
        );
        assert!(statuses.closing(CloseReason::Duplicate).is_err());
        let none = IssueStatuses(Vec::new());
        assert!(
            none.closing(CloseReason::Completed)
                .unwrap_err()
                .to_string()
                .contains("completed")
        );
    }

    #[test]
    fn covers_accepts_the_closing_status_only() {
        let statuses = statuses();
        let done = transition(&["*"], "done");
        assert!(
            statuses
                .covers(CloseReason::Completed, IssueEvent::Start, &done)
                .is_ok()
        );

        let backlog = transition(&["*"], "Backlog");
        let err = statuses
            .covers(CloseReason::Completed, IssueEvent::Start, &backlog)
            .unwrap_err()
            .to_string();
        assert!(err.contains("name `Done`"), "{err}");
    }

    #[test]
    fn landed_names_both_statuses_on_a_mismatch() {
        let issue = json!({ "status": { "name": "Backlog", "category": "triage" } });
        assert!(landed(&issue, "backlog").is_ok());
        let err = landed(&issue, "Done").unwrap_err().to_string();
        assert_eq!(
            err,
            "asked GitHub for the status `Done`, but the issue is at `Backlog`"
        );
        let unset = landed(&json!({ "status": null }), "Done")
            .unwrap_err()
            .to_string();
        assert!(unset.ends_with("is at `(none)`"), "{unset}");
    }

    #[test]
    fn check_names_the_from_or_to_that_is_unknown() {
        let statuses = statuses();
        let bad_from = transition(&["Missing"], "Done");
        let err = format!(
            "{:#}",
            statuses
                .check(&[(IssueEvent::Start, &bad_from)])
                .unwrap_err()
        );
        assert!(err.contains("[ticket.events.start] from"), "{err}");

        let ok_from = transition(&["", "*", "backlog"], "In progress");
        assert!(statuses.check(&[(IssueEvent::Start, &ok_from)]).is_ok());

        let bad_to = transition(&["*"], "Missing");
        let err = format!(
            "{:#}",
            statuses.check(&[(IssueEvent::Start, &bad_to)]).unwrap_err()
        );
        assert!(err.contains("[ticket.events.start] to"), "{err}");
    }

    #[test]
    fn field_missing_matches_the_graphql_rejection() {
        let rejected =
            anyhow!("GraphQL: Field 'status' doesn't exist on type 'Issue' (repository)");
        assert!(field_missing(&rejected));
        assert!(!field_missing(&anyhow!("GraphQL: something else")));
    }
}
