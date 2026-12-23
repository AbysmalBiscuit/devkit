//! Closing a ticket, and moving its tracker status as `[ticket.events]`
//! configures.
//!
//! Kept apart from the read-only [`Tracker`](super::Tracker): the triage
//! facade and the MCP server hold trackers and never write to one.

use anyhow::{Context, Result, bail};
use devkit_config::{EventTransition, GithubConfig, IssueEvent, StatusSource, TrackerKind};
use serde_json::Value;

use super::{
    github_issue_status::IssueStatusWriter, github_status::GithubWriter,
    linear_status::LinearWriter, tickets::CloseReason,
};
use crate::forge::Repos;

/// Closes one tracker's tickets and moves their status.
#[ambassador::delegatable_trait]
pub trait StatusWriter {
    /// Read the issue's status and move it as `event`'s transition `t`
    /// allows, in one read and at most the writes the move needs. A `to` the
    /// tracker lacks is an error naming `[ticket.events.<event>] to` and
    /// listing the names the tracker has.
    fn move_status(
        &self,
        id: &str,
        event: IssueEvent,
        t: &EventTransition,
        reopen: Reopen,
    ) -> Result<Outcome>;

    /// Whether this writer can move a status, or an error naming the config
    /// key that move needs. close does not depend on it.
    fn can_move(&self) -> Result<()>;

    /// Confirm that the tracker has every status the transitions name and that
    /// an event can move to each `to`, without writing.
    fn check_events(&self, transitions: &[(IssueEvent, &EventTransition)]) -> Result<()>;

    /// Whether closing for `reason` already puts the ticket at `t.to`, so no
    /// move follows the close. An error when the close and `t.to` contradict
    /// each other. It writes nothing.
    fn close_covers(
        &self,
        reason: CloseReason,
        event: IssueEvent,
        t: &EventTransition,
    ) -> Result<bool>;

    /// Close the ticket for `reason`, apart from any status move.
    fn close(&self, id: &str, reason: CloseReason) -> Result<()>;
}

/// What [`StatusWriter::move_status`] did.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Outcome {
    /// Moved from `from` (`None` for no status) to `to`.
    Moved { from: Option<String>, to: String },
    /// Already at `to`; nothing was written.
    Already(String),
    /// At a status `from` does not list (`None` for no status); nothing was
    /// written.
    NotFrom(Option<String>),
}

/// Where an issue stands when an event finds it.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct Standing {
    /// `None` for no status.
    pub status: Option<String>,
    /// The issue is closed, and leaving `status` for an open one reopens it.
    pub closed: bool,
}

impl Standing {
    /// An issue whose status moves without closing or reopening it.
    pub fn open(status: Option<String>) -> Self {
        Standing {
            status,
            closed: false,
        }
    }
}

/// Whether a move may take an issue out of a closed status.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Reopen {
    /// Only when `from` names that status; `*` and `""` do not.
    WhenNamed,
    /// Always: the caller already decided.
    Always,
}

/// Apply `event`'s transition `t` to an issue at `current`, calling `write`
/// with the status to move to only when it moves.
pub fn apply(
    event: IssueEvent,
    t: &EventTransition,
    current: Standing,
    reopen: Reopen,
    write: impl FnOnce(&str) -> Result<()>,
) -> Result<Outcome> {
    let from = current.status.clone();
    Ok(match target(t, &current, reopen) {
        Target::To(to) => {
            write(to).with_context(|| format!("[ticket.events.{event}] to"))?;
            Outcome::Moved {
                from,
                to: to.to_string(),
            }
        }
        Target::Already => Outcome::Already(from.unwrap_or_default()),
        Target::NotFrom => Outcome::NotFrom(from),
    })
}

/// Move the issue to `to` from whatever status it is in, as `event` fires:
/// for a push, whose own check of the tracker already allowed the move. A
/// closed issue moves only when `reopen` is [`Reopen::Always`].
pub fn set_status(
    writer: &impl StatusWriter,
    id: &str,
    event: IssueEvent,
    to: &str,
    reopen: Reopen,
) -> Result<Outcome> {
    let any = EventTransition {
        from: vec!["*".to_string()],
        to: to.to_string(),
    };
    writer.move_status(id, event, &any, reopen)
}

/// The status writer for the resolved tracker.
#[derive(ambassador::Delegate)]
#[delegate(StatusWriter)]
pub enum Writer {
    GithubProject(GithubWriter),
    GithubIssue(IssueStatusWriter),
    Linear(LinearWriter),
}

/// Whether two status names are the same: case-insensitive, after trimming.
pub fn same_status(a: &str, b: &str) -> bool {
    a.trim().to_lowercase() == b.trim().to_lowercase()
}

