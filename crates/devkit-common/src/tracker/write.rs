//! Filing a tracker's tickets and editing them: their text and their declared
//! fields.
//!
//! Kept apart from the read-only [`Tracker`](super::Tracker), as
//! [`status`](super::status) is. The caller resolves and checks the fields and
//! reports what the writer answers; the writer that [`writer_for`] picks
//! holds the tracker's transport.

use std::collections::{BTreeMap, HashMap};

use anyhow::{Context, Result, bail};
use devkit_config::{FieldDecl, GithubConfig, Person, Place, TrackerKind};

use super::{
    github_fields::{GithubFieldWriter, IssueFields},
    linear_fields::{self, IssueRef, LinearFieldWriter, LinearIssue},
};
use crate::{
    fields::{Current, Resolved},
    forge::Repos,
};

/// Files one tracker's tickets and edits them.
#[ambassador::delegatable_trait]
pub trait TicketWriter {
    /// What ticket `id` holds. `fields` names the declared places to read and
    /// the tickets a write of them links to. With `None` the caller writes
    /// text alone, and a writer that needs no read for that answers with a
    /// ticket whose title and fields are unknown.
    fn read(&self, id: &str, fields: Option<Fields<'_>>) -> Result<Ticket>;

    /// File a ticket with the fields the tracker takes on a create, and
    /// return as soon as it exists. The create is sent at most once.
    fn create(
        &self,
        title: &str,
        body: &str,
        fields: Fields<'_>,
    ) -> std::result::Result<Created, CreateError>;

    /// Write the fields the create of `ticket` did not take, then read every
    /// field back. Returns each that did not take.
    fn finish(&self, ticket: Ticket, fields: Fields<'_>) -> Vec<NotTaken>;

    /// Replace the given text of the ticket `before` read, write every field
    /// of `fields`, then read them back. An error means the tracker refused
    /// the edit or did not answer it; a field that alone did not take is in
    /// [`Edited::not_taken`].
    fn edit(&self, before: Ticket, text: Text<'_>, fields: Fields<'_>) -> Result<Edited>;

    /// Whether the same create sent twice files one ticket.
    fn repeats_safely(&self) -> bool;
}

/// The declared fields, and the values a write gives them.
#[derive(Debug, Clone, Copy)]
pub struct Fields<'a> {
    pub decls: &'a BTreeMap<String, FieldDecl>,
    pub resolved: &'a Resolved,
}

/// The parts of a ticket's text an edit replaces.
#[derive(Debug, Clone, Copy, Default)]
pub struct Text<'a> {
    pub title: Option<&'a str>,
    pub body: Option<&'a str>,
}

/// A ticket as a writer last saw it.
#[derive(Debug, Clone)]
pub struct Ticket {
    /// What `ticket edit` takes to name it.
    pub id: String,
    /// Its key, as the ticket sync spells it.
    pub key: String,
    /// Its URL, else its id.
    pub link: String,
    /// `None` when the writer did not read it.
    pub title: Option<String>,
    pub archived: bool,
    pub(super) held: Held,
}

impl Ticket {
    /// The fields' present values by field name, as names. `None` when the
    /// writer did not read them.
    pub fn current(
        &self,
        decls: &BTreeMap<String, FieldDecl>,
        people: &HashMap<String, Person>,
    ) -> Option<Current> {
        match &self.held {
            Held::Github(held) => held.as_ref().map(|h| h.current(decls, people)),
            Held::Linear { issue, .. } => Some(issue.current(decls, people)),
        }
    }

    /// The team that scopes the ticket's team-bound values, by the name the
    /// team field declares. `None` on a tracker without teams.
    pub fn team(&self, decls: &BTreeMap<String, FieldDecl>) -> Option<String> {
        match &self.held {
            Held::Github(_) => None,
            Held::Linear { issue, .. } => issue.team_name(decls),
        }
    }
}

/// What a writer keeps of a ticket from one call to the next.
#[derive(Debug, Clone)]
pub(super) enum Held {
    /// `None` when the fields were not read.
    Github(Option<Box<IssueFields>>),
    Linear {
        issue: Box<LinearIssue>,
        /// The issues the written fields name, by the identifier given.
        refs: BTreeMap<String, IssueRef>,
    },
}

