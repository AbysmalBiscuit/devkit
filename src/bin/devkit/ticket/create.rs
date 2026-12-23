//! `ticket create`: render the issue templates, file the result as a ticket
//! with every declared field it was given, and read the fields back.

use std::{collections::BTreeMap, path::Path};

use anyhow::{Result, bail};
use devkit_common::{
    caller::Caller,
    fields::{self, Naming, Report, Resolved, Surface},
    tracker::{
        Selected,
        write::{self, CreateError, Fields, Origin, TicketWriter},
    },
};
use devkit_config::{Config, FieldDecl, Place, TrackerKind};

use super::{field_write, render};
use crate::template::{FieldArgs, VarArgs};

pub(crate) struct CreateArgs {
    pub title: String,
    pub body: Option<String>,
    pub vars: VarArgs,
    pub fields: FieldArgs,
    pub dir: Option<String>,
    pub config: Option<String>,
    /// The command filing the ticket, as its messages name it.
    pub verb: &'static str,
    /// Values a missing parent field likely takes, each with why: named
    /// when the field's level refuses the create without one.
    pub likely_parents: Vec<(String, &'static str)>,
    /// What to run instead of a retry when the search a failed create asks
    /// for finds the ticket.
    pub if_found: Option<String>,
}

/// A ticket the tracker filed.
pub(crate) struct Created {
    /// Its key, as the ticket sync spells it.
    pub key: String,
    /// Whether every field given took; the ticket stands either way.
    pub fields: Result<()>,
}

pub(crate) fn run(args: CreateArgs) -> Result<()> {
    let created = create(&args)?;
    let start = super::start(&args.dir);
    if let Err(e) = crate::todo::tickets::sync_created(Path::new(&start), &created.key) {
        eprintln!(
            "devkit ticket: {key} was created, but its todo did not sync: {e:#}. Run `devkit \
             todo sync --ticket {key}` once that is fixed; rerunning `ticket create` would file a \
             second ticket",
            key = created.key
        );
    }
    created.fields
}

/// Files the ticket `args` describe, printing its URL as soon as it exists,
/// then writes and reads back its fields. A failure before the ticket exists
/// is an error; one after it is in [`Created::fields`].
pub(crate) fn create(args: &CreateArgs) -> Result<Created> {
    let start = super::start(&args.dir);
    let (sel, cfg, kind) = super::ticket_tracker("create", &start, args.config.as_deref())?;
    let required = write::required_field(kind, cfg.ticket.fields.for_tracker(kind))?;
    let Checked {
        decls,
        input,
        resolved,
        report,
        caller,
    } = checked(args, &sel, &cfg, kind)?;
    if let Some(field) = required.filter(|f| !resolved.fields.contains_key(*f)) {
        let field = field.to_string();
        bail!(
            "{} refused, nothing was written:\n{}",
            args.verb,
            fields::message(decls, &[fields::Problem::Missing { field }])
        );
    }
    let writer = write::writer_for(kind, &cfg.github, &sel.forge.repos)?;

    let rendered = render::render(
        &cfg,
        args.verb,
        render::Title::Input(&args.title),
        Some(args.body.as_deref().unwrap_or_default()),
        &input.template,
        &render::shown(decls, &resolved),
        caller,
    )?;
    let given = Resolved {
        nones: Default::default(),
        ..resolved
    };
    let fields = Fields {
        decls,
        resolved: &given,
    };
    let created = writer
        .create(&rendered.title, &rendered.body, fields)
        .map_err(|e| not_created(args, &rendered.title, e))?;
    let ticket = created.ticket;
    let (id, key) = (ticket.id.clone(), ticket.key.clone());
    let title = ticket.title.as_deref().unwrap_or(&rendered.title);
    println!("{}\t{title}", ticket.link);
    note_origin(args.verb, &key, created.origin, ticket.archived);

    let problems = field_write::lines(&given, &writer.finish(ticket, fields));
    field_write::warn(decls, &report);
    let mut failure = format!(
        "{key} was created, but the fields above did not take. Set them with `devkit ticket edit \
         {id} --arg <field>=...`"
    );
    if !writer.repeats_safely() {
        failure.push_str(&format!(
            "; rerunning `{}` would file a second ticket",
            args.verb
        ));
    }
    Ok(Created {
        key,
        fields: field_write::fail_on(&problems, failure),
    })
}

/// A create's arguments split and its fields resolved and checked, refusing
/// before any write.
struct Checked<'a> {
    decls: &'a BTreeMap<String, FieldDecl>,
    input: render::TicketArgs,
    resolved: Resolved,
    report: Report,
    caller: Caller,
}

