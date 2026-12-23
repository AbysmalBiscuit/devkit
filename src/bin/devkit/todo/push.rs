//! A ticket todo's change reaching its ticket before the command returns, as
//! `[ticket.sync] push` opts in: `start`, `done` and `cancel` with `"status"`,
//! `move` with `"parent"`, `block` and `unblock` with `"blocking"`. The ticket
//! is read, a verdict decides, the tracker is written, and only then the todo
//! changes. Only the `devkit todo` verbs come here, so no hook waits on the
//! tracker.

use std::{
    io::{IsTerminal as _, Write as _},
    path::Path,
};

use anyhow::{Context, Result, bail};
use devkit_common::{
    caller::Caller,
    tracker::{
        self,
        relations::{self, Relations, TicketLinks as _},
        status::{self, StatusWriter as _},
    },
};
use devkit_config::PushKind;
use devkit_todo::{
    Edit, Holder, Todo, TodoStore as _,
    push::{
        FieldWrite, LocalStatus, StatusVerdict, Verdict, block_verdict, parent_verdict,
        status_verdict,
    },
    ticket::status_name,
};

use super::store::Store;

/// A status verb's push: the change, and how a conflict is settled.
pub(crate) struct StatusPush<'a> {
    pub local: LocalStatus,
    pub overwrite: bool,
    pub caller: Caller,
    pub actor: &'a Holder,
    /// The checkout the command runs in, whose config decides the push.
    pub cwd: &'a Path,
}

impl StatusPush<'_> {
    /// Whether `todo`'s change goes through [`push_status`]: a ticket todo
    /// that [`reachable`] admits, in a repository pushing statuses. Any other
    /// todo commits as it always has.
    pub(crate) fn pushes(&self, store: &Store, todo: &Todo) -> bool {
        store.ticket().sync.pushes(PushKind::Status) && reachable(store, self.actor, self.cwd, todo)
    }
}

/// Whether a change to `todo` can reach its ticket from the checkout at
/// `cwd`: `todo` is a ticket todo on that checkout's repository, and its
/// ticket is in the issues repository. A blocker synced from another
/// repository is not, so its changes stay local.
fn reachable(store: &Store, actor: &Holder, cwd: &Path, todo: &Todo) -> bool {
    let Some(ticket) = &todo.ticket else {
        return false;
    };
    inside(store, actor, todo) && !foreign(cwd, &ticket.key)
}

/// Whether `todo` is on the repository of the checkout the command runs in,
/// whose config is the one the store read.
fn inside(store: &Store, actor: &Holder, todo: &Todo) -> bool {
    store.origin().is_some_and(|origin| {
        super::ticket_event::root_on(origin, todo.node(), store.config(), actor).is_some()
    })
}

/// Whether `key` names a ticket outside the issues repository of the
/// checkout at `cwd`.
pub(crate) fn foreign(cwd: &Path, key: &str) -> bool {
    !super::tickets::in_issues_repo(cwd)(key)
}

/// A link verb's push: `move`, `block` and `unblock`.
pub(crate) struct LinkPush<'a> {
    pub overwrite: bool,
    pub caller: Caller,
    pub actor: &'a Holder,
    /// The checkout the command runs in, whose config decides the push.
    pub cwd: &'a Path,
}