/// The status writer for a tracker of `kind`, or an error naming the key that
/// would supply one. This is the one place that picks the adapter, and
/// `[github] status_source` picks between GitHub's two. Under Linear the
/// `[github]` keys play no part.
pub fn writer_for(kind: TrackerKind, github: &GithubConfig, repos: &Repos) -> Result<Writer> {
    writer_with_key(kind, github, repos, || {
        crate::secrets::resolve("LINEAR_API_KEY")
    })
}

fn writer_with_key(
    kind: TrackerKind,
    github: &GithubConfig,
    repos: &Repos,
    linear_key: impl FnOnce() -> Option<String>,
) -> Result<Writer> {
    match kind {
        TrackerKind::Linear => {
            let key = linear_key()
                .context("no LINEAR_API_KEY in the environment or ~/.config/devkit/secrets.toml")?;
            Ok(Writer::Linear(LinearWriter::new(key)))
        }
        TrackerKind::Github => {
            let repo = repos.issues()?.clone();
            match github.status_source() {
                StatusSource::Project => {
                    let project = github.project.clone().context(
                        "set [github] project to the Projects v2 project that holds the issues' status",
                    )?;
                    Ok(Writer::GithubProject(GithubWriter::new(
                        repo,
                        project,
                        github.status_field().to_string(),
                    )))
                }
                StatusSource::Issue => Ok(Writer::GithubIssue(IssueStatusWriter::new(
                    repo,
                    github.status_source.is_some(),
                ))),
            }
        }
        TrackerKind::None => {
            bail!("no tracker resolves to hold the status; set [tracker] kind")
        }
    }
}

/// What a transition does to an issue at some status.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Target<'a> {
    /// Move the issue to this status.
    To(&'a str),
    /// The issue is already at `to`, whatever `from` says.
    Already,
    /// The issue's status matches no `from` entry.
    NotFrom,
}

/// What `t` does to an issue at `current`. `*` matches any status, the empty
/// string matches no status, and names compare case-insensitively after
/// trimming. While `reopen` is [`Reopen::WhenNamed`] and `current` is closed,
/// only a `from` entry naming the closed status matches: `*` and the empty
/// string do not, and a closed issue with no status matches nothing.
pub fn target<'a>(t: &'a EventTransition, current: &Standing, reopen: Reopen) -> Target<'a> {
    let status = current.status.as_deref();
    if status.is_some_and(|c| same_status(c, &t.to)) {
        return Target::Already;
    }
    let guarded = current.closed && reopen == Reopen::WhenNamed;
    let matches = t.from.iter().any(|f| match f.trim() {
        "*" => !guarded,
        "" => !guarded && status.is_none(),
        _ => status.is_some_and(|c| same_status(f, c)),
    });
    if matches {
        Target::To(&t.to)
    } else {
        Target::NotFrom
    }
}

/// The statuses a tracker offers, each an `(id, name)` pair: a GitHub
/// field's options, or a Linear team's workflow states.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct Statuses(Vec<(String, String)>);

impl Statuses {
    /// The statuses in a GraphQL list of `{ id name }` nodes, the shape both
    /// trackers report them in. A node missing either field is skipped.
    pub fn from_nodes(nodes: &Value) -> Self {
        nodes
            .as_array()
            .into_iter()
            .flatten()
            .filter_map(|n| {
                Some((
                    n["id"].as_str()?.to_string(),
                    n["name"].as_str()?.to_string(),
                ))
            })
            .collect()
    }

    /// The id of the status `wanted` names, compared like [`target`].
    pub fn id(&self, wanted: &str) -> Option<&str> {
        self.0
            .iter()
            .find(|(_, n)| same_status(n, wanted))
            .map(|(id, _)| id.as_str())
    }

    /// Each status's name, in the tracker's order.
    pub fn each_name(&self) -> impl Iterator<Item = &str> {
        self.0.iter().map(|(_, n)| n.as_str())
    }

    /// The names, comma-separated, for an error that lists what a tracker has.
    pub fn names(&self) -> String {
        self.0
            .iter()
            .map(|(_, n)| n.as_str())
            .collect::<Vec<_>>()
            .join(", ")
    }
}

impl FromIterator<(String, String)> for Statuses {
    fn from_iter<I: IntoIterator<Item = (String, String)>>(pairs: I) -> Self {
        Statuses(pairs.into_iter().collect())
    }
}

#[cfg(test)]
mod tests {
    use devkit_config::EventTransition;

    use super::*;

    fn t(from: &[&str], to: &str) -> EventTransition {
        EventTransition {
            from: from.iter().map(|s| s.to_string()).collect(),
            to: to.into(),
        }
    }