fn checked<'a>(
    args: &CreateArgs,
    sel: &Selected,
    cfg: &'a Config,
    kind: TrackerKind,
) -> Result<Checked<'a>> {
    let decls = cfg.ticket.fields.for_tracker(kind);
    let input = render::ticket_args(cfg, &args.vars, &args.fields, decls)?;
    let given = input.fields.with_defaults(decls);
    let mut resolved = render::resolve_fields(cfg, kind, decls, &given, Naming::Devkit)?;
    field_write::number_issue_refs(sel.tracker.tracker.as_ref(), decls, &mut resolved)?;
    let caller = devkit_common::caller::caller();
    let report = fields::check(decls, Surface::Create, &resolved, None, caller);
    field_write::refuse(args.verb, decls, &report).map_err(|e| {
        match likely_parents(decls, &report, &args.likely_parents) {
            Some(likely) => anyhow::anyhow!("{e:#}\n{likely}"),
            None => e,
        }
    })?;
    Ok(Checked {
        decls,
        input,
        resolved,
        report,
        caller,
    })
}

/// The likely values for a parent field `report` refuses as missing, as
/// `--arg` flags with why each is likely.
fn likely_parents(
    decls: &BTreeMap<String, FieldDecl>,
    report: &Report,
    likely: &[(String, &str)],
) -> Option<String> {
    let field = report.refused.iter().find_map(|p| match p {
        fields::Problem::Missing { field }
            if decls.get(field).and_then(|d| d.r#where.as_ref()) == Some(&Place::Parent) =>
        {
            Some(field)
        }
        _ => None,
    })?;
    let flags: Vec<String> = likely
        .iter()
        .map(|(value, why)| format!("--arg {field}={value} ({why})"))
        .collect();
    (!flags.is_empty()).then(|| format!("likely: {}", flags.join(", or ")))
}

/// Say on stderr when an earlier run may have filed the ticket.
fn note_origin(verb: &str, key: &str, origin: Origin, archived: bool) {
    match origin {
        Origin::This => return,
        Origin::Earlier => eprintln!(
            "note: {key} already had this create's id, so an earlier run of the same `{verb}` \
             filed it; no second ticket was filed"
        ),
        Origin::Unanswered => eprintln!(
            "note: the tracker did not answer the create, but has {key} under its id: this run or \
             an earlier run of the same `{verb}` filed it, and no second ticket was filed"
        ),
    }
    if archived {
        eprintln!("note: {key} is archived or in the trash");
    }
}

/// What a failed create of a ticket titled `title` tells the caller to do.
fn not_created(args: &CreateArgs, title: &str, e: CreateError) -> anyhow::Error {
    match e {
        CreateError::RepeatSafe(error) => error,
        CreateError::MaybeFiled { place, error } => {
            let found = match &args.if_found {
                Some(run) => format!(": if it is there, run `{run}` instead of retrying"),
                None => ", so a retry does not file it twice".to_string(),
            };
            error.context(format!(
                "the create failed, and the ticket may have been created anyway: search {place} \
                 for the title `{title}` before retrying{found}"
            ))
        }
        CreateError::Elsewhere { url, error } => {
            println!("{url}\t{title}");
            let recover = args
                .if_found
                .as_ref()
                .map(|run| format!("; run `{run}` once that is fixed"))
                .unwrap_or_default();
            error.context(format!(
                "the ticket was created at {url}, but devkit cannot write its fields there. \
                 Rerunning `{}` would file a second ticket{recover}",
                args.verb
            ))
        }
    }
}