impl LinkPush<'_> {
    /// Whether a `kind` link between `written`, the ticket todo whose ticket
    /// the link lands on, and `other` reaches the tracker. A link with a todo
    /// that is not a ticket todo, or with a ticket on another tracker or
    /// outside the issues repository, stays local. A link between two tickets
    /// that cannot reach the tracker is refused, since the next sync would
    /// revert it: one changed outside their repository, or in a repository
    /// whose `push` leaves `kind` out.
    pub(crate) fn reaches(
        &self,
        store: &Store,
        kind: PushKind,
        written: &Todo,
        other: &Todo,
    ) -> Result<bool> {
        let (Some(a), Some(b)) = (&written.ticket, &other.ticket) else {
            return Ok(false);
        };
        if !a.same_tracker(b) || foreign(self.cwd, &a.key) || foreign(self.cwd, &b.key) {
            return Ok(false);
        }
        let (a, b) = (&a.key, &b.key);
        if !inside(store, self.actor, written) {
            bail!(
                "{a} and {b} are tickets of {}; change their link from a checkout of it, where \
                 it reaches the tracker, or the next sync reverts it",
                written.node()
            );
        }
        if !store.ticket().sync.pushes(kind) {
            let name = push_name(kind);
            bail!(
                "{a} and {b} are tickets, and this repository does not push their links: \
                 without \"{name}\" in [ticket.sync] push the next sync reverts the change. \
                 Change the link on the tracker, or opt in"
            );
        }
        Ok(true)
    }

    /// Whether a ticket todo with `kind` pushing reaches its tracker from
    /// here: [`reachable`] admits `ticket`, and the repository's
    /// `[ticket.sync] push` names `kind`.
    pub(crate) fn pushes(&self, store: &Store, kind: PushKind, ticket: &Todo) -> bool {
        store.ticket().sync.pushes(kind) && reachable(store, self.actor, self.cwd, ticket)
    }

    fn conflict<'a>(&self, key: &'a str, values: &'a str) -> Conflict<'a> {
        Conflict {
            key,
            values,
            overwrite: self.overwrite,
            caller: self.caller,
        }
    }

    fn relations(&self) -> Result<Relations> {
        let selected = tracker::select(None, &self.cwd.to_string_lossy(), None);
        relations::relations_for(selected.tracker.tracker.kind(), &selected.forge.repos)
    }
}

/// How `[ticket.sync] push` spells `kind`.
fn push_name(kind: PushKind) -> &'static str {
    match kind {
        PushKind::Status => "status",
        PushKind::Parent => "parent",
        PushKind::Blocking => "blocking",
    }
}

/// How a missing link reads in a conflict.
const NO_LINK: &str = "(none)";

/// Makes `child`'s ticket a sub-issue of `parent`'s, or of none, then
/// applies `edit`, the todo's own move. `baseline` is the parent ticket the
/// store holds for it. Returns whether `edit` was applied: a person who
/// declines to write over a tracker change gets the tracker's parent
/// instead.
pub(crate) fn push_parent(
    store: &Store,
    child: &Todo,
    parent: Option<&Todo>,
    baseline: Option<&str>,
    edit: &Edit,
    push: &LinkPush,
) -> Result<bool> {
    let key = &child.ticket.as_ref().context("not a ticket todo")?.key;
    let target = parent
        .and_then(|p| p.ticket.as_ref())
        .map(|t| t.key.as_str());
    let child_name = store.name(child);
    let unchanged = || format!("ticket {key}: todo {child_name} is unchanged");
    let relations = push.relations().with_context(unchanged)?;
    let read = relations.read_parent(key, target).with_context(unchanged)?;
    let replace = match parent_verdict(baseline, read.current.as_deref(), target) {
        Verdict::Already | Verdict::NoMove => None,
        Verdict::Write => Some(false),
        Verdict::Conflict { current, baseline } => {
            let values = format!(
                "tracker {current:?}, last synced {baseline:?}, local {:?}",
                target.unwrap_or(NO_LINK)
            );
            if !push.conflict(key, &values).settle()? {
                take_tracker_value(store, push.cwd, child.node(), key)?;
                return Ok(false);
            }
            Some(true)
        }
    };
    if let Some(replace) = replace {
        relations
            .set_parent(&read, key, target, replace)
            .with_context(unchanged)?;
    }
    store.apply(edit)?;
    Ok(true)
}

