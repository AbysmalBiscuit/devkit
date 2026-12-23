# `devkit pr`: open, ship and review a workspace's PR

`devkit pr` acts on the PR of the **current working directory's worktree** by default (`-C/--dir <path>` overrides), and `devkit pr review request` ships the branch checked out there. `cd` into the right worktree first. `-C` and `--config` go on `pr` itself, before the verb, or on the verb. `pr` has no short name of its own, since coreutils owns `pr`; `ticket pr <verb>` runs the same verbs.

```sh
devkit pr [status] [selector] [--json] [--cache-only]  # also the bare `devkit pr`
devkit pr create [--draft|--ready] [--to <alias>] [--base <branch>] [--pr-title T] [--pr-body B|--pr-body-file <file|->] [--attach <file>[#alt]] [--no-push] [--pr <URL|number>] [--arg k=v] [--arg-file k=path]
devkit pr edit [--pr-title T] [--pr-body B|--pr-body-file <file|->] [--attach <file>[#alt]] [--no-push] [--pr <URL|number>] [--arg k=v] [--arg-file k=path]
devkit pr render [--pr-title T] [--pr-body B|--pr-body-file <file|->] [--arg k=v] [--arg-file k=path]
devkit pr ready [--to <alias>] [--no-push] [--pr <URL|number>]
devkit pr checkout <target> [<worktree-path>] [--setup] [--apps a,b]
devkit pr list [-m|--mine] [-r|--reviews] [-R owner/repo] [--no-cache] [--batch-size N] [--retries N]
devkit pr review request ["<message>"] [--to <alias|#channel>] [--pr <URL|number>] [--no-push] [--no-notify] [--arg k=v] [--arg-file k=path]
devkit pr review finish ["<message>"] [--to <alias|#channel>] [--pr <n>] [--arg k=v] [--arg-file k=path]
devkit pr weakened-tests <base> [<head>] [--body-file <file|->]
devkit pr repro [--json] [--base <branch>]
devkit pr verification [--head <commit>] [--base <branch>]
devkit pr waive-verify --reason <text> [--head <commit>]
devkit pr waive-verify --signed <record> [--signature <file>]
devkit pr proof [--ticket <id>] [--arg k=v] [--arg-file k=path]
```

## `checkout`: review someone else's work

Checks out an **existing** PR into a new worktree, the review-side counterpart of `workspace setup`. The target is `#3340`, `3340`, a ticket id the tracker recognises (`PREFIX-3340`, whose linked PR is used), a PR URL on the project's forge, or an issue URL the tracker recognises.

A bare `3340` is probed against both the PRs and the tracker's issues. A real collision prompts at a terminal and is an error without one. On a GitHub project, where issues and PRs share one numbering, it is always the PR. An issue with no attached PR is an error.

The optional second positional overrides the worktree path (default: `templates.checkout_worktree_dir`, e.g. `3340-fix-login`). The PR's own branch name is kept. `--setup` also runs the per-app setup commands; `--apps a,b` narrows which apps that covers. The worktree gets a `.devkit/ticket.toml` record so `workspace status` and `workspace end` recognise it, and `after_worktree_create` fires with or without `--setup`. Prints `pr`, `worktree`, and `branch`: JSON to a pipe, a table to a terminal.

Where GitHub refuses GraphQL, as in a Claude Code cloud session, the PR's head is fetched from `origin` as `refs/pull/<n>/head` instead of through `gh pr checkout`, and its branch gets no upstream, so pushing to a fork's branch needs that remote added by hand. A local branch with the head's name at any other commit is left alone and the checkout fails naming it, since it may hold unpushed work. A ticket id finds only a PR whose description closes the issue (`Closes`, `Fixes` or `Resolves`), not one linked only through the issue's Development sidebar, and it accepts such a PR into any base branch, where GraphQL counts only PRs into the default branch.

## `create` and `ready`: open the PR

`create` pushes the branch (**never force-pushes**) and opens its PR, printing the URL; a branch that already has one reuses it and keeps its draft state. `--draft`/`--ready` decide the state for the run, `defaults.pr_create_state` when neither is passed. `ready` flips a draft to ready and is a no-op on a PR that is already ready. Both take `--to <alias>` to add reviewers on the forge, and neither posts to Slack.