    fn open(status: Option<&str>) -> Standing {
        Standing::open(status.map(Into::into))
    }

    #[test]
    fn target_applies_from_and_skips_when_already_there() {
        assert_eq!(
            target(
                &t(&["*"], "In progress"),
                &open(Some("Todo")),
                Reopen::WhenNamed
            ),
            Target::To("In progress")
        );
        assert_eq!(
            target(
                &t(&["Todo"], "In progress"),
                &open(Some("In review")),
                Reopen::WhenNamed
            ),
            Target::NotFrom
        );
        assert_eq!(
            target(
                &t(&["*"], "In progress"),
                &open(Some(" in PROGRESS ")),
                Reopen::WhenNamed
            ),
            Target::Already
        );
        assert_eq!(
            target(
                &t(&["todo "], "In progress"),
                &open(Some("Todo")),
                Reopen::WhenNamed
            ),
            Target::To("In progress")
        );
    }

    #[test]
    fn no_status_matches_the_empty_string_and_star_only() {
        assert_eq!(
            target(
                &t(&["", "Todo"], "In progress"),
                &open(None),
                Reopen::WhenNamed
            ),
            Target::To("In progress")
        );
        assert_eq!(
            target(&t(&["*"], "In progress"), &open(None), Reopen::WhenNamed),
            Target::To("In progress")
        );
        assert_eq!(
            target(&t(&["Todo"], "In progress"), &open(None), Reopen::WhenNamed),
            Target::NotFrom
        );
    }

    #[test]
    fn only_a_named_closed_status_reopens() {
        let closed = |status: Option<&str>| Standing {
            status: status.map(Into::into),
            closed: true,
        };
        let to = |from: &[&str]| t(from, "In progress");
        assert_eq!(
            target(&to(&["*"]), &closed(Some("Done")), Reopen::WhenNamed),
            Target::NotFrom
        );
        assert_eq!(
            target(&to(&[""]), &closed(None), Reopen::WhenNamed),
            Target::NotFrom
        );
        assert_eq!(
            target(&to(&["Done"]), &closed(Some("Done")), Reopen::WhenNamed),
            Target::To("In progress")
        );
        assert_eq!(
            target(&to(&["*"]), &closed(Some("Done")), Reopen::Always),
            Target::To("In progress")
        );
        assert_eq!(
            target(&to(&[""]), &closed(None), Reopen::Always),
            Target::To("In progress")
        );
        assert_eq!(
            target(&to(&["*"]), &closed(None), Reopen::WhenNamed),
            Target::NotFrom
        );
    }

    #[test]
    fn status_ids_resolve_case_and_space_insensitively() {
        let statuses = |names: &[&str]| -> Statuses {
            names
                .iter()
                .map(|n| (format!("id-{n}"), n.to_string()))
                .collect()
        };
        let board = statuses(&["Todo", "In Progress"]);
        assert_eq!(board.id(" in progress"), Some("id-In Progress"));
        assert_eq!(board.id("Done"), None);
        assert_eq!(statuses(&["ГОТОВО"]).id("готово"), Some("id-ГОТОВО"));
        assert_eq!(board.names(), "Todo, In Progress");
    }

    #[test]
    fn apply_writes_only_a_move_and_names_the_key_when_it_fails() {
        let t = t(&["Todo"], "In progress");
        let mut wrote = Vec::new();
        let moved = apply(
            IssueEvent::Start,
            &t,
            open(Some("Todo")),
            Reopen::Always,
            |to| {
                wrote.push(to.to_string());
                Ok(())
            },
        );
        assert_eq!(moved.unwrap(), Outcome::Moved {
            from: Some("Todo".into()),
            to: "In progress".into()
        });
        assert_eq!(wrote, ["In progress"]);

        let never = |_: &str| -> Result<()> { panic!("no write expected") };
        assert_eq!(
            apply(
                IssueEvent::Start,
                &t,
                open(Some("in progress")),
                Reopen::Always,
                never
            )
            .unwrap(),
            Outcome::Already("in progress".into())
        );
        assert_eq!(
            apply(IssueEvent::Start, &t, open(None), Reopen::Always, never).unwrap(),
            Outcome::NotFrom(None)
        );

        let failed = apply(
            IssueEvent::PrOpen,
            &t,
            open(Some("Todo")),
            Reopen::Always,
            |_| bail!("no option"),
        )
        .unwrap_err();
        assert!(format!("{failed:#}").starts_with("[ticket.events.pr_open] to: no option"));
    }

    /// A writer over an issue at `current` that records the statuses it
    /// writes.
    struct At {
        current: &'static str,
        wrote: std::cell::RefCell<Vec<String>>,
    }

