# `devkit` — setup and diagnostics

```sh
devkit auth <linear|slack> [--token <value>]   # validate + store a credential
devkit auth github                             # report the GitHub identity devkit would use
devkit auth github --token - [--owner <owner>]   # validate + store a token for one owner
devkit auth github --new [--owner <owner>]       # open GitHub's token page filled in, then store the token
devkit doctor [--json]                         # check configured credentials + diagnostics
devkit brief [--pins-only|--if-changed]        # compact project brief
devkit schema                                  # JSON Schema for devkit.toml, to stdout
devkit schema init [<path>]                    # point a devkit.toml at the published schema
```

`auth <linear|slack>` prompts without echo (or reads `--token` or piped stdin), validates the token against the live API, and stores it in `~/.config/devkit/secrets.toml` (`0600`). For Linear it also stores the organization's URL slug, so issue links work without the `LINEAR_WORKSPACE` variable. Tokens always resolve env-first.

## `config`

`devkit config` prints the merged config as TOML, headed by its layer files in precedence order. `--origin` annotates each value with the file it came from (`# (default)` for a serde default) and, where several layers set it, what each overridden layer held. `--json` emits the bare config; `--origin --json` emits `{ config, layers, origins, overrides }`. `config apps` (name, port, path, url, provides_url, url_env, launch) and `config tasks` list the configured apps and tasks (the latter is the same listing as a bare `devrun task`), with no live state. `config tasks <name>` describes one task and its args, and `config variables` lists the `[templates.variables]` entries.

## `doctor`

One row per credential (source `env`/`file`/`unset`, and live validity), plus a `config` row and, when tasks are configured, a `tasks` row naming each one `devrun task` would refuse and why. It exits non-zero when a set credential fails validation, a `devkit.toml` exists that does not load, or a task is refused; no `devkit.toml` at all is fine. It also warns about installed binaries older than the newest plugin checkout, servers running outside devrun, baselines nothing references, unreferenced docs checkouts, and missing or foreign old-name shims (a shim problem never changes the exit code). The `tracker` row names the tracker and whether `[tracker] kind` or detection chose it, and the `forge` row does the same for the forge and its host, warning when no forge was found or no token resolves. The `state_dir` row names devkit's state directory and fails doctor (exit 1) when neither `HOME` nor `XDG_STATE_HOME` is set, as do the `todo_replica` and `rules_source` rows that need it. The `harness_log` row shows the logging mode in force. The `global_excludes` row names each of `.devkit/`, `*.local` and `*.local.*` that git's global excludes file lacks, warns and points at `devkit install`, names the file to repair when it cannot be read as text, and never changes the exit code.

## `auth github`

For a repository devkit takes the first token it finds: `GH_TOKEN`, `GITHUB_TOKEN`, the token stored for that host and owner, then `gh auth token`. On a project whose `[forge]` is a GitHub Enterprise host, the command works on that host, and the variables are `GH_ENTERPRISE_TOKEN` and `GITHUB_ENTERPRISE_TOKEN`.

With no `--token` and no `--owner`, the command prints the identity behind the token devkit would send, names its source, then lists `gh`'s own accounts below. Those two can differ, and the token's identity is the one devkit uses. When the issues repository and the pull request repository resolve different tokens, it prints one identity for each. It never reads standard input.

With `--token -`, the command reads the token from standard input, or prompts without echo on a terminal. With `--token <value>`, it uses the value given. With `--owner` and no `--token`, it prompts on a terminal, and elsewhere it fails at once and names `--token -`. The command then checks the token against GitHub and stores it in `secrets.toml` for the owner of the project's repository. `--owner` names another owner. A token GitHub refuses is not stored. A fine-grained token covers one owner, so store one for each owner. devkit never sends a stored token to another host or for another owner's repository. Every `gh` command devkit runs for a repository gets that repository's stored token. Requests about `[github] project` carry the token of the project's owner, which must also see the issue, so a private issue of another owner has no readable status.

With `--new`, the command prints a link to GitHub's page for a new fine-grained token, with the name, description, owner, expiry, and permissions filled in. On a terminal it opens the page, asks for the token without echo, checks it, and stores it for that owner. Elsewhere it prints the link and the command that stores the token, and exits without reading standard input. The link cannot choose repositories, so select them on the page. GitHub documents the filled-in fields for github.com and `ghe.com` hosts, not for GitHub Enterprise Server.

The link asks for these permissions:

| Permission | Access | Reason |
|---|---|---|
| `issues` | write | file and edit tickets, and move the status that an issue holds itself |
| `pull_requests` | write | open, read, and edit pull requests, and request reviewers |
| `contents` | read | read the branches and commits that a pull request is made of |
| `statuses` | read | read the commit statuses of a pull request |
| `organization_projects` | write | move an issue's status and write ticket fields on the `[github] project` board |

