//! What `ticket create` and `ticket edit` share for ticket fields: numbering
//! issue references, refusing before any write, warning, and listing the
//! fields that did not take.

use std::collections::BTreeMap;

use anyhow::{Result, bail};
use devkit_common::{
    fields::{Problem, Report, Resolved, Value, message},
    tracker::{Tracker, write::NotTaken},
};
use devkit_config::{FieldDecl, Place};

/// Turn each `issue` value into the issue number the tracker's own parser
/// reads from it, refusing one it rejects before anything is written. A
/// blocker in another repository becomes that issue's ticket key instead.
pub(crate) fn number_issue_refs(
    tracker: &dyn Tracker,
    decls: &BTreeMap<String, FieldDecl>,
    resolved: &mut Resolved,
) -> Result<()> {
    let mut problems = Vec::new();
    for (name, values) in &mut resolved.fields {
        let Some(decl) = decls
            .get(name)
            .filter(|d| d.r#type == Some(devkit_config::FieldType::Issue))
        else {
            continue;
        };
        let blocker = decl.r#where == Some(Place::BlockedBy);
        for v in values.iter_mut() {
            let Value::Issue(raw) = v else { continue };
            let id = match tracker.issue_ref(raw.trim().trim_start_matches('#')) {
                Ok(r) => Ok(r.id),
                Err(e) => tracker.foreign_issue_key(raw).filter(|_| blocker).ok_or(e),
            };
            match id {
                Ok(id) => *raw = id,
                Err(e) => problems.push(Problem::Invalid {
                    field: name.clone(),
                    value: raw.clone(),
                    reason: format!("is not an issue reference here: {e:#}"),
                }),
            }
        }
    }
    if problems.is_empty() {
        Ok(())
    } else {
        bail!("{}", message(decls, &problems))
    }
}

/// Refuse the write when the check refused anything, naming every field.
pub(crate) fn refuse(
    surface: &str,
    decls: &BTreeMap<String, FieldDecl>,
    report: &Report,
) -> Result<()> {
    if report.refused.is_empty() {
        return Ok(());
    }
    bail!(
        "{surface} refused, nothing was written:\n{}",
        message(decls, &report.refused)
    )
}

/// Report each warned field after the write.
pub(crate) fn warn(decls: &BTreeMap<String, FieldDecl>, report: &Report) {
    if !report.warned.is_empty() {
        eprintln!("warning: {}", message(decls, &report.warned));
    }
}

/// List each of `problems` and fail with `summary`, or succeed when there
/// are none.
pub(crate) fn fail_on(problems: &[String], summary: String) -> Result<()> {
    if problems.is_empty() {
        return Ok(());
    }
    for p in problems {
        eprintln!("  {p}");
    }
    bail!("{summary}")
}

/// One line per field that did not take, as the command was given it.
pub(crate) fn lines(resolved: &Resolved, not_taken: &[NotTaken]) -> Vec<String> {
    not_taken
        .iter()
        .map(|n| match n {
            NotTaken::Failed { field, error } => {
                format!("`{field}`{}: {error:#}", given_text(resolved, field))
            }
            NotTaken::Differs { field, reads } => {
                format!(
                    "`{field}`{} reads back as {reads}",
                    given_text(resolved, field)
                )
            }
            NotTaken::Unread(error) => format!("{error:#}"),
        })
        .collect()
}

/// ` = <values>` for a field given values, ` (--none)` for a clear.
fn given_text(resolved: &Resolved, field: &str) -> String {
    match resolved.fields.get(field) {
        Some(vs) => format!(
            " = `{}`",
            vs.iter().map(Value::name).collect::<Vec<_>>().join(", ")
        ),
        None => " (--none)".to_string(),
    }
}