    impl StatusWriter for At {
        fn move_status(
            &self,
            _: &str,
            event: IssueEvent,
            t: &EventTransition,
            reopen: Reopen,
        ) -> Result<Outcome> {
            apply(event, t, open(Some(self.current)), reopen, |to| {
                self.wrote.borrow_mut().push(to.into());
                Ok(())
            })
        }

        fn can_move(&self) -> Result<()> {
            Ok(())
        }

        fn check_events(&self, _: &[(IssueEvent, &EventTransition)]) -> Result<()> {
            Ok(())
        }

        fn close_covers(&self, _: CloseReason, _: IssueEvent, _: &EventTransition) -> Result<bool> {
            Ok(false)
        }

        fn close(&self, id: &str, _: CloseReason) -> Result<()> {
            panic!("no close of {id} expected")
        }
    }

    #[test]
    fn set_status_writes_without_a_from_check() {
        let at = At {
            current: "Backlog",
            wrote: Default::default(),
        };
        let moved = set_status(&at, "1", IssueEvent::TodoDone, "Done", Reopen::Always).unwrap();
        assert_eq!(moved, Outcome::Moved {
            from: Some("Backlog".into()),
            to: "Done".into()
        });
        assert_eq!(*at.wrote.borrow(), ["Done"]);
        let at = At {
            current: "done",
            wrote: Default::default(),
        };
        let already = set_status(&at, "1", IssueEvent::TodoDone, "Done", Reopen::Always).unwrap();
        assert_eq!(already, Outcome::Already("done".into()));
        assert!(at.wrote.borrow().is_empty());
    }

    #[test]
    fn statuses_parse_from_id_and_name_nodes() {
        let nodes = serde_json::json!([
            { "id": "a", "name": "Todo" },
            { "id": "b" },
            { "id": "c", "name": "Done" },
        ]);
        let parsed = Statuses::from_nodes(&nodes);
        assert_eq!(parsed.names(), "Todo, Done");
        assert_eq!(parsed.id("done"), Some("c"));
        assert_eq!(
            Statuses::from_nodes(&serde_json::Value::Null),
            Statuses::default()
        );
    }

    fn github_with_project() -> GithubConfig {
        GithubConfig {
            issues_repo: Some("o/r".into()),
            project: Some(devkit_config::ProjectRef {
                owner: None,
                number: 3,
            }),
            ..Default::default()
        }
    }

    fn repos(github: &GithubConfig) -> Repos {
        Repos::from_parts(github, &Default::default(), None, None)
    }

    #[test]
    fn linear_ignores_the_github_keys() {
        let github = github_with_project();
        let w = writer_with_key(TrackerKind::Linear, &github, &repos(&github), || {
            Some("lin_key".into())
        });
        assert!(matches!(w, Ok(Writer::Linear(_))));
    }

    #[test]
    fn each_missing_writer_names_its_key() {
        let err = |kind, github: GithubConfig| {
            writer_with_key(kind, &github, &repos(&github), || None)
                .err()
                .expect("no writer")
                .to_string()
        };
        assert!(err(TrackerKind::Linear, github_with_project()).contains("LINEAR_API_KEY"));
        assert!(err(TrackerKind::None, github_with_project()).contains("[tracker] kind"));
        let github = github_with_project();
        let w = writer_with_key(TrackerKind::Github, &github, &repos(&github), || None);
        assert!(matches!(w, Ok(Writer::GithubProject(_))));
    }

    #[test]
    fn the_github_source_picks_the_writer() {
        let no_project = GithubConfig {
            issues_repo: Some("o/r".into()),
            ..Default::default()
        };
        let w = writer_with_key(
            TrackerKind::Github,
            &no_project,
            &repos(&no_project),
            || None,
        );
        assert!(matches!(w, Ok(Writer::GithubIssue(_))));

        let project = github_with_project();
        let w = writer_with_key(TrackerKind::Github, &project, &repos(&project), || None);
        assert!(matches!(w, Ok(Writer::GithubProject(_))));

        let issue = GithubConfig {
            status_source: Some(StatusSource::Issue),
            ..github_with_project()
        };
        let w = writer_with_key(TrackerKind::Github, &issue, &repos(&issue), || None);
        assert!(matches!(w, Ok(Writer::GithubIssue(_))));

        let project_without = GithubConfig {
            issues_repo: Some("o/r".into()),
            status_source: Some(StatusSource::Project),
            ..Default::default()
        };
        let e = writer_with_key(
            TrackerKind::Github,
            &project_without,
            &repos(&project_without),
            || None,
        )
        .err()
        .expect("no writer")
        .to_string();
        assert!(e.contains("[github] project"), "{e}");
    }
}