It asks for `organization_projects` only when the organization that owns `[github] project` is the token's owner, and the project holds the status or a ticket field. The project holds the status when `[github] status_source` is `project`. It holds a ticket field when a declared field's `where` is `project` or a `project_field`, whatever `status_source` is. When another organization owns the project, the command says to make a token for that owner too. That token cannot read private issues of another owner, so their status and project fields then stop working. No fine-grained token reaches a project that a user account owns. For such a project the command says so first. `status_source = "issue"` keeps status working there, but ticket fields on that project do not work.

GitHub offers no fine-grained permission for its Checks API. On a private repository it refuses a fine-grained token the single check runs, but gives their overall result. `pr list`, `ticket dashboard`, and the `ticket.prs` MCP action then show that result, such as `fail (token cannot read single checks)`. They cannot name the failed check, and `[defaults] ignored_checks` has no effect, so a failure in an ignored check still reads as `fix CI`. While the overall result is still running, the action is `await CI -> merge`. Any other GraphQL error still fails the command. On a public repository the token reads every check run.

A stored token limits what devkit itself can do. It does not contain an agent that runs as the same user, because that agent can still run `gh auth token`.

## `brief`

Prints the current checkout's devkit orientation: configured tasks, configured apps, this worktree's live servers, and registered library versions. Every task is listed with its description, and a task that belongs to an app names it. Each app gets one line with its directory. A task that needs a live server or a required `--arg` says so with the command that supplies it; `devkit config tasks <name>` has the rest. The two halves are independent: a checkout with no devrun setup still gets the library table, and one evidencing no registered library still gets the rest. It prints **nothing** when neither applies. A config that fails to load is reported rather than swallowed, so a broken `devkit.toml` is diagnosable from the brief.

The plugin's `SessionStart` hook runs it so sessions start already knowing the project. Run it by hand to re-orient mid-session.

- `--pins-only` emits only the library-versions section — what a post-compaction re-injection wants, without respending the context compaction just reclaimed.
- `--if-changed` prints nothing when this session already received the same brief (it reads `session_id` from the hook's stdin JSON). Rejected together with `--pins-only`: the watermark records the *whole* brief, so suppressing on it after emitting only the library table would tell the session it had seen a brief it never got.
- `--harness <name>` reads the hook's payload and answers in the JSON that harness reads a hook's context from on that event. Without it the brief prints bare, which is how Claude Code reads it at session start. A Claude Code fork gets nothing, since it starts with its parent's context.

The plugin runs a full brief at `SessionStart`, and at `SubagentStart` under Claude Code and Codex, `--pins-only` at `PostCompact`, and `--if-changed` at `CwdChanged`. A subagent's brief leaves its session's `--if-changed` record alone.

The library-versions section answers for the directory it runs in. At a monorepo root it rolls up the members a JS lockfile names (cargo and uv keep members in a manifest, so they resolve per member), one row per version they resolve; where members disagree, both versions appear with the members holding them, so an agent reads the right checkout for the app it is editing. A library the reference registry records a checkout for under this project shows even without lockfile evidence, sourced `resolved checkout`, and a checkout whose version is not the one the lockfile names is flagged `; checkout <version>`.

Which sections appear is config-driven: `[brief]` has `enabled`, `pins`, `locks`, `apps`, and `tasks` switches, all defaulting on. A section with nothing to report is omitted whatever its switch says; a switch turned off suppresses the section even when the checkout has something to put in it. Live servers this worktree holds are reported regardless of the `apps` switch — a bound port is a fact about the machine.

## `schema`

Each key's description in `devkit schema` names its env override where it has one. `references/config.md` covers how layers combine.

`devkit schema init` prepends the taplo header directive (`#:schema <url>` on the first line, *not* a `# $schema = "..."` key) to the config at `<path>`, defaulting to `devkit.toml`. It writes a fully-commented starter when the file does not exist, and leaves a file that already names a schema alone.

## Timing

`ticket`, `workspace`, `devkit pr` and `devrun` take a global `--timing` that prints a per-operation breakdown of subprocess and network IO to stderr on exit: count, total, max and p50 per op (`git fetch`, `github REST`, ...), plus wall time, IO-busy time and the concurrency the fan-outs reached. `--timing=trace` adds every op with its start offset, thread and command line; `--timing-log <FILE>` streams one JSON record per op for comparing runs. `DEVKIT_TIMING=summary|trace` does the same without the flag. stdout is never affected.