- A `--draft`/`--ready` that contradicts a reused PR's state is reported as ignored, naming `devkit pr ready`, or converting it to a draft on the forge.
- A `--to` alias with no `github` handle warns and is skipped.
- `--pr <URL|number>` acts on that PR and records it, which is how a worktree bound to the wrong PR is rebound. `--no-push` skips the push.
- Whichever PR the run ends on, its head commit must be this worktree's `HEAD`. The forge can report an old head for a short time after a push. After a push, `create`, `edit`, `ready` and `review request` read an open PR again until it reports the pushed commit. The wait has a time limit. A PR at another commit after the wait is refused, and the error names both commits. A reused PR is checked before it is touched, a new one straight after it opens and before any reviewer is requested on it; a failure there leaves the new PR open and says so.
- `ready` on a branch with no PR is an error naming `devkit pr create`; a merged or closed PR is refused.
- `--pr-body` and `--pr-body-file` both fill the `input` of the `pr_body` template, and devkit refuses both together. `--pr-body-file` reads a file, or stdin for `-`, and drops trailing newlines, as `--pr-body "$(cat file)"` does. `create`, `edit` and `render` take both. A relative `--pr-body-file` or `--arg-file` path is read from the `-C` directory, as `--attach` is.
- Stdin that is not a terminal marks the caller as an agent, so `--pr-body-file -` fed by a pipe or a redirect gets the agent gates. A person outside a harness session sets `DEVKIT_CALLER=human` to get the human gates. Inside a harness session the caller is an agent whatever `DEVKIT_CALLER` says.
- A summary that writes, outside a code fence, a heading the `pr_body` template's text emits on any of its branches, such as `## Proof` or a human's `## TL;DR (human written)`, is refused naming it, by `create`, `edit` and `render` alike: drop it and pass that section's text through its `--arg`. Headings match whatever their case and level, so `# proof` counts as `## Proof`. Headings the template does not emit pass.
- In a devkit project an agent's bare `gh pr create` (or its alias `gh pr new`) is denied, naming `devkit pr create`, whatever `[harness] enforce_commands` says. These are the built-in `[harness.commands]` rules `gh-pr-create` and `gh-pr-new`, which a layer redefines or switches off with `enabled = false`.
- A bash or sh command that sets `DEVKIT_CALLER=human` through one of the spellings the built-in rule `devkit-caller-human` matches is denied the same way: an agent cannot declare itself human to skip the gates below. The matched spellings are a prefix assignment (`DEVKIT_CALLER=human cmd`), `env DEVKIT_CALLER=human cmd` (after any `-u NAME` options or `--`), `export`, `declare`, `typeset`, `local` or `readonly` with `DEVKIT_CALLER=human`, including a name split by quotes such as `DEVKIT_CALLE""R`, and a plain assignment later exported, each with the value in any case and with any surrounding spaces, including inside `bash -c`/`sh -c` and when the value comes from a variable the guard can resolve. A value the guard cannot resolve, such as `DEVKIT_CALLER="$X"` or `$(printf human)`, is denied too, unless its known start rules out `human`, as in `env DEVKIT_CALLER=agent$X cmd`. Only an `env` argument with no quoted value part keeps a known start, so `env DEVKIT_CALLER="agent$X" cmd` and `export DEVKIT_CALLER=agent$X` are denied. `DEVKIT_CALLER=agent` is allowed. The rule reads the command line only and tracks no shell state across statements, so these get past it: export state (`set -a`, or `export DEVKIT_CALLER` followed by a later assignment), an `export` in a sourced file, and a script file that sets it. So do a non-exported assignment, `sudo DEVKIT_CALLER=human cmd`, `env -S '...'`, and non-bash dialects such as PowerShell or fish. An earlier `unset` of the harness session variables is not refused either, and without them `devkit pr create` honours a human value that got past the rule.
- The built-in rule `devkit-options` denies a command that sets `DEVKIT_OPTIONS` through the same spellings, with any value, resolved or not, because its values override `devkit.toml` as `--option` does. It has the same gaps.
- With both `enforce_commands` and `enforce_writes` off, a program a layer adds to a built-in rule's `programs` goes unchecked; the built-in programs are checked whatever the gates say.
- Where GitHub refuses GraphQL, as in a Claude Code cloud session, `create` still finds the branch's PR and opens one over REST, ready or draft as asked. It finds no PR on a fork's branch, refuses to open one when `origin` is another repository than the PR repository, and cannot `--attach`. `ready` and `review request`'s draft flip need GraphQL, so open the PR ready there.
- On GitHub, each REST write to a PR goes through `gh api`, so a `gh` wrapper on `PATH` sees it. These writes are the REST create, an edit with no `--attach`, and a reviewer request. With a token and no `gh` to run, the write goes direct to the REST API.

### Weakened tests: the gate on an agent's new PR

