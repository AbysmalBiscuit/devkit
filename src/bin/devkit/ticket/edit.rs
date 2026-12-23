//! `ticket edit`: render the issue templates over an existing ticket's body
//! (and title), write the declared fields named, and read them back.

use std::collections::{BTreeMap, BTreeSet};

use anyhow::{Context, Result, anyhow};
use devkit_common::{
    fields::{self, Current, Naming, Resolved, Surface},
    tracker::write::{self, Fields, Text, TicketWriter},
};
use devkit_config::{FieldDecl, Place};

use super::{
    field_write,
    render::{self, Title},
};
use crate::template::{FieldArgs, VarArgs};

pub(crate) struct EditArgs {
    pub issue: String,
    pub title: Option<String>,
    pub body: Option<String>,
    pub vars: VarArgs,
    pub fields: FieldArgs,
    pub dir: Option<String>,
    pub config: Option<String>,
}

pub(crate) fn run(args: EditArgs) -> Result<()> {
    let start = super::start(&args.dir);
    let (sel, cfg, kind) = super::ticket_tracker("edit", &start, args.config.as_deref())?;
    let tracker = sel.tracker.tracker.as_ref();
    let id = tracker.issue_ref(&args.issue)?.id;
    let caller = devkit_common::caller::caller();
    let decls = cfg.ticket.fields.for_tracker(kind);
    let input = render::ticket_args(&cfg, &args.vars, &args.fields, decls)?;
    let has_fields = !input.fields.values.is_empty() || !input.fields.nones.is_empty();
    let rewrites_text = args.body.is_some() || args.title.is_some();
    if !rewrites_text && !has_fields {
        return Err(nothing_to_edit());
    }
    let resolve = |team: Option<&str>| -> Result<Resolved> {
        let mut resolved = fields::resolve(
            decls,
            kind,
            &input.fields,
            &cfg.people,
            team,
            Naming::Devkit,
        )
        .map_err(|problems| anyhow!("{}", fields::message(decls, &problems)))?;
        field_write::number_issue_refs(tracker, decls, &mut resolved)?;
        Ok(resolved)
    };
    let writer = write::writer_for(kind, &cfg.github, &sel.forge.repos)?;
    let (before, resolved) = if decls.values().any(team_bound) {
        let before = writer.read(&id, None)?;
        let team = fields::team(decls, &input.fields).or_else(|| before.team(decls));
        let resolved = resolve(team.as_deref())?;
        (before, resolved)
    } else {
        let resolved = resolve(None)?;
        let reads_fields = has_fields
            || render::reads(&cfg, args.title.is_some(), args.body.is_some())?
                .iter()
                .any(|n| decls.contains_key(n));
        let fields = Fields {
            decls,
            resolved: &resolved,
        };
        let before = writer.read(&id, reads_fields.then_some(fields))?;
        (before, resolved)
    };
    let current = before.current(decls, &cfg.people);
    let report = fields::check(decls, Surface::Edit, &resolved, current.as_ref(), caller);
    field_write::refuse("ticket edit", decls, &report)?;

    let rendered = if rewrites_text {
        let kept;
        let title = match (&args.title, &before.title) {
            (Some(typed), _) => Title::Input(typed),
            (None, Some(title)) => Title::Kept(title),
            (None, None) => {
                kept = tracker
                    .title(&id)?
                    .with_context(|| format!("ticket {id} was not found"))?;
                Title::Kept(&kept)
            }
        };
        Some(render::render(
            &cfg,
            "ticket edit",
            title,
            args.body.as_deref(),
            &input.template,
            &shown(decls, current.as_ref(), &resolved),
            caller,
        )?)
    } else {
        None
    };
    let text = Text {
        title: rendered
            .as_ref()
            .filter(|_| args.title.is_some())
            .map(|r| r.title.as_str()),
        body: rendered
            .as_ref()
            .filter(|_| args.body.is_some())
            .map(|r| r.body.as_str()),
    };
    let team_before = before.team(decls);
    let edited = writer.edit(before, text, Fields {
        decls,
        resolved: &resolved,
    })?;
    let after = edited.ticket;
    match &rendered {
        Some(r) => println!(
            "{}\t{}",
            after.link,
            after.title.as_deref().unwrap_or(&r.title)
        ),
        None => println!("{}", after.link),
    }
    field_write::warn(decls, &report);
    if after.team(decls) != team_before {
        let was = current.unwrap_or_default();
        let kept = after.current(decls, &cfg.people).unwrap_or_default();
        for lost in lost_in_move(&resolved, &was, &kept) {
            eprintln!(
                "warning: {lost}; set it with `devkit ticket edit {}` if the new team has it",
                after.id
            );
        }
    }
    field_write::fail_on(
        &field_write::lines(&resolved, &edited.not_taken),
        format!(
            "{} was edited, but the fields above did not take. Rerun `devkit ticket edit {id}` \
             with them",
            after.key
        ),
    )
}

/// What the templates read for each field on an edit: the ticket's current
/// values with the named fields laid over them.
fn shown(
    decls: &BTreeMap<String, FieldDecl>,
    current: Option<&Current>,
    resolved: &Resolved,
) -> BTreeMap<String, String> {
    let mut shown = render::shown(decls, &Default::default());
    for (name, values) in current.into_iter().flat_map(|c| &c.0) {
        shown.insert(name.clone(), values.join(", "));
    }
    for (name, text) in render::shown(decls, resolved) {
        if resolved.fields.contains_key(&name) || resolved.nones.contains(&name) {
            shown.insert(name, text);
        }
    }
    shown
}

/// One line per declared field the edit did not name whose value a move to
/// another team changed, as Linear drops team-bound values on a move.
fn lost_in_move(resolved: &Resolved, before: &Current, after: &Current) -> Vec<String> {
    let none = Vec::new();
    before
        .0
        .keys()
        .chain(after.0.keys())
        .collect::<BTreeSet<_>>()
        .into_iter()
        .filter(|f| !resolved.fields.contains_key(*f) && !resolved.nones.contains(*f))
        .filter_map(|f| {
            let (was, is) = (
                before.0.get(f).unwrap_or(&none),
                after.0.get(f).unwrap_or(&none),
            );
            (was != is).then(|| {
                let shown = |v: &[String]| match v {
                    [] => "nothing".to_string(),
                    v => format!("`{}`", v.join(", ")),
                };
                format!(
                    "`{f}` held {} before the move to another team and reads back as {}",
                    shown(was),
                    shown(is)
                )
            })
        })
        .collect()
}

fn nothing_to_edit() -> anyhow::Error {
    anyhow!(
        "nothing to edit: pass --body, --title, or a field as --arg <field>=... or --none <field>"
    )
}

/// Whether a value of `decl` can be valid in one team alone, so that the
/// ticket's own team decides what a given name means.
fn team_bound(decl: &FieldDecl) -> bool {
    decl.r#where == Some(Place::Team) || decl.values.iter().any(|v| !v.teams.is_empty())
}