/// A ticket a create filed, or one an earlier run of the same create did.
#[derive(Debug, Clone)]
pub struct Created {
    pub ticket: Ticket,
    pub origin: Origin,
}

/// Which create filed a [`Created`] ticket.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Origin {
    /// This create, which the tracker confirmed.
    This,
    /// An earlier run of the same create, so the tracker refused this one.
    Earlier,
    /// This create or an earlier run of it: the tracker did not answer.
    Unanswered,
}

/// Why a create gave no ticket to finish.
#[derive(Debug)]
pub enum CreateError {
    /// No ticket was filed, or the same create can run again and still file
    /// one ticket at most.
    RepeatSafe(anyhow::Error),
    /// The tracker may have filed the ticket in `place`, and the same create
    /// would file it again.
    MaybeFiled { place: String, error: anyhow::Error },
    /// The ticket was filed at `url`, where the writer cannot reach it.
    Elsewhere { url: String, error: anyhow::Error },
}

/// What an edit left behind.
#[derive(Debug)]
pub struct Edited {
    pub ticket: Ticket,
    pub not_taken: Vec<NotTaken>,
}

/// A field that does not hold what was written to it.
#[derive(Debug)]
pub enum NotTaken {
    /// The write of `field` failed.
    Failed { field: String, error: anyhow::Error },
    /// `field` reads back as `reads`.
    Differs { field: String, reads: String },
    /// The ticket could not be read back.
    Unread(anyhow::Error),
}

/// The ticket writer for the resolved tracker.
#[derive(ambassador::Delegate)]
#[delegate(TicketWriter)]
pub enum Writer {
    Github(GithubFieldWriter),
    Linear(LinearFieldWriter),
}

/// The ticket writer for a tracker of `kind`, or an error naming what it
/// lacks. This is the one place that picks the adapter.
pub fn writer_for(kind: TrackerKind, github: &GithubConfig, repos: &Repos) -> Result<Writer> {
    match kind {
        TrackerKind::Github => Ok(Writer::Github(GithubFieldWriter::new(
            repos.issues()?.clone(),
            github.project.clone(),
        ))),
        TrackerKind::Linear => Ok(Writer::Linear(LinearFieldWriter::new(
            linear_fields::api_key()?,
        ))),
        TrackerKind::None => bail!("no tracker resolves to write tickets; set [tracker] kind"),
    }
}

/// The declared field a create on a tracker of `kind` cannot go without.
/// `None` when the tracker needs no field, and an error naming the
/// declaration when none declares it.
pub fn required_field(
    kind: TrackerKind,
    decls: &BTreeMap<String, FieldDecl>,
) -> Result<Option<&str>> {
    match kind {
        TrackerKind::Linear => decls
            .iter()
            .find(|(_, d)| d.r#where == Some(Place::Team))
            .map(|(name, _)| Some(name.as_str()))
            .context(
                "a Linear ticket needs a team, and no field declares one. Declare it in \
                 devkit.toml as `[ticket.fields.linear.team]` with `type = \"enum\"`, `where = \
                 \"team\"` and each team as `values = [{ name = \"ENG\", id = \"<team id>\" }]`",
            ),
        TrackerKind::Github | TrackerKind::None => Ok(None),
    }
}

#[cfg(test)]
mod tests {
    use devkit_config::Config;

    use super::*;

    #[test]
    fn github_needs_no_required_field() {
        let decls = BTreeMap::new();
        assert_eq!(required_field(TrackerKind::Github, &decls).unwrap(), None);
    }

    #[test]
    fn linear_without_a_team_field_names_the_declaration() {
        let decls = BTreeMap::new();
        let err = required_field(TrackerKind::Linear, &decls).unwrap_err();
        assert!(format!("{err:#}").contains("where = \"team\""), "{err:#}");
    }

    #[test]
    fn linear_returns_the_declared_team_field() {
        let config = Config::parse(
            "[ticket.fields.linear.squad]\n\
             type = \"enum\"\n\
             where = \"team\"\n\
             values = [{ name = \"ENG\", id = \"t\" }]\n",
        )
        .unwrap();
        let decls = &config.ticket.fields.linear;
        assert_eq!(
            required_field(TrackerKind::Linear, decls).unwrap(),
            Some("squad")
        );
    }
}