When an agent's `create` opens a PR, it first compares each test file at the branch's merge base with the PR base (`origin/<base>`, else `<base>`) against `HEAD`, and flags:

- a test file the branch deletes, or moves outside the test patterns;
- a test file with fewer test declarations or fewer assertions than before; a commented-out test counts as gone;
- an existing test file with more skip markers (`#[ignore]`, `.skip(`, `.skipIf(`, `.todo(`, `xit(`, `@pytest.mark.skip`, `@pytest.mark.xfail`, `pytest.skip(`) or a new `.only(`, which stops every other test in the file;
- a new assertion that always passes, such as `assert!(true)`, `assert_eq!(x, x)`, `expect(true).toBe(true)` or `assert True`.

A deleted or moved-out test file is flagged whatever its language; the other rules read only Rust, JS/TS and Python files. `[pr.gates] weakened_tests` sets the strength: `require` refuses the PR, listing each flag as `file: rule: detail`; `advise` appends the flags to the body under `### Weakened tests` and opens it; `off` skips the check. A line of the PR body starting `Test changes:` that explains the change clears every flag. Both the gate and `[pr] test_files`, the patterns that say which files are tests, are read from the `devkit.toml` committed at the merge base, so changing them on the branch has no effect on its own PR. The session brief names each gate that is on, read from the same merge base with `defaults.pr_base`; with no such branch here it reads the working tree's config instead. The branch is pushed before the check refuses.

`devkit pr weakened-tests <base> [<head>]` runs the same check on its own and exits nonzero on a flag; `--body-file` passes a PR body whose `Test changes:` line clears them. It needs only git, so a CI job can run it on any PR.

When `[pr.gates] verify_task` names a task, `create` looks in the run ledger (`references/tasks.md`) for a run of that task, given exactly `verify_args` as its `--arg` values, that exited 0 on a clean tree at exactly the HEAD it opens the PR at. A run at an earlier commit, on a dirty tree, given `--env` or `--env-file`, with other args or with a non-zero exit does not count, so a fix committed after the run needs a fresh one. Nor does a run whose `up` step found an app's server already running from before the run started and reused it rather than launching it, since that server may have started at another commit (a server an earlier step of the same run launched does not count against it): stop it with `devrun down --app <app>` and run the task again. The exception is a server that launched on a clean tree at the run's HEAD, with the launch plan the step would launch, and that runs as the same process when the run ends. Such a reused server does not stop the run counting, and the section lists each as `Against reused server <app>, launched at this commit with the same plan`. A server a step's `require_live` needs is the run's precondition, started before it by design, so it does not stop the run counting; the section lists each as `Against live server <app>, started <time>`. `[pr.gates] verify` sets the strength: `require` refuses an agent's PR with no such run, naming the task, the commit, why the latest pass at that commit does not count, and the `devrun task` command that would satisfy it; `advise` opens it; `off` skips the gate. Unless it is off, the PR body gets a `### Verification` section: the command, exit code, commit and tree state of the qualifying run, or `NOT RUN` when there is none. The qualifying run passed, so the section lists no steps and quotes none of its output. Under `NOT RUN`, when the latest run of the task with those args at that HEAD did not exit 0, the section gives its exit code, its tree state and its output tail, capped at 8 KiB. The tree state is clean, not clean, or not proven clean when the run was given `--env` or `--env-file`, which the section names without their values. A layer outside the committed files, such as a `devkit.local.toml`, the primary checkout's `devkit.toml`, `--config` or `$DEVKIT_CONFIG`, can change what a task runs while the tree stays clean, so when the steps differ from what the `devkit.toml` files committed at HEAD define, rendered with the run's ports, the section adds that an uncommitted config layer changed what ran, and lists the steps the run executed with each one's argv. That refuses nothing either. A human's PR is never refused by it but gets the same section. With no `verify_task` the gate is off whatever `verify` says. A branch may change the task: when what the task executes differs between the `devkit.toml` files committed at the merge base and those committed at HEAD, the section says the PR changes it and shows a diff of the two, covering which callers the args satisfy, each step's task, app, argv, cwd, env and `require_live`, and the launches of each `up` step. Env shows each variable's name and unrendered template, never its rendered value; a value that changed only once rendered reads `(rendered value changed)`. The diff and the step list are each capped at 8 KiB, with a note on the lines it dropped. Only committed files enter that comparison, never the working tree, the primary checkout's config, the home config or a `devkit.local.toml`, and both sides render for this worktree, its branch and ticket, with every port as its app's base port. A difference refuses nothing. When neither commit's files define the task, the section says so. The settings are read from the merge base like the other gates, except that when the merge base's task does not render at HEAD or does not take its `verify_args` there, as when the branch renames the task or a variable those args name, the gate requires HEAD's committed `verify_task` and `verify_args` instead and the section says it changed the required run, and the branch is pushed before the gate refuses. When the gate settings cannot be read, for want of a merge base or because its `devkit.toml` does not parse, an agent's PR is refused and a human's opens ungated, with a warning. Either way, the warning is printed only when the checkout's own config turns the `verify` gate on, the one gate that binds a human's PR.