/// Adds, or with `add` false removes, the tracker link recording that
/// `blocker`'s ticket blocks `blocked`'s, then the store's edge. Returns
/// whether the edge changed: a person who declines to write over a tracker
/// change gets the tracker's links instead.
pub(crate) fn push_block(
    store: &Store,
    blocked: &Todo,
    blocker: &Todo,
    add: bool,
    push: &LinkPush,
) -> Result<bool> {
    let key = &blocked.ticket.as_ref().context("not a ticket todo")?.key;
    let by = &blocker.ticket.as_ref().context("not a ticket todo")?.key;
    let unchanged = || format!("ticket {key}: its link to {by} is unchanged");
    let relations = push.relations().with_context(unchanged)?;
    let read = relations.read_pair(key, by).with_context(unchanged)?;
    let write = match block_verdict(read.blocks, read.other.as_deref(), add) {
        Verdict::Already | Verdict::NoMove => false,
        Verdict::Write => true,
        Verdict::Conflict { current, baseline } => {
            let local = if add {
                format!("{by} blocks {key}")
            } else {
                NO_LINK.to_string()
            };
            let values = format!("tracker {current:?}, last synced {baseline:?}, local {local:?}");
            if !push.conflict(key, &values).settle()? {
                take_tracker_value(store, push.cwd, blocked.node(), key)?;
                return Ok(false);
            }
            true
        }
    };
    if write {
        relations.set_blocked(&read, add).with_context(unchanged)?;
    }
    let (id, by) = (blocked.id.clone(), vec![blocker.id.clone()]);
    store.apply(&match add {
        true => Edit::Block { id, by },
        false => Edit::Unblock { id, by },
    })?;
    Ok(true)
}

/// Moves `todo`'s ticket as `push` asks, then applies `edit`, the todo's own
/// change. Returns whether `edit` was applied: a person who declines to write
/// over a tracker change gets the tracker's value instead. A failed read or
/// write, or a conflict nobody settled, is an error naming the ticket, with
/// nothing changed on either side.
pub(crate) fn push_status(
    store: &Store,
    todo: &Todo,
    edit: &Edit,
    push: &StatusPush,
) -> Result<bool> {
    let key = &todo.ticket.as_ref().context("not a ticket todo")?.key;
    let name = store.name(todo);
    let unchanged = || format!("ticket {key}: todo {name} is unchanged");
    let selected = tracker::select(None, &push.cwd.to_string_lossy(), None);
    let config = selected.config.unwrap_or_default();
    let tracker = &selected.tracker.tracker;
    let event = push.local.event();
    let transition = config.ticket.events.get(event);
    let closes = push.local.closes(tracker.kind());
    if transition.is_none() && closes.is_none() {
        store.apply_unfired(edit)?;
        return Ok(true);
    }
    let writer = status::writer_for(tracker.kind(), &config.github, &selected.forge.repos)
        .with_context(unchanged)?;
    // A close does not need a status to move to, so a source that cannot move
    // one only skips the event's move, and says so once the close has landed.
    let unmovable = match transition.and_then(|_| writer.can_move().err()) {
        Some(e) if closes.is_none() => return Err(e.context(unchanged())),
        unmovable => unmovable,
    };
    // Checked before the ticket is read, so a refusal comes before any write.
    let covered = match (&unmovable, transition, closes) {
        (None, Some(t), Some(reason)) => writer
            .close_covers(reason, event, t)
            .with_context(unchanged)?,
        _ => false,
    };
    let ticket = tracker
        .tickets(std::slice::from_ref(key))
        .with_context(unchanged)?
        .into_iter()
        .find(|t| &t.key == key)
        .with_context(|| format!("{} has no ticket {key} it can read", tracker.kind()))
        .with_context(unchanged)?;
    let current = ticket.status;
    let baseline = todo
        .ticket
        .as_ref()
        .and_then(|t| t.synced_status.as_deref());
    let StatusVerdict { verdict, writes } = status_verdict(
        push.local,
        baseline,
        &current,
        ticket.closed_as.as_deref(),
        transition,
        tracker.kind(),
    );
    if let Verdict::Conflict { current, baseline } = &verdict {
        let values = format!(
            "tracker {current:?}, last synced {baseline:?}, local {}",
            push.local.word()
        );
        let conflict = Conflict {
            key,
            values: &values,
            overwrite: push.overwrite,
            caller: push.caller,
        };
        if !conflict.settle()? {
            take_tracker_value(store, push.cwd, todo.node(), key)?;
            return Ok(false);
        }
    }
    if let Some(reason) = writes.close {
        writer.close(key, reason).with_context(unchanged)?;
        if let Some(e) = &unmovable {
            eprintln!("devkit todo: ticket {key} closed; [ticket.events.{event}] not moved: {e:#}");
        }
    }
    let mut set_not_from = false;
    if let (false, None, Some(t), Some(field)) = (covered, &unmovable, transition, writes.field) {
        let outcome = match field {
            FieldWrite::Set(reopen) => {
                let reopen = if push.overwrite {
                    status::Reopen::Always
                } else {
                    reopen
                };
                status::set_status(&writer, key, event, &t.to, reopen)
            }
            FieldWrite::Move => writer.move_status(key, event, t, status::Reopen::WhenNamed),
        };
        let outcome = outcome.with_context(|| match writes.close {
            Some(_) => format!(
                "ticket {key} closed, but its [ticket.events.{event}] move failed; todo {name} \
                 is unchanged. Rerun `devkit todo {} {key}` to finish the move; it needs no \
                 --overwrite-tracker",
                push.local.word()
            ),
            None => unchanged(),
        })?;
        set_not_from =
            matches!(field, FieldWrite::Set(_)) && matches!(outcome, status::Outcome::NotFrom(_));
    }
    let not_from = if verdict == Verdict::NoMove {
        !covered
    } else {
        set_not_from
    };
    if not_from {
        let now = status_name(&current);
        let moved = if writes.close.is_some() {
            "closed; its status"
        } else {
            "not moved:"
        };
        eprintln!(
            "devkit todo: ticket {key} {moved} {now:?} is not in [ticket.events.{event}] from"
        );
    }
    store.apply_unfired(edit)?;
    if let Some(synced_status) = writes.record.filter(|_| !set_not_from) {
        store.apply(&Edit::RecordSync {
            id: todo.id.clone(),
            synced_status,
        })?;
    }
    Ok(true)
}