`devkit pr waive-verify` lets a person accept one head that has no qualifying run, such as after a flaky failure. It writes a waiver to the run ledger with the head's full commit id, the repository's author, the reason and the time. An agent's `create` at that head then passes the `verify` gate, and the section reads `WAIVED`, with the person, the reason and the latest failed run. The waiver covers that commit only, so a new head needs a new waiver. Every other gate, the weakened-tests gate and the proof check among them, still runs. The command refuses an agent caller, as `DEVKIT_CALLER=human` inside a harness session is one. It also refuses any caller whose stdin is not an interactive terminal, with no flag to bypass it, so a daemon or an agent cannot write a waiver. Agents' tools cannot write into the ledger either.

`devkit pr waive-verify --signed <record>` writes a waiver with no terminal, for an agent caller too, when a trusted key signs the record. The record is JSON: `{repo, head, by, reason, at}`, where `repo` is the primary checkout's path and `head` is a full commit id. A branch name, `HEAD` or a short id is refused, since it can name a later commit. Its detached signature is `<record>.sig` unless `--signature` names another file. `[pr.signed_waivers]` in `~/.config/devkit/config.toml` names the trusted keys and their format: an `allowed_signers` file for `ssh` (sign with `ssh-keygen -Y sign -n devkit-waiver`), or a keyring for `openpgp` (sign with `gpg --detach-sign`). devkit reads that file under the home that the account database records (`getpwuid`, or the Windows profile folder), and resolves `~/` in `trusted_keys` against it. A relative `trusted_keys` is refused, since the caller's directory would pick the keys. devkit runs the verifier from `/usr/bin` or `/bin` (`System32\OpenSSH` on Windows), or from the absolute `program` path the table names, never from `PATH`, and with an empty environment, so `GNUPGHOME` cannot add keys. `$DEVKIT_CONFIG`, `$HOME` and a project's `devkit.toml` do not move it, so a caller cannot trust a key of its own. devkit verifies and parses the same bytes of the record. The waiver keeps `by` as the person who accepted the head, and adds the verified signer: the `allowed_signers` principal, or the OpenPGP user id and fingerprint. The section then reads `WAIVED: <by> accepted ... attested by <signer>`. A record that does not verify, or names another repository, writes nothing. An agent holds no trusted key, so it cannot sign a waiver for its own head. The write gate refuses an agent's edit or shell write to that config, to the `trusted_keys` file and `program` it names, and to a directory that holds one of them, even where the project enforces no write locks.

`devkit pr verification` prints the `### Verification` section that `create` writes for a PR opened at `--head`, or at HEAD without it. It reads the gate settings and the run ledger the way `create` does, from the merge base of that commit with `--base` or `defaults.pr_base`. When no run qualifies, it prints the `NOT RUN` form, for an agent too, and exits zero. When the gate is off, it prints nothing to stdout, says why on stderr, and exits zero. When the gate settings cannot be read, for want of a merge base or because its `devkit.toml` does not parse, it prints nothing to stdout and exits nonzero, for a human too. A refresh can then tell an unknown gate from a gate that is off. The section leaves out the `#### Repro checks` part. It never touches the forge, so it reads the caller from its own process, as `create` does. The caller can change the required run, so a refresh of an agent's PR sets `DEVKIT_CALLER=agent`. Use it to refresh the section of an open PR after a fix moves its head.

The repro gate is off until `[pr.gates] repro_task` names a task, as the verify gate is off until `verify_task` does, whatever `repro` says. When `repro_task` names a task, `create` checks each item under the worktree's ticket `Done when` (or `Acceptance criteria`) section that ends `(proof: repro <selector>)` red to green. An item whose checkbox is ticked (`- [x]`) landed in an earlier change, so it is listed as already ticked and not checked. It makes a throwaway detached worktree at HEAD under devkit's state directory, outside the caller's checkout, so the caller's worktree and index are never touched, and runs `devrun task <repro_task> --arg selector=<selector>` there, which records the run in the ledger. It then restores every path the branch changed since the merge base that is not a test file by `[pr] test_files` (deleting the ones the branch added) and runs the selector again. The task takes the selector as the template variable `selector` and hands it to the test runner verbatim, so it means whatever that runner's filter means; a selector matching several tests fails with the fix reverted when any of them fails, and passes at HEAD only when all do. `[pr.gates] repro_no_tests_exit` names the exit code the runner uses for a selector matching no test (`cargo nextest run` exits 4, pytest 5). `[pr.gates] repro` sets the strength: `require` refuses an agent's PR, naming each item, when its selector passes with the fix reverted or, at HEAD, exits with `repro_no_tests_exit`; `advise` reports those in the PR body and opens it; `off` skips the check. Nothing else refuses: the PR body's `### Verification` section gets a `#### Repro checks` part listing each item by number with both runs' exit codes and an excerpt of the reverted run's output, or of the HEAD run when that is the one that failed (`PASSED`, `FAILED`, `FAILS AT HEAD` or `INCONCLUSIVE`), and a line for each item with no marker saying nothing checked it. A changed non-test file holding both test and source changes makes every marked item `INCONCLUSIVE`, since reverting it would revert tests too, and no run is made, except a Rust file the branch modifies whose source and test modules lie in the same order at both commits: its merge-base source is put back around its HEAD test modules; in a Rust file the tests are its test modules, each `mod` item under a `#[cfg(test)]` or a `#[cfg(all(..., test, ...))]` from that attribute to its closing `}`, and source after a test module is source, so a file whose change is all inside its test modules is left at HEAD like a test file. A Rust file whose test module has no closing `}` at the `mod` line's indent, or has a test attribute after that `}` before the next test module, cannot be split, and changing it makes every marked item `INCONCLUSIVE`. The file a test-only `mod tests;` declaration resolves to (`tests.rs` or `tests/mod.rs` beside a `mod.rs`, `lib.rs` or `main.rs`, or under `foo/` for `foo.rs`, or its `#[path]`, with a directory for each inline `mod x { ... }` the declaration sits in; a declaration inside an inline test module counts as test-only), and a module declared inside such a file, counts as a test file. Any other changed Rust file that the `#[path]` of a `mod` declaration anywhere in the tree reaches is never reverted and makes every marked item `INCONCLUSIVE`, since it may be a test module the check cannot resolve. A repro task whose steps include an `up` is not run, since the server the HEAD run starts would carry over to the reverted run, and its items are `INCONCLUSIVE`. Each `create` removes the throwaway worktrees an interrupted one left behind. A branch that changes no non-test path, a marker naming no selector, and a selector matching no test only with the fix reverted are `INCONCLUSIVE` too, and a check that could not run says `NOT RUN` with the error. A human's PR is never refused but gets the same section. With no ticket recorded for the worktree, the gate does nothing. The settings are read from the merge base like the other gates; the task itself is defined by the `devkit.toml` files in the throwaway worktree, at HEAD for the first run and as reverted for the second.

`devkit pr repro` runs that same check on the current worktree's branch and prints each item's verdict with both runs' exit codes. `--base` names the PR base, as on `create`; without it the check uses `defaults.pr_base`. It never pushes, opens a PR or writes to the forge, and it leaves the caller's worktree and index unchanged. It exits nonzero exactly when `require` would refuse the PR: an agent's run, with the gate at `require`, whose selector passes with the fix reverted or matches no test. A human's run, and `advise` or `off`, print the same verdicts and exit zero. `--json` prints one object per item, with `number`, `title`, `verdict` (`PASSED`, `FAILED`, `FAILS AT HEAD` or `INCONCLUSIVE`), `head_exit`, `reverted_exit` and `text`. An item the check did not run omits `verdict` and both exit codes. A run killed by a signal has `signal` for its exit, not `null`. With no `repro_task`, with the gate off, or with no ticket items, it prints that and exits zero. When the merge base cannot supply the gate settings, a human gets the reason printed and exits zero, and an agent gets an error.

### `render`: the PR text without opening it

`render` takes `create`'s `--pr-title`, `--pr-body` and template arguments and prints `{"title": ..., "body": ...}`, byte for byte what `create` would send from this worktree, ticket line included. It touches no forge and runs no proof check. Use it when the PR is opened some other way, and pass both strings unchanged. A required argument missing is refused by name before anything renders. Inside an agent session it records a receipt of each string under `.devkit/pr-receipts/` in the repository's main worktree, kept apart from ticket receipts; outside one it says no receipt was written. Session end deletes that session's receipts.