/// A tracker value that changed since the last sync, standing in a push's way.
struct Conflict<'a> {
    key: &'a str,
    /// The tracker's value, the last synced one and the local change.
    values: &'a str,
    overwrite: bool,
    caller: Caller,
}

impl Conflict<'_> {
    /// Whether to write over the tracker: with `--overwrite-tracker`, or when
    /// a person at a terminal confirms. An agent, or a person without a
    /// terminal, gets an error naming the values and the flag instead.
    fn settle(&self) -> Result<bool> {
        let Self { key, values, .. } = self;
        if self.overwrite {
            return Ok(true);
        }
        if self.caller != Caller::Human || !std::io::stdin().is_terminal() {
            bail!(
                "{key} changed on the tracker since the last sync: {values}. Ask the user; \
                 rerun with --overwrite-tracker to write over it, or run `devkit todo sync \
                 --ticket {key}` to take the tracker's value."
            );
        }
        Ok(confirm(&format!(
            "{key}: {values}. Write over the tracker?"
        )))
    }
}

/// After a person declines to write over the tracker: syncs `key` into
/// `node` so its todo takes the tracker's value, or, while the store's own
/// sync has not completed, leaves that to the next sync. Either way the
/// decline is not an error.
fn take_tracker_value(store: &Store, cwd: &Path, node: &str, key: &str) -> Result<()> {
    if !store.replica_pulled() {
        eprintln!(
            "devkit todo: declined; {key} is left as it is, and takes the tracker's value at the \
             next sync"
        );
        return Ok(());
    }
    if super::tickets::sync_ticket(store, cwd, node, key)?.is_some() {
        eprintln!("devkit todo: {key} left as the tracker has it");
    }
    Ok(())
}

pub(super) fn confirm(question: &str) -> bool {
    eprint!("{question} [y/N] ");
    let _ = std::io::stderr().flush();
    let mut line = String::new();
    if std::io::stdin().read_line(&mut line).is_err() {
        return false;
    }
    matches!(line.trim().to_lowercase().as_str(), "y" | "yes")
}