A forge MCP tool that opens or edits PRs (the GitHub MCP server's `create_pull_request` and `update_pull_request`) is gated on those receipts once a `[harness.pr_tools.<name>]` entry names it, the same way `[harness.ticket_tools]` gates ticket writes (`references/ticket.md`): a create, or an update that rewrites the title or body, is denied naming `devkit pr render` unless the text matches a render from the same session; an update touching neither is allowed, and an in-place body patch is always denied. A ticket render never vouches for a PR, nor a PR render for a ticket.

### `--attach`: images and video in the PR body

`create --attach <file>[#alt]` uploads an image or video into the body of the PR it opens, through `gh pr create --attach`. It is repeatable, and alt text for an image follows `#`. A markdown image or link in the body whose destination is the same path gets the uploaded URL in its place, and an attachment the body does not reference is appended. A bare path is not a reference: it stays as written, and the file is appended. Embed a video like an image, alone in its paragraph: gh swaps the whole embed for the bare URL, which is what renders as a player. A video embedded mid-paragraph, or written as a plain link without the `!`, stays a link.

```sh
devkit pr create --pr-title 'feat(login): show the error state' \
  --attach './.devkit/proof/after.png#The login error state' \
  --attach ./.devkit/proof/demo.mp4 \
  --pr-body '![after](./.devkit/proof/after.png)

![demo](./.devkit/proof/demo.mp4)'
```

- Paths are relative to the working directory, or to `-C` when given. A `#` inside a filename that exists is part of the path, not the start of alt text.
- A missing file, and any forge but GitHub, are refused before the push.
- A branch whose PR already exists is refused before that PR is touched, because a rerun would add another copy of each file. Attach to it with `pr edit --attach`, below.
- It needs gh 2.99.0 or later. An older gh fails with its own error after the push, and no PR is opened.
- gh enforces GitHub's file count, type and size limits. On a private repository only people with access can see the attachments.
- If some uploads fail, gh still opens the PR with the ones that succeeded but exits non-zero, so the run reports a failure. The next `create` without `--attach` finds that PR and records it.

### `edit`: change an open PR

`edit` rewrites the parts of the branch's open PR that the run passes and leaves the rest of the body as it is, including whatever bots or people added. `--pr-body` replaces the summary, each `--arg` replaces the section that template variable renders, and `--pr-title` replaces the title. It pushes first unless `--no-push`, takes `--pr` like `create`, and refuses a branch with no PR, naming `pr create`.

```sh
devkit pr edit --arg-file proof=<scratchpad>/proof.md \
  --attach './.devkit/proof/after.png#The login error state'
```

- A section is found by the `pr_body` template's own lines around the variable, such as the `## Proof` heading and the line after the section. A section the body lacks, such as a Proof section from a `create` that passed none, is inserted where the template puts it.
- A variable the body has lost the template's lines around is refused by name, before anything is written. So is one whose bounding line fits more than one place in the body, such as a summary quoting a `## Proof` line, and one that shares a line with another variable (`{{ door }} {{ owner }}`) or renders in more than one place. So is a variable whose section holds a line shared by other variables, or a line that holds the PR title, since an edit cannot pass the title. Edit those on the forge.
- A variable on a line with template text (`**Door:** {{ door }}`) keeps that text. Its section runs from that line up to the next template line, so a multi-line value fills the lines that follow. A variable rendered between those lines shares the section, in both directions.
- A line with template text only after its variable (`{{ door }} (checked)`) cannot bound a section, since a multi-line value moves that text to a later row. It joins the section above it. When no template line follows it, the section above has no line after it and is refused, so the edit needs a later template line.
- A section below a line that holds the PR title and another variable is refused, since an edit cannot rewrite the title's line and that value can run on into the section. So is a partly hidden section that lacks its opening line when the template line above it holds a variable.
- When several variables render into one section, such as a loop over them, pass every one of them. The edit renders that section from the template with their values and replaces it whole. An edit that passes only some of them is refused, naming the ones it left out.
- A section the body lacks stays out when the template, rendered with the declared defaults under this run's args, does not render it. A section the body has is always replaced.
- When the template hides only part of such a section, the edit replaces the part it renders, from the nearest template line the body has. Any variable between that line and the section must also be passed.
- Pass the whole new text of a section: it replaces the old one. A blank value for a variable the template requires of you is refused, as on `create`.
- `--attach` works as on `create`, but each file must be embedded by the same path in the text this run passes, as in the `create` example above, under the proof line it proves. A file nothing embeds is refused, because gh would append it below everything else in the body. A rerun replaces the section, so it shows each file once.
- The proof gate below checks a `--arg` for `defaults.pr_proof_variable` as it does on `create`.
- An edit with no `--attach` goes over REST, so it works where GitHub refuses GraphQL. `--attach` needs `gh pr edit`, so it fails there.
- A variable with no template line on one side of it is refused, since its text cannot be told from what was added there. With the built-in `pr_body`, which is `{{ input }}` alone, that is every body edit.
- GitHub only. Every other forge refuses `edit` before the push.

`defaults.require_pr_reviewer` refuses any run that would leave a PR ready with no human reviewer other than the PR's own author: `create --ready`, `ready`, and `review request`'s draft flip. A pending request, a submitted review, or a `--to` in the same run all count; the author's own review does not. The refusal comes before the flip, so the PR stays a draft. Opening a draft is never gated, and neither is a PR that was already ready.

### Proof for every item

When `defaults.pr_proof_variable` names a template variable (say `proof`), an agent's `create` in a `workspace setup` worktree reads the ticket from the tracker and refuses, before the push, a proof that skips an item of its `Done when` section. A `Done when` or `Acceptance criteria` section counts, under a heading or a bold label like `**Acceptance criteria:**`, matched in any case. The refusal lists each missing item with its number. A ticket with no such section, or one whose section lists no items, is refused too, saying which: add the `## Done when` list or its items to the ticket first.

Items are numbered in the order the ticket lists them. Answer item `n` on a line of the proof that starts with `n.`, `n)` or `n:`, so the wording can be yours:

```sh
devkit pr create --pr-title 'feat(login): show the error state' --arg proof='1. test `login_error_renders`
2. test `retry_clears_error`
3. `devkit pr create -h` prints the new flag'
```

- A numbered line indented two columns or more belongs to the entry above it and answers nothing.
- Not gated: a human caller, a worktree with no ticket record, and one set up with only `--slug` or checked out from a PR that names no ticket.
- A ticket the tracker cannot return is refused, since the items cannot be checked.
- The check runs on every agent run, a reused PR included, because it comes before the push that finds the PR. Whether the evidence holds is left to review.

`devkit pr proof` runs the same check alone. It reads the worktree's ticket, or the ticket that `--ticket` names, and the proof from `--arg` or `--arg-file` for `defaults.pr_proof_variable`. It exits nonzero with the refusal that `create` gives, and exits zero when the proof answers each item. It skips each run that `create` does not gate: a human caller, an unset `defaults.pr_proof_variable`, and no ticket. A skipped run exits zero and says why. It pushes nothing and opens no PR.

## `review request`: ship for review

Pushes the branch, requests the reviewers on the PR, and Slack-messages them the PR link plus your body. With `$SLACK_TOKEN` set it posts directly; otherwise it emits a `SlackIntent` JSON object for an agent to forward.

It opens no PR: a branch with none is an error naming `devkit pr create`. Ship with the two commands in order.

```sh
devkit pr create
devkit pr review request "Auth fix ready, please review session handling." --to bob
```

A run that notifies marks a draft ready for review first; `--no-notify` leaves draft state alone.

| Arg / flag | Meaning |
|---|---|
| `[BODY]` | Positional Slack body; fills the `review_request` template's `{{ input }}`. |
| `--to <alias\|#channel>` | **Repeatable.** A `[people]` alias, which carries both `slack` and an optional `github`, so one flag sets reviewer *and* recipient, or a literal `#channel`. |
| `--pr <URL\|number>` | Act on this PR for this run. A pasted PR URL on the project's forge keeps its own repository; a bare number means `[forge] repo`. The command records whichever PR it acted on, so this is how a worktree bound to the wrong PR is rebound, including the superseded case where the old and new PRs share a head branch and the branch lookup is ambiguous. Without it the PR comes from the worktree's record, and failing that from its branch. |
| `--no-notify` | Send no Slack and leave draft state alone. Pins targets to what `--to` resolved to, possibly none, instead of falling back to the PR's current reviewers. |
| `--arg k=v` | **Repeatable.** Override a declared template variable. |
| `--arg-file k=path` | **Repeatable.** The same, from a file's contents, or stdin for `k=-`. |

With no `--to`, it resolves the PR's current human reviewers and notifies them; `--no-notify` suppresses that and prints the PR URL instead. Everything that can refuse the run (recipients, the reviewer gate) is settled before a draft is marked ready, so a run with nobody to notify leaves a draft a draft. The Slack template's `pr_title` is the PR's own title from the forge.

However the PR was resolved, its head commit must equal this worktree's `HEAD` or the command refuses. A branch name is shared across forks and does not prove the PR carries this work. A squash- or rebase-merged PR still matches, since the comparison is against the branch head the PR carries. Under `--no-push`, a branch ahead of its remote fails this check.

## `review finish`: announce you reviewed

Announces over Slack that you finished reviewing. `--to` (repeatable) defaults to the PR author. The PR comes from `--pr <n>`, else the worktree's record, else the branch; `--pr` applies to that run and rewrites nothing.

No head-commit check here: this is the reviewer's command, run in a worktree `checkout` built, where `HEAD` falls behind as soon as the author pushes again. `[BODY]` fills the `review_finish` template's `{{ input }}`.

## Triage

- **`status`** (also the bare `devkit pr`): one worktree's PR number and ticket id. The optional selector is a ticket id, branch, worktree basename, or path; omit it for the current worktree. `--json` emits a single `IssueWorktree` object (scripts read `.pr_number` / `.ticket_id`). `--cache-only` skips the network: the PR number comes from `<worktree>/.devkit/pr.json` and the tracker columns render as a placeholder dash. A live run writes the PR through to that cache, which `git worktree remove` deletes with the worktree.
- **`list`**: triage of your open PRs and PRs awaiting your review. The authored, review-requested and reviewed-by searches run concurrently and page to exhaustion, and a per-repo cache renders `old -> new` for anything changed since the last run. The repository is `[forge] repo`, defaulting to the `origin` remote; `-R owner/repo` overrides it for one run. `--no-cache` forces a fresh fetch. On a repo with many open PRs the forge can return HTTP 504: lower `--batch-size` (PRs per search page, 1 to 100) and raise `--retries` (extra attempts per page with backoff, 0 to 10).

At a terminal, `status` and `list` render live on stderr: cells fill in with spinners, and `list` shows the last run's tables dimmed until fresh ones swap in. Piped or redirected output is unaffected.

## Forges

Every PR command talks to one forge: GitHub (github.com or GitHub Enterprise Server), GitLab (gitlab.com or self-managed), or Forgejo and Gitea (codeberg.org or self-hosted). `[forge] kind` picks it, `host` names a self-hosted instance, and `repo` is the repository PRs go to. With no `[forge] kind`, the `origin` host decides: github.com, gitlab.com and codeberg.org are recognized, and any other host means no forge, since a self-hosted instance could be any of them. `devkit doctor`'s `forge` row shows which forge resolved and why.

With no forge, every command that reads or writes a PR (`create`, `ready`, `checkout`, `review`, `list`) fails and names `[forge] kind`. Worktrees, ports, locks and docs work as before. How `workspace status` decides a finished verdict without one is in `references/workspace.md`.

Credentials resolve per forge, from the environment first and then `secrets.toml`:

| Forge | Token | Writes go through |
|---|---|---|
| GitHub | `GH_TOKEN`/`GITHUB_TOKEN` for github.com, `GH_ENTERPRISE_TOKEN`/`GITHUB_ENTERPRISE_TOKEN` for another host, the token stored for the repository's owner (`devkit auth github --token -`), then `gh auth token --hostname <host>` | `gh`, which also serves every read when no token resolves |
| GitLab | `GITLAB_TOKEN` | the REST API |
| Forgejo | `FORGEJO_TOKEN`, then `GITEA_TOKEN` | the REST API |

GitHub reads that batch go over GraphQL, one request per batch. Where GitHub refuses GraphQL outright with HTTP 403, as in a Claude Code cloud session, they fall back to REST, one request per item; each command above says what that costs it. A 403 whose message is GitHub's rate limit is not a refusal: it is reported as an error, with no REST fallback. `DEVKIT_NO_GRAPHQL=1` or `[github] no_graphql = true` skips GraphQL altogether, so every read with a REST path goes straight to it, and `devkit pr list`, which has none, fails naming the switch. `DEVKIT_NO_GRAPHQL=0` turns GraphQL back on over the config key.

A GitLab personal access token needs the `api` scope. A fine-grained one needs Merge Request create, read and update, Approval Configuration, Project, Pipeline and Job read on the project, and User read on the User tab. A Forgejo token needs access to all repositories, since a token limited to specific ones cannot read the user, with `repository` read and write, `issue` read and `user` read.

GitLab and Forgejo mark a draft with a title prefix (`Draft:` and `WIP:`), which `ready` removes. Neither reports line counts cheaply, so `ticket dashboard`'s PR additions and deletions stay zero there.

`[github] pr_repo` moved to `[forge] repo`. A config that still carries it loads, and every PR command names the new key.
