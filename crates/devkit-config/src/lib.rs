use std::{
    collections::HashMap,
    path::{Path, PathBuf},
};

use anyhow::{Context, Result, bail};
use schemars::JsonSchema;
use serde::{Deserialize, Serialize};

mod layers;
mod options;
pub mod renamed;
mod signature;
pub mod todo;
pub use layers::{
    BrokenLayer, CONFIG_FILE, Layer, LayerKind, PendingLayer, ReadLayers, nearest_tracked,
    project_layers, read_project_layers,
};
pub use options::{COMMAND_LINE, OPTIONS_VAR, Options, is_option_source};
pub use signature::{
    GpgVerifier, SSH_NAMESPACE, SignatureFormat, SignatureTools, SignatureVerifier, SshVerifier,
};
pub use todo::{HARNESS_PREFIXES, RoleConfig, ScopeConfig};
pub mod harness;
mod ticket_fields;
pub use harness::{
    AppMatch, CommandRule, Fidelity, HarnessSection, InputKeys, LogSection, PolicyAction,
    PromptFidelity, RenderedToolRule, RuleAction, Severity, ShellSetting, wildcard_matches,
};
pub use ticket_fields::{
    CALLER_CONDITION, Cond, EnumValue, FieldDecl, FieldLevel, FieldType, ISSUE_CONTEXT_KEYS, Place,
    TicketFieldsConfig, WhenEntry,
};

#[derive(Debug, Default, JsonSchema, Deserialize, Serialize)]
pub struct Config {
    /// Project-wide paths and branch conventions.
    #[serde(default)]
    pub defaults: Defaults,
    /// One table per runnable app, keyed by the app id passed to
    /// `workspace setup --apps` and `devrun up`.
    #[serde(default)]
    pub apps: HashMap<String, AppConfig>,
    /// Reviewer/recipient aliases, keyed by the short name passed to
    /// `pr review --to`.
    #[serde(default)]
    pub people: HashMap<String, Person>,
    /// The `devkitd` supervisor: autostart gate, crash-loop budget, and the
    /// memory and health policies applied to supervised servers.
    #[serde(default)]
    pub daemon: DaemonConfig,
    /// Linear lookups that cost an extra API round trip.
    #[serde(default)]
    pub linear: LinearConfig,
    /// Which GitHub repository backs the GitHub tracker's issues, and which
    /// Projects v2 project holds their status.
    #[serde(default)]
    pub github: GithubConfig,
    /// Which forge holds this project's pull requests. Detected when the table
    /// is absent.
    #[serde(default)]
    pub forge: ForgeConfig,
    /// Which issue tracker backs `ticket`, `workspace` and `pr`. Detected when
    /// the table is absent.
    #[serde(default)]
    pub tracker: TrackerConfig,
    /// What devkit does to a ticket's tracker status when it acts on that
    /// ticket. `[issue]`, its old name, is read as this table.
    #[serde(default)]
    pub ticket: TicketConfig,
    /// What `pr create` checks before it opens an agent's PR, and which
    /// files count as tests.
    #[serde(default)]
    pub pr: PrConfig,
    /// Width of the shared worker pool. Machine tuning; carries no project
    /// convention, so a config may hold it alone.
    #[serde(default)]
    pub parallelism: ParallelismConfig,
    /// Minijinja templates for the strings `workspace setup` and `pr review`
    /// generate — branch names, worktree directories, PR fields, Slack bodies.
    #[serde(default)]
    pub templates: Templates,
    /// Canned oneshot commands, keyed by the name passed to `devrun task`.
    #[serde(default)]
    pub tasks: HashMap<String, TaskConfig>,
    /// Which sections `devkit brief` emits at session start.
    #[serde(default)]
    pub brief: BriefConfig,
    /// Commands devkit runs when a lifecycle event fires, keyed
    /// `{before,after}_<event>`.
    #[serde(default)]
    pub hooks: HooksConfig,
    /// Files copied out of a ticket worktree before `workspace end` removes it,
    /// keyed by the name that labels the entry's progress step and its
    /// warnings.
    #[serde(default)]
    pub preserve: HashMap<String, PreserveConfig>,
    /// Rule injection settings: enablement, severity floor, and the per-event
    /// size budget.
    #[serde(default)]
    pub rules: RulesConfig,
    /// Files injected into an agent's context, each gated by its own
    /// condition.
    #[serde(default)]
    pub context: ContextConfig,
    /// The `devkit-mcp` server the agent plugins start.
    #[serde(default)]
    pub mcp: McpConfig,
    /// Where `devkit todo` and the todo hooks keep agent todo lists.
    #[serde(default)]
    pub todo: TodoConfig,
}

/// Where agent todo lists are kept.
///
/// ```
/// # use devkit_config::{Config, HoldStop, IdStyle, TodoBackend};
/// # let cfg = Config::parse(r#"
/// [todo]
/// backend = "taskchampion"
/// hold_stop = "always"
/// ids = "short"
///
/// [todo.taskchampion]
/// data_dir = "/var/devkit/todo"
/// server_dir = "/mnt/shared/todo-sync"
/// doppler_project = "devkit"
/// doppler_config = "dev"
///
/// [todo.postgres]
/// root = "agents"
/// doppler_project = "swarm"
/// doppler_config = "agents"
/// ca_file = "~/.config/devkit/supabase-ca.crt"
///
/// [todo.supabase]
/// url = "https://abcdefghijklmnop.supabase.co"
/// root = "agents"
/// # "#).unwrap();
/// # assert_eq!(cfg.todo.backend, TodoBackend::Taskchampion);
/// # assert_eq!(cfg.todo.postgres.root, "agents");
/// # let tc = &cfg.todo.taskchampion;
/// # assert_eq!(tc.data_dir.as_deref(), Some("/var/devkit/todo"));
/// # assert_eq!(tc.server_dir.as_deref(), Some("/mnt/shared/todo-sync"));
/// # assert_eq!(tc.doppler_project.as_deref(), Some("devkit"));
/// # assert_eq!(tc.doppler_config.as_deref(), Some("dev"));
/// # let champion = Config::parse("[todo]\nbackend = \"taskchampion\"\n").unwrap();
/// # assert_eq!(champion.todo.backend, TodoBackend::Taskchampion);
/// # let pg = &cfg.todo.postgres;
/// # assert_eq!(pg.doppler_project.as_deref(), Some("swarm"));
/// # assert_eq!(pg.doppler_config.as_deref(), Some("agents"));
/// # assert_eq!(pg.ca_file.as_deref(), Some("~/.config/devkit/supabase-ca.crt"));
/// # let sb = &cfg.todo.supabase;
/// # assert_eq!(sb.url.as_deref(), Some("https://abcdefghijklmnop.supabase.co"));
/// # assert_eq!(sb.root, "agents");
/// # let supabase = Config::parse("[todo]\nbackend = \"supabase\"\n").unwrap();
/// # assert_eq!(supabase.todo.backend, TodoBackend::Supabase);
/// # let postgres = Config::parse("[todo]\nbackend = \"postgres\"\n").unwrap();
/// # assert_eq!(postgres.todo.backend, TodoBackend::Postgres);
/// # assert!(Config::parse("[todo.postgres]\nurl = \"postgres://x\"\n").is_err());
/// # assert!(Config::parse("[todo.taskchampion]\nserver = \"x\"\n").is_err());
/// # let empty = Config::parse("").unwrap();
/// # assert_eq!(empty.todo.backend, TodoBackend::Builtin);
/// # assert_eq!(empty.todo.postgres.root, "devkit");
/// # assert_eq!(cfg.todo.hold_stop, HoldStop::Always);
/// # assert_eq!(empty.todo.hold_stop, HoldStop::Subagents);
/// # let hold = |v: &str| Config::parse(&format!("[todo]\nhold_stop = {v}\n")).map(|c| c.todo.hold_stop);
/// # assert_eq!(hold("\"never\"").unwrap(), HoldStop::Never);
/// # assert_eq!(hold("\"subagents\"").unwrap(), HoldStop::Subagents);
/// # assert_eq!(hold("true").unwrap(), HoldStop::Always);
/// # assert_eq!(hold("false").unwrap(), HoldStop::Never);
/// # let bad = hold("\"sometimes\"").unwrap_err();
/// # assert!(format!("{bad:#}").contains(&HoldStop::spellings()), "{bad:#}");
/// # assert!(!HoldStop::Subagents.holds(false) && HoldStop::Subagents.holds(true));
/// # assert!(HoldStop::Always.holds(false) && !HoldStop::Never.holds(true));
/// # assert_eq!(cfg.todo.ids, IdStyle::Short);
/// # assert_eq!(empty.todo.ids, IdStyle::Name);
/// # let ids = |v: &str| Config::parse(&format!("[todo]\nids = \"{v}\"\n")).map(|c| c.todo.ids);
/// # assert_eq!(ids("name").unwrap(), IdStyle::Name);
/// # assert_eq!(ids("full").unwrap(), IdStyle::Full);
/// # assert!(ids("hex").is_err());
/// # let blocking = Config::parse("[todo]\nprint_unblocked = false\nready_outside_ticket = true\n").unwrap();
/// # assert!(!blocking.todo.print_unblocked);
/// # assert!(blocking.todo.ready_outside_ticket);
/// # assert!(empty.todo.print_unblocked);
/// # assert!(!empty.todo.ready_outside_ticket);
/// # assert!(Config::parse("[todo]\nbackend = \"jira\"\n").is_err());
/// # assert!(Config::parse("[todo]\nbackends = \"builtin\"\n").is_err());
/// # let quoted = Config::parse("[todo]\nproject = \"dev'kit\"\n").unwrap_err();
/// # assert!(format!("{quoted:#}").contains("[todo] project"), "{quoted:#}");
/// # assert!(format!("{quoted:#}").contains("[todo.scopes]"), "{quoted:#}");
/// ```
#[derive(Debug, Clone, JsonSchema, Deserialize, Serialize)]
#[serde(try_from = "todo::Input")]
#[schemars(!try_from, default, deny_unknown_fields)]
pub struct TodoConfig {
    /// Named node templates and their parents. Defaults are extended or
    /// overridden key by key by each config layer.
    pub scopes: std::collections::BTreeMap<String, ScopeConfig>,
    /// Workflow roles. `main` and `subagent` always exist; a layer may
    /// redefine them or add roles for its own workflow.
    pub roles: std::collections::BTreeMap<String, RoleConfig>,
    /// Which store keeps the todos. `builtin` is a JSON file in devkit's
    /// state directory. `taskchampion` keeps bare project nodes in an embedded
    /// replica and can sync it to a directory or server. `postgres` keeps
    /// them in a shared database under `todo.postgres.root`, with its activity
    /// log. `supabase` reaches that database's todos and activity log over a
    /// Supabase project's HTTPS Data API, for a machine that can make HTTP
    /// requests but not open a Postgres connection.
    /// `DEVKIT_TODO_BACKEND` overrides it with the same spellings.
    pub backend: TodoBackend,
    /// Whose stop a stop hook refuses while the agent has open todos: its
    /// own claims on any node and pending todos when its role holds them.
    /// `always` holds every agent, `subagents` only sub-agents, and `never`
    /// none; `true` and `false` mean `always` and `never`. One reminder per
    /// unchanged list; stopping again goes through. A Claude Code main
    /// agent's stop while its background tasks or session crons are in
    /// flight is never refused.
    /// `DEVKIT_TODO_HOLD_STOP` overrides it with the same spellings, and
    /// `devkit todo hold` overrides both for one session.
    #[schemars(with = "todo::HoldStopSpelling")]
    pub hold_stop: HoldStop,
    /// How listings and messages name each todo, the stop hook's and
    /// `devkit activity`'s included. `name` shows a ticket todo's tracker
    /// key (`#65` where the caller's tracker reads it back, `owner/repo#65`
    /// elsewhere, `SWE-123`), any other uuid todo's word name
    /// (`brave-otter`), and an id that is not a uuid whole. `short` shows
    /// the tracker key, the first 8 hex characters of any other uuid, and a
    /// non-uuid id whole. `full` shows every stored id whole. Commands take
    /// every one of these forms as a todo id whatever the style, `devkit
    /// todo --ids` overrides it for one command, and JSON output always
    /// carries full ids.
    pub ids: IdStyle,
    /// Whether `devkit todo done` and `devkit todo cancel` print the todos
    /// they made ready, as `unblocked: <ids>`.
    pub print_unblocked: bool,
    /// Whether `devkit todo ready`, `devkit todo plan` and the injected
    /// `ready` notes reach every workspace of the caller's repository
    /// instead of only the caller's ticket. Other sessions' nodes stay out
    /// either way, and it never reaches another repository.
    pub ready_outside_ticket: bool,
    /// The `taskchampion` backend's settings.
    pub taskchampion: TaskchampionConfig,
    /// The `postgres` backend's settings.
    pub postgres: PostgresConfig,
    /// The `supabase` backend's settings.
    pub supabase: SupabaseConfig,
}

impl Default for TodoConfig {
    fn default() -> Self {
        Self {
            scopes: todo::default_scopes(),
            roles: todo::default_roles(),
            backend: TodoBackend::default(),
            hold_stop: HoldStop::default(),
            ids: IdStyle::default(),
            print_unblocked: true,
            ready_outside_ticket: false,
            taskchampion: TaskchampionConfig::default(),
            postgres: PostgresConfig::default(),
            supabase: SupabaseConfig::default(),
        }
    }
}

impl TodoConfig {
    pub fn validate(&self) -> Result<()> {
        todo::validate(self)
    }
}

/// The store `[todo] backend` names.
#[derive(Debug, Default, Clone, Copy, PartialEq, Eq, JsonSchema, Deserialize, Serialize)]
#[serde(rename_all = "lowercase")]
pub enum TodoBackend {
    #[default]
    Builtin,
    Taskchampion,
    Postgres,
    Supabase,
}

/// Whose stop `[todo] hold_stop` refuses while the agent has open todos.
#[derive(
    Debug,
    Default,
    Clone,
    Copy,
    PartialEq,
    Eq,
    JsonSchema,
    Serialize,
    strum::Display,
    strum::EnumString,
    strum::VariantNames,
)]
#[serde(rename_all = "lowercase")]
#[strum(serialize_all = "lowercase", ascii_case_insensitive)]
pub enum HoldStop {
    /// Every agent's stop, a main agent's included.
    #[strum(to_string = "always", serialize = "true")]
    Always,
    /// Only a sub-agent's stop.
    #[default]
    Subagents,
    /// No stop.
    #[strum(to_string = "never", serialize = "false")]
    Never,
}

impl HoldStop {
    /// The mode spellings, each in backticks and comma-separated, for error
    /// texts.
    pub fn spellings() -> String {
        <Self as strum::VariantNames>::VARIANTS
            .iter()
            .map(|v| format!("`{v}`"))
            .collect::<Vec<_>>()
            .join(", ")
    }

    /// Whether this mode refuses a stop, a sub-agent's when `subagent`.
    pub fn holds(self, subagent: bool) -> bool {
        match self {
            Self::Always => true,
            Self::Subagents => subagent,
            Self::Never => false,
        }
    }
}

impl<'de> Deserialize<'de> for HoldStop {
    fn deserialize<D: serde::Deserializer<'de>>(deserializer: D) -> Result<Self, D::Error> {
        struct Visitor;
        impl serde::de::Visitor<'_> for Visitor {
            type Value = HoldStop;

            fn expecting(&self, f: &mut std::fmt::Formatter) -> std::fmt::Result {
                write!(f, "one of {}, or a boolean", HoldStop::spellings())
            }

            fn visit_bool<E: serde::de::Error>(self, on: bool) -> Result<HoldStop, E> {
                Ok(if on {
                    HoldStop::Always
                } else {
                    HoldStop::Never
                })
            }

            fn visit_str<E: serde::de::Error>(self, name: &str) -> Result<HoldStop, E> {
                name.parse()
                    .map_err(|_| E::invalid_value(serde::de::Unexpected::Str(name), &self))
            }
        }
        deserializer.deserialize_any(Visitor)
    }
}

/// How `[todo] ids` names each todo in a listing.
#[derive(
    Debug,
    Default,
    Clone,
    Copy,
    PartialEq,
    Eq,
    JsonSchema,
    Deserialize,
    Serialize,
    strum::Display,
    strum::EnumString,
    strum::VariantNames,
)]
#[serde(rename_all = "lowercase")]
#[strum(serialize_all = "lowercase")]
pub enum IdStyle {
    /// Tracker keys, word names, and non-uuid ids whole.
    #[default]
    Name,
    /// Tracker keys, 8-hex uuid prefixes, and non-uuid ids whole.
    Short,
    /// Stored ids.
    Full,
}

/// Where `[todo] backend = "taskchampion"` keeps its replica and syncs it.
/// With no `server_dir`, the replica syncs to a server when
/// `DEVKIT_TODO_SYNC_URL`, `DEVKIT_TODO_SYNC_CLIENT_ID` and
/// `DEVKIT_TODO_SYNC_SECRET` all resolve, and otherwise stays local.
/// Replicas discovered through `TASKDATA` or taskrc stay local unless
/// `data_dir` explicitly selects the replica for devkit sync.
#[derive(Debug, Default, Clone, JsonSchema, Deserialize, Serialize)]
#[serde(default, deny_unknown_fields)]
pub struct TaskchampionConfig {
    /// The replica's directory. When absent, use `TASKDATA`, then the taskrc's
    /// `data.location`, then `taskchampion` under devkit's todo state
    /// directory. Find taskrc through `TASKRC`, then `~/.taskrc`, then
    /// `$XDG_CONFIG_HOME/task/taskrc` (`~/.config/task/taskrc` when unset or
    /// empty), following includes. A malformed taskrc or missing include warns
    /// and falls back to devkit's state directory. Sync settings in taskrc are
    /// ignored. Set this explicitly to allow devkit sync for a replica
    /// discovered through `TASKDATA` or taskrc; otherwise devkit only reads
    /// and writes it locally, even when a sync target is configured.
    pub data_dir: Option<String>,
    /// Sync to this directory instead of a server. The server credentials
    /// are not read when it is set.
    pub server_dir: Option<String>,
    /// Read the server credentials the environment lacks from this Doppler
    /// project, before the secrets file.
    pub doppler_project: Option<String>,
    /// The Doppler config to read them from. Doppler's own default when
    /// absent.
    pub doppler_config: Option<String>,
}

/// Where `[todo] backend = "postgres"` finds its database: the connection
/// URL `DEVKIT_TODO_DATABASE_URL` resolves to, from the environment, then
/// this Doppler scope when set, then the secrets file.
///
/// ```
/// # use devkit_config::Config;
/// # let cfg = Config::parse(r#"
/// [todo.postgres]
/// root = "factory"
/// # "#).unwrap();
/// # assert_eq!(cfg.todo.postgres.root, "factory");
/// # assert_eq!(Config::parse("").unwrap().todo.postgres.root, "devkit");
/// ```
#[derive(Debug, Clone, JsonSchema, Deserialize, Serialize)]
#[serde(default, deny_unknown_fields)]
pub struct PostgresConfig {
    /// The database tenant containing this workflow's todos and activity.
    /// Defaults to `devkit`. This is independent of node templates.
    pub root: String,
    /// Read the connection URL, when the environment lacks it, from this
    /// Doppler project, before the secrets file. Hooks reuse the URL Doppler
    /// last gave, kept in devkit's state directory, until it ages out or
    /// fails to connect.
    pub doppler_project: Option<String>,
    /// The Doppler config to read it from. Doppler's own default when absent.
    pub doppler_config: Option<String>,
    /// A PEM file of CA certificates to trust, besides the bundled and
    /// platform roots, when verifying the database's certificate. Supabase
    /// signs its certificates with its own CA, which its dashboard offers
    /// for download. Read from `~/.config/devkit/config.toml` (or
    /// `$DEVKIT_CONFIG`) alone and ignored in a project's `devkit.toml`, so
    /// a checkout cannot add a CA your connection trusts.
    pub ca_file: Option<String>,
}

impl Default for PostgresConfig {
    fn default() -> Self {
        Self {
            root: "devkit".into(),
            doppler_project: None,
            doppler_config: None,
            ca_file: None,
        }
    }
}

/// Where `[todo] backend = "supabase"` reaches the todo database: a
/// Supabase project's Data API, with the optional key
/// `DEVKIT_TODO_SUPABASE_KEY` resolves to.
///
/// ```
/// # use devkit_config::Config;
/// # let cfg = Config::parse(r#"
/// [todo.supabase]
/// url = "https://abcdefghijklmnop.supabase.co"
/// doppler_project = "swarm"
/// # "#).unwrap();
/// # let sb = &cfg.todo.supabase;
/// # assert_eq!(sb.doppler_project.as_deref(), Some("swarm"));
/// # assert_eq!(sb.root, "devkit");
/// # assert!(Config::parse("[todo.supabase]\nkey = \"x\"\n").is_err());
/// ```
#[derive(Debug, Clone, JsonSchema, Deserialize, Serialize)]
#[serde(default, deny_unknown_fields)]
pub struct SupabaseConfig {
    /// The project's API URL, `https://<project-ref>.supabase.co`. Read
    /// from `~/.config/devkit/config.toml` (or `$DEVKIT_CONFIG`) alone and
    /// ignored in a project's `devkit.toml`, so a checkout cannot send your
    /// key elsewhere. `DEVKIT_TODO_SUPABASE_URL` overrides it.
    pub url: Option<String>,
    /// The database tenant containing this workflow's todos, the one
    /// `[todo.postgres] root` names on machines that connect directly.
    /// Defaults to `devkit`.
    pub root: String,
    /// Read the key, when the environment lacks it, from this Doppler
    /// project, before the secrets file. Hooks reuse the key Doppler last
    /// gave, kept in devkit's state directory, until it ages out.
    pub doppler_project: Option<String>,
    /// The Doppler config to read it from. Doppler's own default when absent.
    pub doppler_config: Option<String>,
}

impl Default for SupabaseConfig {
    fn default() -> Self {
        Self {
            url: None,
            root: "devkit".into(),
            doppler_project: None,
            doppler_config: None,
        }
    }
}

/// The `devkitd` supervisor: whether it starts, how long it lingers, and the
/// crash-loop, memory, and health policies it applies to supervised servers.
///
/// ```
/// # use devkit_config::Config;
/// # let cfg = Config::parse(r#"
/// [daemon]
/// enabled         = true
/// memory_warn_mb  = 1024
/// memory_limit_mb = 2048   # soft: SIGTERM, then the crash path respawns
/// memory_action   = "restart"
/// memory_max_mb   = 4096   # hard: the kernel OOM-kills the tree
/// # "#).unwrap();
/// # assert!(cfg.daemon.enabled);
/// # assert_eq!(cfg.daemon.memory_action, "restart");
/// # assert!(cfg.daemon.memory_max_mb > cfg.daemon.memory_limit_mb);
/// # assert_eq!(cfg.daemon.max_restarts, 5);
/// ```
///
/// The ordering in that example is the one to keep: the soft action is the
/// graceful first responder, and the kernel cap is the backstop for a spike
/// too fast for the poll loop.
#[derive(Debug, JsonSchema, Deserialize, Serialize)]
#[serde(default)]
pub struct DaemonConfig {
    /// Run gate: autostart the daemon only when true, `DEVKIT_DAEMON=1` is
    /// set, or `--supervise` is passed.
    pub enabled: bool,
    /// Exit after this many idle seconds with zero clients AND zero supervised
    /// children. Env: `DEVKIT_DAEMON_IDLE_SECS`.
    pub idle_timeout_secs: u64,
    /// Crash-loop guard: restarts allowed within `restart_window_secs`. Every
    /// restart path (crash, health probe, memory) spends this one budget.
    /// Env: `DEVKIT_DAEMON_MAX_RESTARTS`.
    pub max_restarts: u32,
    /// Length of the sliding window the `max_restarts` budget is counted over.
    /// Env: `DEVKIT_DAEMON_RESTART_WINDOW`.
    pub restart_window_secs: u64,
    /// Log a loud line past this supervised tree-RSS in MB (0 = off). Warns
    /// only; it restarts nothing. Env: `DEVKIT_DAEMON_MEM_WARN_MB`.
    pub memory_warn_mb: u64,
    /// Take `memory_action` past this tree-RSS in MB (0 = off). A restart needs
    /// `memory_action = "restart"`. Env: `DEVKIT_DAEMON_MEM_LIMIT_MB`.
    pub memory_limit_mb: u64,
    /// Action when tree-RSS crosses `memory_limit_mb`: "warn" (log a line) or
    /// "restart" (SIGTERM and let the crash path respawn). Any other value
    /// falls back to warn. Env: `DEVKIT_DAEMON_MEMORY_ACTION`.
    pub memory_action: String,
    /// Consecutive supervision ticks at or over `memory_limit_mb` before the
    /// restart action fires (debounces transient allocation spikes). A tick
    /// is 500 ms.
    /// Env: `DEVKIT_DAEMON_MEM_LIMIT_TICKS`.
    pub memory_limit_ticks: u32,
    /// Hard kernel memory ceiling per supervised tree, in MB (0 = off,
    /// Linux-only). A breach OOM-kills the tree and the crash path respawns it.
    /// Set above memory_limit_mb. Needs a delegated cgroup-v2 subtree, which
    /// `devkitd install-service` sets up; without one it warns once and falls
    /// back to the soft action. Env: `DEVKIT_DAEMON_MEM_MAX_MB`.
    pub memory_max_mb: u64,
    /// Health-probe interval in seconds; 0 disables probing (no probe thread).
    /// A server judged hung is SIGTERMed and respawned through the crash path.
    /// Env: `DEVKIT_DAEMON_HEALTH_PROBE_SECS`.
    pub health_probe_secs: u64,
    /// Consecutive probe failures, after the server first answers, before it
    /// is judged hung. Env: `DEVKIT_DAEMON_HEALTH_FAIL_THRESHOLD`.
    pub health_fail_threshold: u32,
}

impl Default for DaemonConfig {
    fn default() -> Self {
        DaemonConfig {
            enabled: false,
            idle_timeout_secs: 1800,
            max_restarts: 5,
            restart_window_secs: 60,
            memory_warn_mb: 0,
            memory_limit_mb: 0,
            memory_action: "warn".to_string(),
            memory_limit_ticks: 3,
            memory_max_mb: 0,
            health_probe_secs: 0,
            health_fail_threshold: 3,
        }
    }
}

/// What `devkit brief` emits. All default on: the hooks ship enabled and
/// config decides whether they produce anything, so turning the output off is
/// one line rather than a hook-wiring task. A section with nothing to report
/// is omitted whatever its switch says; a switch turned off suppresses the
/// section, and its bullets, even when the checkout has something to put in
/// it. The brief's intro names only the sections that survive. Personal
/// defaults belong in `~/.config/devkit/config.toml`, overridden per project.
///
/// ```
/// # use devkit_config::Config;
/// # let cfg = Config::parse(r#"
/// [brief]
/// locks = false
/// pins  = false
/// # "#).unwrap();
/// # assert!(!cfg.brief.locks);
/// # assert!(cfg.brief.enabled);
/// # assert!(cfg.brief.apps);
/// ```
#[derive(Debug, JsonSchema, Deserialize, Serialize)]
#[serde(default)]
pub struct BriefConfig {
    /// The whole brief, read before any work is done. A malformed `[brief]`
    /// table falls back to the defaults rather than withholding the brief.
    pub enabled: bool,
    /// The library-versions section.
    pub pins: bool,
    /// The lock lines: the lock-enforcement sentence, or the `lockm` line when
    /// writes are not enforced. Whether sessions ever share this checkout is
    /// not something devkit can observe, so it is a switch rather than a probe.
    pub locks: bool,
    /// The apps section and the `devrun up` bullet. With it off, app tasks
    /// join the task list. Live servers this worktree holds are reported
    /// regardless: a bound port is a fact about the machine, not a listing the
    /// brief chose to carry.
    pub apps: bool,
    /// The task list, the task names on app lines, and the `devrun task`
    /// bullets.
    pub tasks: bool,
    /// The rules section: which of a file's rules reach the session on their
    /// own and how to list the rest. It appears only while `[rules]` is
    /// enabled and its source has rules to read.
    pub rules: bool,
}

impl Default for BriefConfig {
    fn default() -> Self {
        BriefConfig {
            enabled: true,
            pins: true,
            locks: true,
            apps: true,
            tasks: true,
            rules: true,
        }
    }
}

/// The `devkit-mcp` server. The plugins register it unconditionally and a
/// harness may re-enable a server the user switched off, so config is where
/// it stays off.
///
/// ```
/// # use devkit_config::Config;
/// # let cfg = Config::parse(r#"
/// [mcp]
/// enabled = false
/// # "#).unwrap();
/// # assert!(!cfg.mcp.enabled);
/// # assert!(Config::parse("").unwrap().mcp.enabled);
/// ```
#[derive(Debug, JsonSchema, Deserialize, Serialize)]
#[serde(default)]
pub struct McpConfig {
    /// Whether the server offers its tools. Off, it still answers the
    /// handshake but lists no tools and refuses every call. Read once at
    /// startup from the directory the harness started it in, so a change lands
    /// on the next session or reconnect. A config that fails to load leaves it
    /// on.
    pub enabled: bool,
}

impl Default for McpConfig {
    fn default() -> Self {
        McpConfig { enabled: true }
    }
}

/// Commands run on a devkit lifecycle event. Most keys are named
/// `{before,after}_<event>` after the state change rather than the command
/// that reached it; `after_end` is the exception and names its run, because a
/// run-level event has exactly one caller and no worktree state to be named
/// for. Each key holds a list of argv arrays — no shell, so pipes, `&&`, and
/// globs are not available. A hook that fails to render, spawn, or exit zero
/// warns on stderr and the remaining hooks still run. Output is captured and
/// discarded. A `devkit.toml` that fails to load leaves `workspace end` with no
/// hooks, so none of its keys run.
///
/// ```
/// # use devkit_config::Config;
/// # let cfg = Config::parse(r#"
/// [hooks]
/// after_worktree_create = [["zoxide", "add", "{{ worktree }}"]]
/// after_worktree_remove = [["zoxide", "remove", "{{ worktree }}"]]
/// after_end             = [["alacritree", "project", "refresh"]]
/// # "#).unwrap();
/// # assert_eq!(cfg.hooks.after_worktree_create[0][0], "zoxide");
/// # assert_eq!(cfg.hooks.after_worktree_create[0][2], "{{ worktree }}");
/// # assert_eq!(cfg.hooks.after_end.len(), 1);
/// ```
///
/// Each key is an array, so a deeper `devkit.toml` replaces the whole list
/// rather than appending to it. A project defining a key drops the
/// machine-wide list from `~/.config/devkit/config.toml` entirely.
#[derive(Debug, Default, JsonSchema, Deserialize, Serialize)]
#[serde(default)]
pub struct HooksConfig {
    /// Runs once in the root of a worktree `workspace setup` or
    /// `pr checkout` has just created, after its apps are prepared and
    /// after the command has reported the worktree. Each argv element is
    /// rendered as minijinja over `worktree`, `branch`, `ticket` (also named
    /// `issue`), `slug`, `apps`, `prefix`, `role`, and `[templates.variables]`.
    /// Output is discarded, so the command's JSON stays the last line on
    /// stdout.
    pub after_worktree_create: Vec<Vec<String>>,

    /// Runs once in the root of each worktree `workspace end` is about to
    /// remove, after `[preserve]` has copied its files out and before any
    /// removal in the run starts. Worktrees run one at a time, in confirmed
    /// order. Rendered over the same keys as `after_worktree_remove`. A
    /// failing hook warns and the worktree is still removed. A worktree
    /// kept back or skipped fires nothing.
    pub before_worktree_remove: Vec<Vec<String>>,

    /// Runs once per worktree `workspace end` removed, after every removal in
    /// the run has finished, in the main repository root. `ticket`, `slug`
    /// and `apps` come from the `.devkit/ticket.toml` record read before the
    /// removal. Rendered over `worktree`, `branch`, `ticket` (also named
    /// `issue`), `slug`, `apps`, `prefix`, `worktree_root`, `primary`, and
    /// `[templates.variables]`. A worktree kept back or skipped fires nothing.
    /// Runs after the run's summary, so a failing hook never un-reports a
    /// removal, and is skipped with a warning when the main repository root
    /// does not resolve.
    pub after_worktree_remove: Vec<Vec<String>>,

    /// Runs once at the end of a `workspace end` run that removed at least one
    /// worktree, after every `after_worktree_remove` hook, in the main
    /// repository root. It carries `removed` (the removed paths, in confirmed
    /// order, rendered as one argv slot), `count`, `prefix`, `worktree_root`,
    /// `primary`, and `[templates.variables]`, and none of the single-worktree
    /// keys. Skipped with a warning, like `after_worktree_remove`, when the
    /// main repository root does not resolve.
    pub after_end: Vec<Vec<String>>,
}

/// Files copied out of a worktree before `workspace end` removes it. Each entry
/// names its own destination, so one run can archive different files to
/// different places. A failure warns and the worktree goes anyway, unless the
/// entry is `required`. Entries run serially in sorted name order, before any
/// removal. Symlinks are followed, the opposite of `worktree_include`, so an
/// archive may outlive the link's target.
///
/// `deny_unknown_fields` because a misspelled `required` would otherwise be
/// consumed silently, leaving the entry fail-open while the user believes the
/// files are protected.
///
/// ```
/// # use devkit_config::Config;
/// # let cfg = Config::parse(r#"
/// [preserve.scratch]
/// from     = [".scratch/"]
/// to       = "{{ worktree_root }}/archive/{{ ticket }}/scratch"
/// required = true
///
/// [preserve.notes]
/// from = ["docs/notes/*.md"]
/// to   = "{{ primary }}/.devkit/archive/{{ ticket }}"
/// # "#).unwrap();
/// # assert!(cfg.preserve["scratch"].required);
/// # assert!(!cfg.preserve["notes"].required);
/// # assert_eq!(cfg.preserve["notes"].from, ["docs/notes/*.md"]);
/// ```
///
/// `scratch` is `required`, so a failure there keeps the worktree, its branch
/// and its summary instead of removing them. `notes` warns and the worktree
/// goes.
#[derive(Debug, JsonSchema, Deserialize, Serialize)]
#[serde(deny_unknown_fields)]
pub struct PreserveConfig {
    /// Glob patterns for the files to copy, relative to the worktree root and
    /// rendered as minijinja. Name a directory (`.scratch/`) or write
    /// `.scratch/**` to archive its whole tree; `dir/*` takes direct children
    /// only. A pattern that could reach outside the worktree (absolute, rooted,
    /// holding `..`, or drive-relative like `C:scratch`) is skipped with a
    /// warning; one that matches nothing is not a failure. The default ticket
    /// summary sits under the worktree's `.devkit/`, where a pattern such as
    /// `.devkit/TICKET_SUMMARY_*.md` reaches it; a relative
    /// `templates.ticket_summary_path` puts it outside, where no pattern does.
    pub from: Vec<String>,
    /// Destination directory, rendered as minijinja over `worktree`, `branch`,
    /// `ticket` (also named `issue`), `slug`, `apps`, `prefix`,
    /// `worktree_root`, `primary` and `[templates.variables]`. Ticket fields
    /// come from the worktree's `.devkit/ticket.toml` and render empty
    /// without one, and `primary` fails when the primary checkout cannot be
    /// resolved. Must render to a non-empty absolute path outside every
    /// worktree the run removes; the filesystem decides that, so a symlink,
    /// `..` or case difference does not slip past. Created when the first
    /// file lands. An existing file there is truncated and rewritten, so an
    /// interrupted copy leaves a short file. Two worktrees writing one
    /// filename into the same `to` collide; render `{{ ticket }}` into it.
    pub to: String,
    /// Keep the worktree, its branch and its summary when this entry warns,
    /// and exit non-zero. Governs errors only, never an empty match.
    #[serde(default)]
    pub required: bool,
}

/// Rule injection settings. When an agent is about to write a file, devkit
/// injects the rules governing it from a prebuilt JSON index.
///
/// Injection fires on the structured edits the write stage allows (`Edit`,
/// `Write`, `MultiEdit`, `NotebookEdit`, `apply_patch`), whether or not
/// `[harness] enforce_writes` is on; shell writes inject nothing. Each rule
/// fires once per session, and compaction resets that record. Only targets
/// inside the repository inject. Separately, the session-start and
/// post-compact hooks print the repository's `must` rules through
/// `devkit rules context`.
///
/// ```
/// # use devkit_config::Config;
/// # let cfg = Config::parse(r#"
/// [rules]
/// enabled = true
/// min_severity = "should"
/// per_event_limit = 5
/// source = "file"
/// # "#).unwrap();
/// # assert!(cfg.rules.enabled);
/// # assert_eq!(cfg.rules.min_severity, "should");
/// # assert_eq!(cfg.rules.per_event_limit, 5);
/// ```
#[derive(Debug, JsonSchema, Deserialize, Serialize)]
#[serde(default)]
pub struct RulesConfig {
    /// Rule and file injection as a whole.
    pub enabled: bool,
    /// The least severe rule still injected: `must`, `should` or `can`.
    pub min_severity: String,
    /// How many rules and files one event may inject.
    pub per_event_limit: usize,
    /// A single injected file larger than this is skipped.
    pub max_file_bytes: usize,
    /// The rendered total for one event is truncated to this.
    pub max_event_bytes: usize,
    /// Where rules are read from and where `devkit rules add|edit|remove`
    /// write: `file`, the index file at `index`; `postgres`, the repository
    /// `rules.postgres.repository` names in `repo-rules-agent`'s shared
    /// Postgres store; or `supabase`, the repository
    /// `rules.supabase.repository` names in that store reached over a
    /// Supabase project's Data API. Both remote sources are read through a
    /// local cache that session start refreshes.
    pub source: RulesSource,
    /// The `file` source's index: a `repo-rules-agent` SQLite store or a
    /// legacy JSON index, told apart by the file's contents whatever it is
    /// called. Absent means the extractor's cache directory for this
    /// checkout's main worktree, preferring its `index.sqlite` over its
    /// `index.json` as the extractor does, so a built index needs no config.
    /// `devkit rules add|edit|remove` change the same file; a SQLite store is
    /// edited under the extractor's pinning rules, so `repo-rules index`
    /// keeps the edits. When `devkit rules stats` reports no index, build one
    /// or point this at it.
    pub index: Option<String>,
    /// The `postgres` source's settings.
    pub postgres: RulesPostgresConfig,
    /// The `supabase` source's settings.
    pub supabase: RulesSupabaseConfig,
}

impl Default for RulesConfig {
    fn default() -> Self {
        RulesConfig {
            enabled: true,
            min_severity: "should".to_string(),
            per_event_limit: 5,
            max_file_bytes: 16384,
            max_event_bytes: 65536,
            source: RulesSource::default(),
            index: None,
            postgres: RulesPostgresConfig::default(),
            supabase: RulesSupabaseConfig::default(),
        }
    }
}

/// The store `[rules] source` names.
#[derive(Debug, Default, Clone, Copy, PartialEq, Eq, JsonSchema, Deserialize, Serialize)]
#[serde(rename_all = "lowercase")]
pub enum RulesSource {
    /// The index file `repo-rules-agent` writes, SQLite or JSON, at
    /// `[rules] index`.
    #[default]
    File,
    /// `repo-rules-agent`'s Postgres store, at `[rules.postgres]`.
    Postgres,
    /// `repo-rules-agent`'s store over a Supabase project's Data API, at
    /// `[rules.supabase]`.
    Supabase,
}

/// Where `[rules] source = "postgres"` finds its rules: the repository
/// `repository` names in the database whose connection URL
/// `DEVKIT_RULES_DATABASE_URL` resolves to, from the environment, then this
/// Doppler scope when set, then the secrets file. The database carries
/// `repo-rules-agent`'s query schema, `repo_rules`, and the connection's role
/// reads and edits it directly.
///
/// ```
/// # use devkit_config::{Config, RulesSource};
/// # let cfg = Config::parse(r#"
/// [rules]
/// source = "postgres"
///
/// [rules.postgres]
/// repository = "0b6f6c1e-8f0e-4a43-9d55-3c0d2b1f9a10"
/// doppler_project = "repo-rules"
/// doppler_config = "dev"
/// # "#).unwrap();
/// # assert_eq!(cfg.rules.source, RulesSource::Postgres);
/// # assert_eq!(cfg.rules.postgres.doppler_config.as_deref(), Some("dev"));
/// ```
#[derive(Debug, Default, Clone, JsonSchema, Deserialize, Serialize)]
#[serde(default, deny_unknown_fields)]
pub struct RulesPostgresConfig {
    /// The repository's UUID in the store, its `repo_id`. The source reads
    /// and edits that repository's rules alone.
    pub repository: Option<String>,
    /// Read the connection URL, when the environment lacks it, from this
    /// Doppler project, before the secrets file. Hooks reuse the URL Doppler
    /// last gave, kept in devkit's state directory.
    pub doppler_project: Option<String>,
    /// The Doppler config to read it from. Doppler's own default when absent.
    pub doppler_config: Option<String>,
    /// A PEM file of CA certificates to trust, besides the bundled and
    /// platform roots, when verifying the database's certificate. Read from
    /// `~/.config/devkit/config.toml` (or `$DEVKIT_CONFIG`) alone and ignored
    /// in a project's `devkit.toml`, so a checkout cannot add a CA your
    /// connection trusts.
    pub ca_file: Option<String>,
}

/// Where `[rules] source = "supabase"` finds its rules: the repository
/// `repository` names, read through `repo-rules-agent`'s `repo_rules_api`
/// functions on a Supabase project's Data API as a signed-in user.
/// `devkit auth supabase` signs in; hooks use that session, or sign in with
/// `DEVKIT_RULES_SUPABASE_EMAIL` and `DEVKIT_RULES_SUPABASE_PASSWORD`, which
/// resolve from the environment, then this Doppler scope when set, then the
/// secrets file.
///
/// ```
/// # use devkit_config::{Config, RulesSource};
/// # let cfg = Config::parse(r#"
/// [rules]
/// source = "supabase"
///
/// [rules.supabase]
/// url = "https://abcdefghijklmnop.supabase.co"
/// repository = "0b6f6c1e-8f0e-4a43-9d55-3c0d2b1f9a10"
/// publishable_key = "sb_publishable_example"
/// callback_port = 7471           # the default; the allow list needs it exactly
/// doppler_project = "repo-rules" # optional
/// doppler_config = "ci"          # optional
/// # "#).unwrap();
/// # assert_eq!(cfg.rules.source, RulesSource::Supabase);
/// # assert_eq!(cfg.rules.supabase.doppler_config.as_deref(), Some("ci"));
/// # let bare = Config::parse("[rules.supabase]\nrepository = \"x\"\n").unwrap();
/// # assert_eq!(bare.rules.supabase.callback_port, 7471);
/// # assert!(Config::parse("[rules.supabase]\nkey = \"x\"\n").is_err());
/// ```
#[derive(Debug, Clone, JsonSchema, Deserialize, Serialize)]
#[serde(default, deny_unknown_fields)]
pub struct RulesSupabaseConfig {
    /// The project's API URL, `https://<project-ref>.supabase.co`. Read
    /// from `~/.config/devkit/config.toml` (or `$DEVKIT_CONFIG`) alone and
    /// ignored in a project's `devkit.toml`, so a checkout cannot send your
    /// session elsewhere. `DEVKIT_RULES_SUPABASE_URL` overrides it.
    pub url: Option<String>,
    /// The repository's UUID in the store, its `repo_id`. The source reads
    /// and edits that repository's rules alone.
    pub repository: Option<String>,
    /// The project's publishable key, sent as `apikey` with a signed-in
    /// user's token. Without it, requests carry no credentials, for a proxy
    /// that attaches them.
    pub publishable_key: Option<String>,
    /// The local port `devkit auth supabase` takes the browser's sign-in
    /// on. The project's redirect allow list must hold
    /// `http://localhost:<callback_port>/callback` exactly.
    pub callback_port: u16,
    /// Read the sign-in email and password, when the environment lacks
    /// them, from this Doppler project, before the secrets file. Hooks reuse
    /// what Doppler last gave, kept in devkit's state directory.
    pub doppler_project: Option<String>,
    /// The Doppler config to read them from. Doppler's own default when
    /// absent.
    pub doppler_config: Option<String>,
}

impl Default for RulesSupabaseConfig {
    fn default() -> Self {
        Self {
            url: None,
            repository: None,
            publishable_key: None,
            callback_port: 7471,
            doppler_project: None,
            doppler_config: None,
        }
    }
}

/// Files injected into an agent's context when the condition on them holds.
///
/// ```
/// # use devkit_config::Config;
/// # let cfg = Config::parse(r#"
/// [[context.files]]
/// path = "crates/devkit-ports/AGENTS.md"
///
/// [[context.files]]
/// path = "docs/deploy.md"
/// when = { harness = ["codex"], env = { DEPLOY_TARGET = "staging" } }
/// # "#).unwrap();
/// # assert_eq!(cfg.context.files.len(), 2);
/// # assert!(cfg.context.files[0].when.is_none());
/// # assert_eq!(cfg.context.files[1].when.as_ref().unwrap().harness, vec!["codex".to_string()]);
/// ```
///
/// An entry is an array element, so a deeper `devkit.toml` replaces the whole
/// list rather than appending to it, the same as `[hooks]`. Repeat the
/// parent's entries you still want.
#[derive(Debug, Default, JsonSchema, Deserialize, Serialize)]
#[serde(default)]
pub struct ContextConfig {
    pub files: Vec<ContextFile>,
}

/// One injected file. It fires once per session and counts against
/// `[rules] per_event_limit`. A missing file, a directory, non-UTF-8 content,
/// or a file over `[rules] max_file_bytes` is skipped.
#[derive(Debug, JsonSchema, Deserialize, Serialize)]
pub struct ContextFile {
    /// The file to inject, relative to the directory of the `devkit.toml` that
    /// declared it.
    pub path: String,
    /// When to inject it. Absent means: when the edited target is under this
    /// file's own directory.
    #[serde(default)]
    pub when: Option<FileCondition>,
}

/// Conditions on an injected file. Every condition present must hold.
#[derive(Debug, Default, JsonSchema, Deserialize, Serialize)]
#[serde(default)]
pub struct FileCondition {
    /// A glob over the repo-relative targets of the tool call.
    pub path: Option<String>,
    /// Harness names: `claude-code`, `codex`, `cursor`.
    pub harness: Vec<String>,
    /// Environment variables in the hook process. An empty value means
    /// "present with any value".
    pub env: std::collections::BTreeMap<String, String>,
}

/// Linear lookups that cost an extra API round trip, so each is opt-in.
///
/// ```
/// # use devkit_config::Config;
/// # let cfg = Config::parse(r#"
/// [linear]
/// resolve_pr_links = true
/// # "#).unwrap();
/// # assert!(cfg.linear.resolve_pr_links);
/// ```
///
/// The lookup authenticates with `LINEAR_API_KEY` from the environment or
/// `~/.config/devkit/secrets.toml`; no token lives in this table.
#[derive(Debug, Default, JsonSchema, Deserialize, Serialize)]
#[serde(default)]
pub struct LinearConfig {
    /// Query Linear for the issues linked to each PR in `pr list` and the
    /// `ticket.prs` MCP action, adding every linked id to the TICKET column.
    /// One extra batched round trip per 25 PRs. Fail-soft: with no key or
    /// on a Linear error the column keeps the id derived from the PR text.
    /// Linear only; under the GitHub tracker the column carries each PR's
    /// closing issues regardless.
    pub resolve_pr_links: bool,
}

/// Which GitHub repository holds this project's issues, for the GitHub
/// tracker, and where their status is kept. The repository pull requests go
/// to is `[forge] repo`, since a project on any forge has one.
///
/// Unknown keys are refused: a misspelled `issue_repo` ignored would default
/// from `origin` and query another repository's issues.
///
/// ```
/// # use devkit_config::{Config, ProjectRef};
/// # let cfg = Config::parse(r#"
/// [github]
/// issues_repo = "org/planning"
/// project = "org/3"
/// status_field = "Status"
/// # "#).unwrap();
/// # assert_eq!(cfg.github.issues_repo.as_deref(), Some("org/planning"));
/// # assert_eq!(cfg.github.project, Some(ProjectRef { owner: Some("org".into()), number: 3 }));
/// # assert!(Config::parse("[github]\nissue_repo = \"org/planning\"\n").is_err());
/// ```
#[derive(Debug, Default, Clone, JsonSchema, Deserialize, Serialize)]
#[serde(default, deny_unknown_fields)]
pub struct GithubConfig {
    /// Repository holding the issues, e.g. `org/planning`. Defaults from an
    /// `origin` remote on the GitHub host the forge names (github.com unless
    /// `[forge] host` says otherwise; an ssh alias is resolved with
    /// `ssh -G`); otherwise the error names this key.
    pub issues_repo: Option<String>,
    /// Moved to `[forge] repo`. Still parsed, so a config written before the
    /// move loads, and every command that needs the PR repository says where
    /// the key went.
    #[schemars(skip)]
    #[serde(skip_serializing_if = "Option::is_none")]
    pub pr_repo: Option<String>,
    /// The Projects v2 project whose single-select field can hold the issues'
    /// status, which `[ticket.events]` moves under the GitHub tracker:
    /// `"owner/N"`, or a bare `N` owned by `issues_repo`'s owner. Whether it
    /// holds the status is `status_source`'s to say.
    pub project: Option<ProjectRef>,
    /// The single-select field on `project` that holds the status. `Status`
    /// when unset.
    pub status_field: Option<String>,
    /// Where an issue's status is kept, for `[ticket.sync]`, `[ticket.events]`,
    /// todo pushes and `devkit doctor`: `"issue"` is the issue's own status,
    /// and `"project"` is `status_field` on `project`. Unset, it is `"project"`
    /// when `project` is set and `"issue"` when not. devkit reads and writes
    /// this one alone, and never falls back to the other. `project` still
    /// holds the other project fields under either. With `"issue"`,
    /// `workspace status` and `ticket dashboard` show an open issue's own
    /// status too; with `"project"` they show it as `Open`.
    pub status_source: Option<StatusSource>,
    /// Skip GitHub's GraphQL API. A call with a REST path goes straight to
    /// it, one request per item where GraphQL would batch them; one with
    /// none, such as `pr list`, fails naming this key. Unset, devkit tries
    /// GraphQL first and uses REST only where GitHub refuses GraphQL outright.
    /// `DEVKIT_NO_GRAPHQL` (`1`/`true`/`yes`/`on` or `0`/`false`/`no`/`off`)
    /// wins over this.
    pub no_graphql: bool,
}

impl GithubConfig {
    /// `status_field`, or `Status` when unset.
    pub fn status_field(&self) -> &str {
        self.status_field.as_deref().unwrap_or("Status")
    }

    /// `status_source`, or when unset `Project` with a `project` and `Issue`
    /// without.
    pub fn status_source(&self) -> StatusSource {
        self.status_source.unwrap_or(if self.project.is_some() {
            StatusSource::Project
        } else {
            StatusSource::Issue
        })
    }
}

/// Where a GitHub issue's status is kept.
#[derive(Debug, Clone, Copy, PartialEq, Eq, JsonSchema, Deserialize, Serialize)]
#[serde(rename_all = "snake_case")]
pub enum StatusSource {
    /// The issue's own status, from GitHub's issue statuses.
    Issue,
    /// The single-select field `status_field` on `project`.
    Project,
}

/// A GitHub Projects v2 project: its number, and its owner when that is not
/// the issues repository's owner.
#[derive(Debug, Clone, PartialEq, Eq, JsonSchema, Deserialize, Serialize)]
#[serde(try_from = "ProjectSpec", into = "ProjectSpec")]
pub struct ProjectRef {
    pub owner: Option<String>,
    pub number: u64,
}

impl ProjectRef {
    /// The account that owns the project: the one it names, or `issues_owner`,
    /// the owner of the issues repository.
    pub fn owner_or<'a>(&'a self, issues_owner: &'a str) -> &'a str {
        self.owner.as_deref().unwrap_or(issues_owner)
    }
}

/// `[github] project` as written: a bare number or `"owner/N"`.
#[derive(Debug, Clone, JsonSchema, Deserialize, Serialize)]
#[serde(untagged)]
enum ProjectSpec {
    /// Project `N` of `issues_repo`'s owner.
    Number(u64),
    /// `"owner/N"`: project `N` of the user or organization `owner`.
    Owned(String),
}

impl TryFrom<ProjectSpec> for ProjectRef {
    type Error = String;

    fn try_from(spec: ProjectSpec) -> Result<Self, String> {
        match spec {
            ProjectSpec::Number(number) => Ok(ProjectRef {
                owner: None,
                number,
            }),
            ProjectSpec::Owned(s) => s
                .split_once('/')
                .and_then(|(owner, n)| {
                    let number = n.parse().ok()?;
                    (!owner.is_empty()).then(|| ProjectRef {
                        owner: Some(owner.to_string()),
                        number,
                    })
                })
                .ok_or_else(|| format!("project `{s}`: expected a number or \"owner/N\"")),
        }
    }
}

impl From<ProjectRef> for ProjectSpec {
    fn from(p: ProjectRef) -> Self {
        match p.owner {
            Some(owner) => ProjectSpec::Owned(format!("{owner}/{}", p.number)),
            None => ProjectSpec::Number(p.number),
        }
    }
}

/// An event devkit fires on an issue it acts on.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, JsonSchema, Deserialize, Serialize)]
#[serde(rename_all = "snake_case")]
pub enum IssueEvent {
    /// `workspace setup` created the issue's worktree.
    Setup,
    /// The first agent session started in a worktree `workspace setup` created.
    Start,
    /// `pr create` opened the issue's PR or found it open.
    PrOpen,
    /// The ticket's synced todo became in progress.
    TodoStart,
    /// The ticket's synced todo became completed.
    TodoDone,
    /// The ticket's synced todo became cancelled.
    TodoCancel,
}

impl IssueEvent {
    /// Every event, in the order each fires on an issue.
    pub const ALL: [IssueEvent; 6] = [
        IssueEvent::Setup,
        IssueEvent::Start,
        IssueEvent::TodoStart,
        IssueEvent::PrOpen,
        IssueEvent::TodoDone,
        IssueEvent::TodoCancel,
    ];

    /// The `[ticket.events]` spelling, which is also the serialized form.
    pub fn as_str(self) -> &'static str {
        match self {
            IssueEvent::Setup => "setup",
            IssueEvent::Start => "start",
            IssueEvent::PrOpen => "pr_open",
            IssueEvent::TodoStart => "todo_start",
            IssueEvent::TodoDone => "todo_done",
            IssueEvent::TodoCancel => "todo_cancel",
        }
    }
}

impl std::fmt::Display for IssueEvent {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str(self.as_str())
    }
}

/// The `[ticket]` table, also read under its old name `[issue]`. Each event
/// moves the ticket's status (a Linear state, or on GitHub the one
/// `[github] status_source` names) from a `from` status to `to`; an event with
/// no table does nothing. The statuses name one board, so keep the events in
/// the repository's `devkit.toml`: tables merge key by key across layers.
///
/// ```
/// # use devkit_config::{Config, IssueEvent, ProjectRef};
/// # let cfg = Config::parse(r#"
/// [ticket.events.setup]
/// to = "Todo"
///
/// [ticket.events.start]
/// from = ["", "Todo", "Backlog"]
/// to = "In progress"
///
/// [ticket.events.pr_open]
/// to = "In review"
///
/// [ticket.events.todo_done]
/// to = "Done"
///
/// [github]
/// project = 3            # or "some-org/7"
/// status_field = "Status"
/// # "#).unwrap();
/// # let events = &cfg.ticket.events;
/// # assert_eq!(events.get(IssueEvent::Setup).unwrap().from, ["*"]);
/// # assert_eq!(events.get(IssueEvent::Start).unwrap().from, ["", "Todo", "Backlog"]);
/// # assert_eq!(events.get(IssueEvent::PrOpen).unwrap().to, "In review");
/// # assert_eq!(events.get(IssueEvent::TodoDone).unwrap().to, "Done");
/// # assert!(events.get(IssueEvent::TodoStart).is_none());
/// # assert_eq!(cfg.github.project, Some(ProjectRef { owner: None, number: 3 }));
/// ```
#[derive(Debug, Default, Clone, JsonSchema, Deserialize, Serialize)]
#[serde(default, deny_unknown_fields)]
pub struct TicketConfig {
    /// Status moves, keyed by the event that fires them. The event names are
    /// fixed, so a misspelled one is a parse error.
    pub events: TicketEventsConfig,
    /// Which tickets `devkit todo sync` brings into the todo store, and the
    /// todo status each tracker status maps to.
    pub sync: TicketSyncConfig,
    /// The fields `ticket create` and `ticket edit` write, per tracker.
    pub fields: TicketFieldsConfig,
}

/// `[ticket.sync]`: the tickets `devkit todo sync` brings in as todos on the
/// repository's node, and how their tracker statuses map to todo statuses.
/// Sync only reads the tracker. With no rules, it brings in nothing.
///
/// ```
/// # use devkit_config::{Assignee, Config, MappedStatus, ProjectRole, PushKind};
/// # let cfg = Config::parse(r#"
/// [ticket.sync]
/// push = ["status", "blocking"]
///
/// [[ticket.sync.rules]]
/// assignee = "me"
///
/// [[ticket.sync.rules]]
/// assignee = "none"
/// project_role = "lead"
/// labels = ["devkit"]
///
/// [ticket.sync.statuses]
/// "" = "pending"
/// "Backlog" = "pending"
/// "Todo" = "pending"
/// "In Progress" = "in_progress"
/// "In Review" = "in_progress"
/// "Done" = "completed"
/// "Canceled" = "cancelled"
/// # "#).unwrap();
/// # let sync = &cfg.ticket.sync;
/// # assert_eq!(sync.rules.len(), 2);
/// # assert_eq!(sync.rules[0].assignee, Some(Assignee::Me));
/// # assert_eq!(sync.rules[1].assignee, Some(Assignee::Nobody));
/// # assert_eq!(sync.rules[1].project_role, Some(ProjectRole::Lead));
/// # assert_eq!(sync.rules[1].labels, ["devkit"]);
/// # assert_eq!(sync.lookup(" in progress "), Some(MappedStatus::InProgress));
/// # assert_eq!(sync.lookup(""), Some(MappedStatus::Pending));
/// # assert_eq!(sync.lookup("Blocked"), None);
/// # assert_eq!(sync.closed_names(), ["Canceled", "Done"]);
/// # assert_eq!(sync.max_age_secs, 600);
/// # assert!(sync.pushes(PushKind::Status) && !sync.pushes(PushKind::Parent));
/// ```
#[derive(Debug, Clone, JsonSchema, Deserialize, Serialize)]
#[serde(default, deny_unknown_fields)]
pub struct TicketSyncConfig {
    /// Which tickets sync brings in: a ticket syncs when any rule matches
    /// it, and a rule matches when all its conditions hold. A ticket in a
    /// status `statuses` maps to completed or cancelled is never brought in
    /// by a rule, so the first sync imports no history.
    pub rules: Vec<MatchRule>,
    /// Each tracker status name and the todo status it maps to. Names match
    /// case-insensitively, ignoring surrounding whitespace. `""` names an
    /// open GitHub issue with no status in `[github] status_source`. A closed
    /// GitHub issue maps by its close reason instead: completed, or cancelled
    /// when closed as not planned or as a duplicate. A GitHub issue's own
    /// status that this map does not name follows its category: pending for
    /// backlog and planned, in progress for started. Any other synced ticket
    /// in a status this map does not name, two names here that match each
    /// other, or a name here no tracker status has (on Linear, no team's),
    /// fails the sync naming it, and nothing is written.
    pub statuses: std::collections::BTreeMap<String, MappedStatus>,
    /// How old, in seconds, the repository's last ticket sync may be before
    /// `devkit todo list`, `plan`, `ready` or a hook's todo injection starts
    /// one in the background. The read never waits for it, and a failed
    /// background sync holds off the next for as long.
    pub max_age_secs: u64,
    /// What a local change to a ticket's todo writes back to the ticket.
    /// `"status"`: `devkit todo start`, `done` and `cancel`, run from a
    /// checkout of the ticket's repository, move the ticket before the
    /// command returns, firing `[ticket.events]` `todo_start`, `todo_done`
    /// and `todo_cancel`; on GitHub `done` also closes the issue as
    /// completed and `cancel` as not planned. A ticket whose status changed
    /// on the tracker since the last sync stops the command instead, unless
    /// the event's `from` names that status (`"*"` does not count) or
    /// `--overwrite-tracker` is passed. `"parent"`: `devkit todo move` of a
    /// ticket todo under another ticket todo, or with `--top` from under
    /// one, makes or removes the sub-issue link (a Linear `parentId`), and
    /// a todo that is not a ticket todo can no longer go under a ticket todo,
    /// nor a ticket todo under it. `"blocking"`: `devkit todo block` and
    /// `unblock` between two ticket todos add or remove the blocked-by link
    /// (a Linear `blocks` relation). Either stops on a tracker link that
    /// changed since the last sync, a third parent or another Linear relation
    /// on the pair, unless `--overwrite-tracker` is passed. Without them, a
    /// link change between two ticket todos is refused, since the next sync
    /// would revert it. Empty, the default: todo changes fire the events in
    /// the background and never wait on the tracker.
    pub push: Vec<PushKind>,
}

/// One kind of local todo change `[ticket.sync] push` writes to the ticket.
#[derive(Debug, Clone, Copy, PartialEq, Eq, JsonSchema, Deserialize, Serialize)]
#[serde(rename_all = "snake_case")]
pub enum PushKind {
    /// Start, done and cancel.
    Status,
    /// The ticket's parent ticket.
    Parent,
    /// Blocking links between tickets.
    Blocking,
}

impl Default for TicketSyncConfig {
    fn default() -> Self {
        Self {
            rules: Vec::new(),
            statuses: std::collections::BTreeMap::new(),
            max_age_secs: 600,
            push: Vec::new(),
        }
    }
}

impl TicketSyncConfig {
    /// Whether `push` lists `kind`.
    pub fn pushes(&self, kind: PushKind) -> bool {
        self.push.contains(&kind)
    }

    /// The todo status the tracker status `name` maps to, matched
    /// case-insensitively and ignoring surrounding whitespace.
    pub fn lookup(&self, name: &str) -> Option<MappedStatus> {
        let name = name.trim();
        self.statuses
            .iter()
            .find(|(mapped, _)| mapped.trim().eq_ignore_ascii_case(name))
            .map(|(_, status)| *status)
    }

    /// The status names mapped to completed or cancelled, which rules never
    /// fetch.
    pub fn closed_names(&self) -> Vec<String> {
        self.statuses
            .iter()
            .filter(|(_, status)| {
                matches!(status, MappedStatus::Completed | MappedStatus::Cancelled)
            })
            .map(|(name, _)| name.clone())
            .collect()
    }
}

/// One `[[ticket.sync.rules]]` table. Every condition it sets must hold; a
/// table that sets none matches every open ticket.
#[derive(Debug, Default, Clone, PartialEq, Eq, JsonSchema, Deserialize, Serialize)]
#[serde(default, deny_unknown_fields)]
pub struct MatchRule {
    /// Whose ticket: `"me"` for the account devkit's tracker token belongs
    /// to, `"none"` for an unassigned ticket, or a user's login (GitHub) or
    /// name (Linear).
    pub assignee: Option<Assignee>,
    /// Linear only: the ticket's project has the authenticated account as
    /// `"lead"`, or as lead or member (`"member"`). GitHub has no project
    /// roles, so a GitHub sync with one fails naming this key.
    pub project_role: Option<ProjectRole>,
    /// Labels the ticket must carry, every one of them. Surrounding
    /// whitespace is ignored, and a blank label is a config error.
    #[serde(deserialize_with = "rule_labels")]
    pub labels: Vec<String>,
}

fn rule_labels<'de, D: serde::Deserializer<'de>>(d: D) -> Result<Vec<String>, D::Error> {
    Vec::<String>::deserialize(d)?
        .into_iter()
        .map(|label| match label.trim() {
            "" => Err(serde::de::Error::custom(
                "[ticket.sync.rules] labels: a label is blank",
            )),
            label => Ok(label.to_string()),
        })
        .collect()
}

/// Whose ticket a rule matches.
#[derive(Debug, Clone, PartialEq, Eq, JsonSchema, Deserialize, Serialize)]
#[serde(try_from = "String", into = "String")]
pub enum Assignee {
    /// `"me"`: the authenticated account.
    Me,
    /// `"none"`: no one.
    Nobody,
    /// Any other name: that user.
    User(String),
}

impl TryFrom<String> for Assignee {
    type Error = String;

    fn try_from(name: String) -> Result<Self, String> {
        Ok(match name.trim() {
            "" => return Err("assignee is blank: name a user, \"me\" or \"none\"".into()),
            "me" => Assignee::Me,
            "none" => Assignee::Nobody,
            user => Assignee::User(user.to_string()),
        })
    }
}

impl From<Assignee> for String {
    fn from(assignee: Assignee) -> Self {
        match assignee {
            Assignee::Me => "me".to_string(),
            Assignee::Nobody => "none".to_string(),
            Assignee::User(name) => name,
        }
    }
}

/// The authenticated account's role on a ticket's project.
#[derive(Debug, Clone, Copy, PartialEq, Eq, JsonSchema, Deserialize, Serialize)]
#[serde(rename_all = "snake_case")]
pub enum ProjectRole {
    /// The project's lead.
    Lead,
    /// The project's lead or one of its members.
    Member,
}

/// The todo status a tracker status maps to.
#[derive(Debug, Clone, Copy, PartialEq, Eq, JsonSchema, Deserialize, Serialize)]
#[serde(rename_all = "snake_case")]
pub enum MappedStatus {
    Pending,
    InProgress,
    Completed,
    Cancelled,
}

/// One optional status move per event.
#[derive(Debug, Default, Clone, JsonSchema, Deserialize, Serialize)]
#[serde(default, deny_unknown_fields)]
pub struct TicketEventsConfig {
    /// Fired by `workspace setup` as its last step, after the
    /// `after_worktree_create` hooks. A failed move warns and setup succeeds.
    pub setup: Option<EventTransition>,
    /// Fired by the first agent session in a worktree `workspace setup`
    /// created, once per worktree, in the background. `pr checkout`
    /// worktrees never fire it. List the states work starts from in `from`:
    /// `["*"]` lets a second worktree pull an issue back from review.
    pub start: Option<EventTransition>,
    /// Fired by `pr create`, whether it opened the PR or found one open.
    /// A failed move warns and the PR stays as it is.
    pub pr_open: Option<EventTransition>,
    /// Fired in the background when a todo `devkit todo sync` brought in for
    /// the ticket becomes in progress, by `devkit todo start` or a harness's
    /// task tool, from a checkout of the ticket's repository. Changes sync
    /// itself makes never fire it. A failed move leaves the todo as it is.
    /// With `"status"` in `[ticket.sync] push`, `devkit todo start` runs it
    /// in the foreground instead, and a failed move fails the command.
    pub todo_start: Option<EventTransition>,
    /// Fired like `todo_start` when the ticket's todo becomes completed.
    pub todo_done: Option<EventTransition>,
    /// Fired when the ticket's todo becomes cancelled, by `devkit todo
    /// cancel`, and only with `"status"` in `[ticket.sync] push`.
    pub todo_cancel: Option<EventTransition>,
}

impl TicketEventsConfig {
    /// The transition configured for `event`, if any.
    pub fn get(&self, event: IssueEvent) -> Option<&EventTransition> {
        match event {
            IssueEvent::Setup => self.setup.as_ref(),
            IssueEvent::Start => self.start.as_ref(),
            IssueEvent::PrOpen => self.pr_open.as_ref(),
            IssueEvent::TodoStart => self.todo_start.as_ref(),
            IssueEvent::TodoDone => self.todo_done.as_ref(),
            IssueEvent::TodoCancel => self.todo_cancel.as_ref(),
        }
    }

    /// Whether any event is configured.
    pub fn any(&self) -> bool {
        IssueEvent::ALL.into_iter().any(|e| self.get(e).is_some())
    }
}

/// A status move: from any status in `from` to `to`.
#[derive(Debug, Clone, PartialEq, Eq, JsonSchema, Deserialize, Serialize)]
#[serde(deny_unknown_fields)]
pub struct EventTransition {
    /// The statuses the issue may move from. `*` matches any status, but never
    /// a closed GitHub issue's own status, so only a `from` that names that
    /// status reopens the issue. The empty string matches an issue with no
    /// status (on GitHub, one with none in `[github] status_source`). Names
    /// match case-insensitively, ignoring surrounding whitespace. `["*"]` when
    /// unset.
    #[serde(default = "any_status")]
    pub from: Vec<String>,
    /// The status the issue moves to, matched like `from`. An issue already
    /// there is left alone, whatever `from` says. GitHub's own `Duplicate`
    /// status needs the original issue, so it cannot be a `to`.
    pub to: String,
}

fn any_status() -> Vec<String> {
    vec!["*".to_string()]
}

/// A git forge devkit's PR commands can talk to.
#[derive(Debug, Clone, Copy, PartialEq, Eq, JsonSchema, Deserialize, Serialize)]
#[serde(rename_all = "lowercase")]
pub enum ForgeKind {
    /// github.com, or GitHub Enterprise Server through `host`.
    Github,
    /// gitlab.com, or a self-managed GitLab through `host`.
    Gitlab,
    /// Forgejo or Gitea. codeberg.org unless `host` names another instance.
    Forgejo,
    None,
}

impl ForgeKind {
    /// The `[forge] kind` spelling, which is also the serialized form.
    pub fn as_str(self) -> &'static str {
        match self {
            ForgeKind::Github => "github",
            ForgeKind::Gitlab => "gitlab",
            ForgeKind::Forgejo => "forgejo",
            ForgeKind::None => "none",
        }
    }
}

impl std::fmt::Display for ForgeKind {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str(self.as_str())
    }
}

/// Where this project's pull requests live. Absent means detect from the
/// `origin` host: github.com, gitlab.com and codeberg.org, else no forge.
///
/// ```
/// # use devkit_config::{Config, ForgeKind};
/// # let cfg = Config::parse(r#"
/// [forge]
/// kind = "gitlab"
/// host = "gitlab.example.com"
/// repo = "platform/app"
/// # "#).unwrap();
/// # assert_eq!(cfg.forge.kind, Some(ForgeKind::Gitlab));
/// # assert_eq!(cfg.forge.host.as_deref(), Some("gitlab.example.com"));
/// # assert_eq!(cfg.forge.repo.as_deref(), Some("platform/app"));
/// # assert_eq!(Config::parse("").unwrap().forge.kind, None);
/// # assert!(Config::parse("[forge]\nrepos = \"a/b\"\n").is_err());
/// ```
#[derive(Debug, Default, Clone, JsonSchema, Deserialize, Serialize)]
#[serde(default, deny_unknown_fields)]
pub struct ForgeConfig {
    /// Force a forge instead of detecting one. With no forge, commands that
    /// read or write a pull request fail and say so; worktrees, ports, locks
    /// and docs keep working. `none` declares that this project has no pull
    /// requests, so `workspace end` finishes a worktree once its tracker issue
    /// is done, its tree is clean and its commits are on a remote.
    /// Detection that finds no forge holds that verdict open instead,
    /// because `workspace end` deletes branches. `devkit doctor`'s `forge`
    /// row shows which forge resolved and why.
    pub kind: Option<ForgeKind>,
    /// The forge's hostname, for a self-hosted instance such as GitHub
    /// Enterprise Server or a company GitLab. Defaults to the kind's public
    /// host: github.com, gitlab.com, or codeberg.org. Needs `kind`.
    pub host: Option<String>,
    /// Repository pull requests are opened against, e.g. `upstream/app`, or
    /// `group/subgroup/app` on GitLab. Defaults from an `origin` remote on the
    /// forge's host (an ssh alias is resolved with `ssh -G`). `pr list
    /// --repo` overrides it for one run, and an ambient `GH_REPO` never does.
    pub repo: Option<String>,
}

/// Which issue tracker a project uses. Absent means detect: a resolvable
/// `LINEAR_API_KEY`, then a GitHub `origin` remote, then no tracker.
#[derive(Debug, Clone, Copy, PartialEq, Eq, JsonSchema, Deserialize, Serialize)]
#[serde(rename_all = "lowercase")]
pub enum TrackerKind {
    Linear,
    Github,
    None,
}

impl TrackerKind {
    /// The `[tracker] kind` spelling, which is also the serialized form.
    pub fn as_str(self) -> &'static str {
        match self {
            TrackerKind::Linear => "linear",
            TrackerKind::Github => "github",
            TrackerKind::None => "none",
        }
    }
}

impl std::fmt::Display for TrackerKind {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str(self.as_str())
    }
}

/// The `[tracker]` table.
///
/// ```
/// # use devkit_config::{Config, TrackerKind};
/// # let cfg = Config::parse(r#"
/// [tracker]
/// kind = "github"
/// # "#).unwrap();
/// # assert_eq!(cfg.tracker.kind, Some(TrackerKind::Github));
/// # assert_eq!(Config::parse("").unwrap().tracker.kind, None);
/// ```
///
/// Naming the kind is what stops a `LINEAR_API_KEY` exported machine-wide from
/// resolving Linear for a project that does not use it.
///
/// Every tracker question goes through the resolved tracker: `workspace
/// setup`'s slug and summary, `pr checkout`'s bare-number disambiguation,
/// `ticket dashboard`'s timeline, and the TICKET column of `pr list`.
#[derive(Debug, Default, JsonSchema, Deserialize, Serialize)]
#[serde(default)]
pub struct TrackerConfig {
    /// Force a tracker instead of detecting one. Detection also decides when
    /// no config resolves: outside any devkit project, or when the config
    /// fails to load. Every `ticket`, `workspace` and `pr` command and the
    /// `ticket.status` MCP action read it. `github` authenticates through
    /// `GH_TOKEN` or `GITHUB_TOKEN`, a token `devkit auth github` stored, or
    /// `gh auth login`. Under it a bare number is a PR, since issues and PRs
    /// share one numbering, and with no resolvable `[github] issues_repo` the
    /// project runs with no tracker. `none` declares no issue states, so a
    /// merged PR and a clean tree finish a worktree. Detection that finds
    /// nothing is different: it holds that verdict open, because `workspace
    /// end` deletes branches. `devkit doctor`'s `tracker` row shows which
    /// tracker resolved and why.
    pub kind: Option<TrackerKind>,
}

/// Width of the shared worker pool. Machine tuning rather than a project
/// convention, so it belongs in the personal layer at
/// `~/.config/devkit/config.toml` rather than a repository's `devkit.toml`.
///
/// ```
/// # use devkit_config::Config;
/// # let cfg = Config::parse(r#"
/// [parallelism]
/// threads = 8
/// # "#).unwrap();
/// # assert_eq!(cfg.parallelism.threads.unwrap().get(), 8);
/// # assert!(Config::parse("[parallelism]\nthreads = 0\n").is_err());
/// ```
#[derive(Debug, Default, JsonSchema, Deserialize, Serialize)]
#[serde(default)]
pub struct ParallelismConfig {
    /// Threads in the pool devkit shares across its parallel work, 4 when
    /// unset. `DEVKIT_THREADS` wins over this; an unparseable or zero value
    /// there is ignored. Zero is refused here rather than clamped, because
    /// rayon reads a zero thread count as one thread per core. Raising it
    /// helps most where a stat is slow, such as a Windows drive under WSL.
    pub threads: Option<std::num::NonZeroUsize>,
}

/// Pull-request checks. `pr create` reads this table from the `devkit.toml`
/// committed at the repository root at the branch's merge base with the PR
/// base, never from the working tree or a local layer, so a branch cannot
/// loosen the gates on its own PR.
///
/// ```
/// # use devkit_config::{Config, GateMode};
/// # let cfg = Config::parse(r#"
/// [pr]
/// test_files = ["spec/**/*_spec.rb", "**/*.test.ts"]
///
/// [pr.gates]
/// weakened_tests = "advise"
/// # "#).unwrap();
/// # assert_eq!(cfg.pr.gates.weakened_tests, GateMode::Advise);
/// # assert_eq!(cfg.pr.test_files, ["spec/**/*_spec.rb", "**/*.test.ts"]);
/// # let empty = Config::parse("").unwrap();
/// # assert_eq!(empty.pr.gates.weakened_tests, GateMode::Require);
/// # assert!(empty.pr.test_files.contains(&"**/*.test.*".to_string()));
/// # assert!(Config::parse("[pr.gates]\nweakened_tests = \"maybe\"\n").is_err());
/// # assert!(Config::parse("[pr.gates]\nweakend_tests = \"off\"\n").is_err());
/// ```
#[derive(Debug, Clone, PartialEq, JsonSchema, Deserialize, Serialize)]
#[serde(default, deny_unknown_fields)]
pub struct PrConfig {
    /// Glob patterns, relative to the repository root, for the files that
    /// count as tests. `**` spans directories and `*` stays within one. When
    /// unset, the usual Rust, JS/TS and Python layouts: `tests/` and `test/`
    /// directories, `__tests__/`, `*.test.*` and `*.spec.*`, `*_test.rs`,
    /// `test_*.py` and `*_test.py`. Unit tests inline in a Rust source file
    /// are outside the defaults. Deleting a matching file is flagged in any
    /// language; the other weakened-test rules read only Rust, JS/TS and
    /// Python files.
    pub test_files: Vec<String>,
    /// One key per PR gate.
    pub gates: PrGates,
    /// The keys whose signature on a waiver record lets `pr waive-verify
    /// --signed` write the waiver without a terminal, for an agent caller
    /// too. Read only from `.config/devkit/config.toml` under the home that
    /// the account database records, never through `$DEVKIT_CONFIG`, `$HOME`
    /// or a project's `devkit.toml`, so a caller cannot trust a key of its
    /// own.
    pub signed_waivers: Option<SignatureFormat>,
}

impl Default for PrConfig {
    fn default() -> Self {
        Self {
            test_files: default_test_files(),
            gates: PrGates::default(),
            signed_waivers: None,
        }
    }
}

impl PrConfig {
    /// The `[pr]` table of one `devkit.toml` layer's text, the defaults when
    /// it has none. The rest of the layer is not read, so a key this build
    /// does not know elsewhere in it does not stop the gates loading.
    pub fn from_layer(text: &str) -> Result<Self> {
        Self::from_table(toml::from_str(text).context("parsing devkit.toml")?)
    }

    /// The `[pr]` table of one parsed layer, as [`PrConfig::from_layer`]
    /// reads it.
    pub fn from_table(mut table: toml::Table) -> Result<Self> {
        match table.remove("pr") {
            None => Ok(Self::default()),
            Some(pr) => pr.try_into().context("parsing devkit.toml's [pr] table"),
        }
    }
}

/// The parsed config layer at `path`, `None` when no file is there. For a
/// setting that only one named file may set, read apart from the merged
/// layers.
pub fn read_user_layer(path: &Path) -> Result<Option<toml::Table>> {
    match std::fs::read_to_string(path) {
        Ok(body) => toml::from_str(&body)
            .map(Some)
            .with_context(|| format!("parsing config layer {}", path.display())),
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => Ok(None),
        Err(e) => Err(e).with_context(|| format!("reading config layer {}", path.display())),
    }
}

/// The test-file patterns that apply when `[pr] test_files` is unset.
pub fn default_test_files() -> Vec<String> {
    [
        "**/tests/**",
        "**/test/**",
        "**/__tests__/**",
        "**/*.test.*",
        "**/*.spec.*",
        "**/*_test.rs",
        "**/*_tests.rs",
        "**/test_*.py",
        "**/*_test.py",
    ]
    .map(String::from)
    .to_vec()
}

/// The PR gates and how hard each one holds. A gate applies to a PR an
/// agent opens with `pr create`.
///
/// ```
/// # use devkit_config::{Config, Gate, GateMode};
/// # let cfg = Config::parse(r#"
/// [pr.gates]
/// verify = "require"
/// verify_task = "verify"
/// verify_args = { scope = "all" }
/// repro = "advise"
/// repro_task = "test-one"
/// repro_no_tests_exit = 4
/// # "#).unwrap();
/// # let gates = cfg.pr.gates.all();
/// # assert_eq!(gates[1].1, GateMode::Require);
/// # let Gate::Verify(required) = &gates[1].0 else { panic!() };
/// # assert_eq!(required.command(), "devrun task verify --arg scope=all");
/// # let Gate::Repro(task) = &gates[2].0 else { panic!() };
/// # assert_eq!(gates[2].1, GateMode::Advise);
/// # assert_eq!(task.no_tests_exit, Some(4));
/// # assert_eq!(task.command("a b"), "devrun task test-one --arg 'selector=a b'");
/// # let spaced = devkit_config::RequiredTask {
/// #     task: "verify".into(),
/// #     args: [("msg".to_string(), "it's  two".to_string())].into(),
/// # };
/// # assert_eq!(spaced.command(), r"devrun task verify --arg 'msg=it'\''s  two'");
/// # assert_eq!(Config::parse("").unwrap().pr.gates.all().len(), 1);
/// # assert!(Config::parse("[pr.gates]\nverify_task = \" \"\n").is_err());
/// # assert!(Config::parse("[pr.gates]\nrepro_task = \"\"\n").is_err());
/// ```
#[derive(Debug, Clone, PartialEq, Eq, Default, JsonSchema, Deserialize, Serialize)]
#[serde(default, deny_unknown_fields)]
pub struct PrGates {
    /// Flags a test file the branch deletes, a test file with fewer test
    /// declarations or assertions than at the merge base, an existing test
    /// file with more skip markers (`#[ignore]`, `.skip(`, `.skipIf(`,
    /// `.todo(`, `@pytest.mark.skip`, ...) or a new `.only(`, and a new
    /// tautological assertion such as `assert!(true)`. A line starting
    /// `Test changes:` in the PR body clears the flags. `devkit pr
    /// weakened-tests` runs the same check outside `pr create`.
    pub weakened_tests: GateMode,
    /// Requires a passing run of `verify_task` with `verify_args`: one the
    /// run ledger records as exiting 0 on a clean tree at exactly the commit
    /// the PR opens at. A run at an earlier commit, on a dirty tree or with
    /// other args does not count. The PR body gets a Verification section
    /// built from that run, or saying NOT RUN when there is none; a human's
    /// PR gets the section without being refused. When the PR changes what
    /// the task executes, as the `devkit.toml` files committed at the merge
    /// base and at HEAD define it, the section shows the change; the change
    /// refuses nothing. Off while `verify_task` is unset.
    pub verify: GateMode,
    /// The task the `verify` gate requires a passing run of, as `devrun task`
    /// names it.
    #[serde(deserialize_with = "non_blank_task")]
    pub verify_task: Option<String>,
    /// The template args the `verify` gate's run must have been given with
    /// `--arg` or `--arg-file`, no more and no fewer.
    pub verify_args: std::collections::BTreeMap<String, String>,
    /// Checks each `Done when` item of the worktree's issue that ends
    /// `(proof: repro <selector>)` red to green: in a throwaway worktree at
    /// HEAD with every changed non-test path restored to the merge base,
    /// `repro_task` given `--arg selector=<selector>` must fail, and at HEAD
    /// it must pass. `require` refuses an agent's PR when a selector passes
    /// with the fix reverted or matches no test; anything else the check
    /// finds, such as a changed file holding both test and source changes,
    /// an item with no marker, or a check that could not run, is shown in
    /// the PR body's Verification section and refuses nothing. A human's PR
    /// is never refused. `devkit pr repro` runs the same check outside
    /// `pr create`. Off while `repro_task` is unset.
    pub repro: GateMode,
    /// The task the `repro` gate runs each selector through, as `devrun
    /// task` names it. It takes the selector as the template variable
    /// `selector` and hands it to the test runner verbatim.
    #[serde(deserialize_with = "non_blank_repro_task")]
    pub repro_task: Option<String>,
    /// The exit code `repro_task` exits with when its selector matches no
    /// test, as `cargo nextest run` exits 4 and pytest exits 5. Unset, a
    /// selector matching no test is caught only when it also passes with
    /// the fix reverted.
    pub repro_no_tests_exit: Option<i32>,
}

fn non_blank_task<'de, D: serde::Deserializer<'de>>(d: D) -> Result<Option<String>, D::Error> {
    non_blank(d, "verify_task")
}

fn non_blank_repro_task<'de, D: serde::Deserializer<'de>>(
    d: D,
) -> Result<Option<String>, D::Error> {
    non_blank(d, "repro_task")
}

fn non_blank<'de, D: serde::Deserializer<'de>>(
    d: D,
    key: &str,
) -> Result<Option<String>, D::Error> {
    let task = String::deserialize(d)?;
    if task.trim().is_empty() {
        return Err(serde::de::Error::custom(format!(
            "{key} is blank: name a task, or remove the key"
        )));
    }
    Ok(Some(task))
}

impl PrGates {
    /// Each gate this config can apply, with its mode, in a stable order.
    /// `verify` is left out while it names no task.
    pub fn all(&self) -> Vec<(Gate, GateMode)> {
        let Self {
            weakened_tests,
            verify,
            verify_task,
            verify_args,
            repro,
            repro_task,
            repro_no_tests_exit,
        } = self;
        let mut gates = vec![(Gate::WeakenedTests, *weakened_tests)];
        if let Some(task) = verify_task {
            let required = RequiredTask {
                task: task.clone(),
                args: verify_args.clone(),
            };
            gates.push((Gate::Verify(required), *verify));
        }
        if let Some(task) = repro_task {
            let repro_task = ReproTask {
                task: task.clone(),
                no_tests_exit: *repro_no_tests_exit,
            };
            gates.push((Gate::Repro(repro_task), *repro));
        }
        gates
    }
}

/// One PR gate, named by its `[pr.gates]` key.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Gate {
    WeakenedTests,
    Verify(RequiredTask),
    Repro(ReproTask),
}

impl Gate {
    /// The gate's `[pr.gates]` key.
    pub fn key(&self) -> &'static str {
        match self {
            Self::WeakenedTests => "weakened_tests",
            Self::Verify(_) => "verify",
            Self::Repro(_) => "repro",
        }
    }
}

/// The task the `repro` gate runs each selector through.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ReproTask {
    pub task: String,
    /// The exit code that says the selector matched no test.
    pub no_tests_exit: Option<i32>,
}

impl ReproTask {
    /// The `devrun task` command line that runs `selector`, quoted as
    /// [`RequiredTask::command`] quotes it.
    pub fn command(&self, selector: &str) -> String {
        RequiredTask {
            task: self.task.clone(),
            args: [("selector".to_string(), selector.to_string())].into(),
        }
        .command()
    }
}

/// The task run the `verify` gate requires.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct RequiredTask {
    pub task: String,
    pub args: std::collections::BTreeMap<String, String>,
}

impl RequiredTask {
    /// The `devrun task` command line that makes such a run, each word
    /// quoted for a POSIX shell where it needs it.
    pub fn command(&self) -> String {
        let mut out = format!("devrun task {}", shell_word(&self.task));
        if !self.args.is_empty() {
            out.push(' ');
            out.push_str(&arg_flags(&self.args));
        }
        out
    }
}

/// `args` as the `--arg` flags that pass them, space separated and quoted
/// as [`RequiredTask::command`] quotes them; empty for no args.
pub fn arg_flags(args: &std::collections::BTreeMap<String, String>) -> String {
    args.iter()
        .map(|(k, v)| format!("--arg {}", shell_word(&format!("{k}={v}"))))
        .collect::<Vec<_>>()
        .join(" ")
}

fn shell_word(word: &str) -> String {
    let plain = |c: char| c.is_ascii_alphanumeric() || "_-./:=,@%+".contains(c);
    if !word.is_empty() && word.chars().all(plain) {
        word.to_string()
    } else {
        format!("'{}'", word.replace('\'', r"'\''"))
    }
}

/// How hard a PR gate holds.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default, JsonSchema, Deserialize, Serialize)]
#[serde(rename_all = "lowercase")]
pub enum GateMode {
    /// The check does not run.
    Off,
    /// The check runs, and its findings are listed in the PR body without
    /// holding the PR back.
    Advise,
    /// The check runs, and a finding the PR body does not account for
    /// refuses the PR.
    #[default]
    Require,
}

impl GateMode {
    pub fn as_str(self) -> &'static str {
        match self {
            Self::Off => "off",
            Self::Advise => "advise",
            Self::Require => "require",
        }
    }
}

/// The state a PR is opened in by `pr create` when neither `--draft` nor
/// `--ready` is passed.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "lowercase")]
pub enum PrCreateState {
    /// Opened as a draft. Reviewers are notified only once it is marked ready.
    #[default]
    Draft,
    /// Opened ready for review.
    Ready,
}

impl std::fmt::Display for PrCreateState {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            Self::Draft => f.write_str("draft"),
            Self::Ready => f.write_str("ready"),
        }
    }
}

/// Project-wide paths and branch conventions. Each key is independently
/// optional and empty (or, for `apps_dir`/`pr_base`/`stray_scan_width`, its own
/// documented default) when unset; an empty path or branch key is not
/// validated at config load, and what happens when it is used is up to the
/// feature that reads it.
///
/// `worktree_root`, `baseline_dir` and `doppler_yaml` resolve once, when the
/// config loads. `${VAR}` becomes that environment variable, and an unset one
/// is an error naming the key and the variable; `$$` is a literal `$`, and a
/// `$` followed by anything else is left alone. A leading `~/` then becomes
/// `$HOME`. A path still relative anchors to what its key names, never to the
/// working directory, and `.` and `..` fold out. `branch_prefix` gets the
/// `${VAR}` step only.
///
/// `worktree_root` and `baseline_dir` anchor to the layer that declared them,
/// so a project can commit this table as it stands and have it hold on every
/// machine:
///
/// ```
/// # use devkit_config::Config;
/// # let cfg = Config::parse(r#"
/// [defaults]
/// worktree_root = "../myproject_worktrees"
/// baseline_dir  = "../myproject_worktrees/_baselines"
/// baseline_ref  = "origin/main"
/// # "#).unwrap();
/// # assert_eq!(cfg.defaults.baseline_ref, "origin/main");
/// # assert_eq!(cfg.defaults.apps_dir, "apps");
/// # assert!(cfg.defaults.branch_prefix.is_empty());
/// ```
///
/// Only `branch_prefix` is personal. Put it in `devkit.local.toml`, or write
/// `"${USER}/"`.
#[derive(Debug, JsonSchema, Deserialize, Serialize)]
pub struct Defaults {
    /// Directory ticket worktrees are created under. Names a location on this
    /// machine, so a relative value anchors to the directory of the config
    /// layer that declared it, even when that layer is the repository's main
    /// checkout. Defaults to the primary checkout's `_worktrees` sibling, e.g.
    /// `~/git/example_worktrees` beside `~/git/example`.
    #[serde(default)]
    pub worktree_root: String,
    /// Prefix on branches created by `workspace setup`, e.g. `you/`. `${VAR}`
    /// expands, as in `"${USER}/"`, and nothing else does.
    #[serde(default)]
    pub branch_prefix: String,
    /// Git ref the baseline server tracks, e.g. `origin/staging`. Defaults to
    /// the remote's default branch from `origin/HEAD`; when neither resolves,
    /// set this or run `git remote set-head origin -a`.
    #[serde(default)]
    pub baseline_ref: String,
    /// Directory baseline worktrees are created under, one per fork-point
    /// commit, each made on demand. Anchors like `worktree_root`. Defaults to
    /// `_baselines` under `worktree_root`. `devrun baseline prune` reclaims
    /// only directories carrying devkit's `.devkit/baseline.toml` marker, and
    /// only once no worktree's `.devkit/ticket.toml` names them. A directory
    /// here without that marker is reported and never touched. A baseline
    /// devkit expects whose marker is missing is rebuilt in place, and one
    /// whose marker cannot be read is refused.
    #[serde(default)]
    pub baseline_dir: String,
    /// Path to the repo's `doppler.yaml`; its `setup` paths seed app path
    /// inference. Names a file inside the repository, so a relative value
    /// anchors to the checkout reading the config: each worktree resolves its
    /// own copy. Leave empty and every app needs its own `path`.
    #[serde(default)]
    pub doppler_yaml: String,
    /// Repo-relative directory apps live under (e.g. "apps"). Used to infer app
    /// paths from doppler.yaml and to detect changed apps in a diff.
    #[serde(default = "default_apps_dir")]
    pub apps_dir: String,
    /// Base branch `pr create` opens PRs against (e.g. "main",
    /// "staging"). `--base` overrides it for one run.
    #[serde(default = "default_pr_base")]
    pub pr_base: String,
    /// State `pr create` opens a PR in when neither `--draft` nor
    /// `--ready` is given. Draft by default, so a new PR never lands in
    /// anyone's review queue until it is marked ready.
    #[serde(default)]
    pub pr_create_state: PrCreateState,
    /// Refuse any run that would leave a PR ready for review with no human
    /// GitHub reviewer other than its own author: `pr create --ready`,
    /// `pr ready`, and the draft-to-ready flip in `pr review request`.
    /// Off by default.
    #[serde(default)]
    pub require_pr_reviewer: bool,
    /// The `[templates.variables]` name whose `--arg` carries a PR's proof.
    /// When set, an agent's `pr create` or `pr edit` in a ticket worktree is
    /// refused before the push unless that proof answers every item of the
    /// issue's `Done when` or `Acceptance criteria` section, each on a line
    /// starting with the item's number (`2. <evidence>`). An issue with no
    /// such section is refused too. `pr proof` runs the same check alone,
    /// with no push and no PR. Unset by default.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub pr_proof_variable: Option<String>,
    /// Glob patterns for status-check names to discount from a PR's CHECK
    /// verdict — e.g. a deploy left red by an unfinished PR. Matched
    /// case-insensitively against each check's name; a PR reads green when only
    /// ignored checks fail, and the ignored failures are still surfaced in the
    /// triage output rather than hidden. It has no effect on a PR whose single
    /// checks the token cannot read.
    #[serde(default)]
    pub ignored_checks: Vec<String>,
    /// Width of each app's port-band scan window for stray detection:
    /// ports `[base_port, base_port + stray_scan_width)`. Default 64.
    #[serde(default = "default_stray_scan_width")]
    pub stray_scan_width: u16,
    /// Glob patterns (relative to the primary checkout's root) for untracked
    /// local files `workspace setup` and `pr checkout` copy into a new
    /// worktree, and `workspace sync-includes` into existing ones. Existing
    /// destinations are left alone, and a failed copy warns. Anchor patterns
    /// (`apps/*/.env.local`): `**` descends into `node_modules`. `a/**` matches
    /// every path below `a`, direct children included; a bare `**` covers the
    /// checkout root. A directory match or a trailing `/` copies recursively,
    /// reading the whole subtree into memory first.
    ///
    /// A symlink is reproduced as a link to the same target; on Windows that
    /// needs Developer Mode or administrator rights, and a refused link warns
    /// and is skipped. A symlinked directory that is a pattern's own anchor
    /// (`linked/**`) is walked through; write `linked/` to get the link.
    #[serde(default)]
    pub worktree_include: Vec<String>,
    /// Write the ticket summary file on every `workspace setup`, as though
    /// `--summary` were passed. `--summary` / `--no-summary` still win for one
    /// run. Its path and body come from `templates.ticket_summary_path` and
    /// `templates.ticket_summary`.
    #[serde(default)]
    pub ticket_summary: bool,
}

/// Written out rather than derived so the defaulted table matches what serde
/// fills in for an omitted key; a derived `Default` would silently disagree on
/// `apps_dir`, `pr_base`, and `stray_scan_width`.
impl Default for Defaults {
    fn default() -> Self {
        Defaults {
            worktree_root: String::new(),
            branch_prefix: String::new(),
            baseline_ref: String::new(),
            baseline_dir: String::new(),
            doppler_yaml: String::new(),
            apps_dir: default_apps_dir(),
            pr_base: default_pr_base(),
            pr_create_state: PrCreateState::default(),
            require_pr_reviewer: false,
            pr_proof_variable: None,
            ignored_checks: Vec::new(),
            stray_scan_width: default_stray_scan_width(),
            worktree_include: Vec::new(),
            ticket_summary: false,
        }
    }
}

fn default_apps_dir() -> String {
    "apps".to_string()
}

fn default_pr_base() -> String {
    "main".to_string()
}

fn default_stray_scan_width() -> u16 {
    64
}

/// A team member's handle mapping (Slack user-id, GitHub login, etc.). No
/// token lives here: `SLACK_TOKEN` resolves from the environment or
/// `~/.config/devkit/secrets.toml`.
///
/// ```
/// # use devkit_config::Config;
/// # let cfg = Config::parse(r#"
/// [people.alice]
/// slack  = "U0XXXXXXXXX"
/// github = "alice-gh"
/// # "#).unwrap();
/// # assert_eq!(cfg.people["alice"].slack.as_deref(), Some("U0XXXXXXXXX"));
/// # assert_eq!(cfg.people["alice"].github.as_deref(), Some("alice-gh"));
/// ```
#[derive(Debug, JsonSchema, Deserialize, Serialize)]
pub struct Person {
    /// Slack user or channel id, e.g. `U0XXXXXXXXX`. Omit it for a person
    /// with tracker accounts only; `pr review` then cannot notify them.
    #[serde(default)]
    pub slack: Option<String>,
    /// GitHub login requested as the PR reviewer when this alias is passed to
    /// `pr review request --to`, and written for a `user` ticket field on
    /// GitHub. Omit and the alias only gets Slacked.
    #[serde(default)]
    pub github: Option<String>,
    /// Linear user id, written for a `user` ticket field on Linear.
    #[serde(default)]
    pub linear: Option<String>,
}

/// A file written into an app's directory during `workspace setup`, before the
/// app's `setup` commands run. Parent directories are created. Existing files
/// are left untouched unless `overwrite` is set.
///
/// ```
/// # use devkit_config::Config;
/// # let cfg = Config::parse(r#"
/// [apps.web]
/// base_port = 4100
/// launch    = ["next", "dev", "-p", "{{ port }}"]
///
/// [[apps.web.prep_files]]
/// path    = ".env.local"
/// content = """
/// SOME_FEATURE_FLAG=dummy
/// """
/// # "#).unwrap();
/// # let prep = &cfg.apps["web"].prep_files[0];
/// # assert_eq!(prep.path, ".env.local");
/// # assert_eq!(prep.content, "SOME_FEATURE_FLAG=dummy\n");
/// # assert!(!prep.overwrite);
/// ```
#[derive(Debug, Clone, JsonSchema, Deserialize, Serialize)]
pub struct PrepFile {
    /// Target path, relative to the app's directory.
    pub path: String,
    /// File contents, rendered as minijinja over `prefix`, `ticket` (also
    /// named `issue`), `slug`, `apps`, `app`, `branch`, `worktree`, `role` and
    /// `[templates.variables]`, then written with no newline added. Emit a
    /// literal `{{` with `{% raw %}...{% endraw %}`.
    pub content: String,
    /// Overwrite an existing file rather than skipping it.
    #[serde(default)]
    pub overwrite: bool,
}

/// One step of a sequence task: run a sibling command task, or bring an app up.
///
/// ```
/// # use devkit_config::{Config, Step};
/// # let cfg = Config::parse(r#"
/// [tasks.stack]
/// steps = [{ task = "api-build" }, { up = "api" }]
/// # "#).unwrap();
/// # assert_eq!(
/// #     cfg.tasks["stack"].steps,
/// #     vec![Step::Task("api-build".into()), Step::Up("api".into())],
/// # );
/// ```
#[derive(Debug, Clone, JsonSchema, Deserialize, Serialize, PartialEq)]
#[serde(rename_all = "lowercase")]
pub enum Step {
    /// Name of a sibling command task to run at this point in the sequence.
    Task(String),
    /// Name of an app to bring up. Idempotent: an app already running in this
    /// worktree is reported rather than spawned again.
    Up(String),
}

/// One entry of a task's `run`, each rendering exactly one minijinja template
/// and differing only in what it does with the result.
///
/// ```
/// # use devkit_config::{Config, RunAction, RunArg};
/// # let cfg = Config::parse(r#"
/// [tasks.stage]
/// run = ["git", "add", "--", { split = "{{ files }}", on = ";" }]
/// # "#).unwrap();
/// # let run = &cfg.tasks["stage"].run;
/// # assert_eq!(run[0], RunArg::from("git"));
/// # assert_eq!(
/// #     run[3],
/// #     RunArg::Action(RunAction::Split { split: "{{ files }}".into(), on: ";".into() }),
/// # );
/// ```
///
/// `devrun task stage --arg 'files=new file.txt;other.txt'` reaches `git` as
/// four arguments, the space in the first filename included, because devkit
/// execs the argv rather than handing it to a shell.
#[derive(Debug, Clone, PartialEq, JsonSchema, Deserialize, Serialize)]
#[serde(untagged)]
pub enum RunArg {
    /// Renders to exactly one argument, whatever the result contains.
    Scalar(String),
    /// A table naming what to do with the rendered result.
    Action(RunAction),
}

/// A `run` entry written as a table. Each action is recognized by its own
/// template key, so the key sets of any two actions must stay disjoint.
///
/// `deny_unknown_fields` because actions are matched untagged: without it a
/// misspelled key alongside a well-formed `split`/`on` pair deserializes
/// silently, and the typo changes nothing the author can see.
#[derive(Debug, Clone, PartialEq, JsonSchema, Deserialize, Serialize)]
#[serde(untagged, deny_unknown_fields)]
pub enum RunAction {
    /// Renders, then splits on `on` (never empty) into a run of separate
    /// arguments. A template rendering empty contributes no arguments at all.
    /// Pick an `on` the values cannot contain. Splits come last in `run`,
    /// after at least two plain entries, or the command guard cannot recognize
    /// the task.
    Split { split: String, on: String },
}

impl RunArg {
    /// The minijinja template this entry renders. Port scanning and variable
    /// discovery read it without caring which variant produced it.
    pub fn template(&self) -> &str {
        match self {
            Self::Scalar(s) => s,
            Self::Action(RunAction::Split { split, .. }) => split,
        }
    }
}

impl From<String> for RunArg {
    fn from(value: String) -> Self {
        Self::Scalar(value)
    }
}

impl From<&str> for RunArg {
    fn from(value: &str) -> Self {
        Self::Scalar(value.into())
    }
}

/// A canned oneshot invoked by name via `devrun task`: either a command
/// (`run`, optionally scoped to an `app` for cwd + static_env) or a sequence
/// (`steps`). Exactly one of `run`/`steps` must be set; a sequence task
/// carries no `app`/`env`. Validated at resolution, not at parse.
///
/// ```
/// # use devkit_config::Config;
/// # let cfg = Config::parse(r#"
/// [tasks.api-prod-build]
/// description = "prod nitro build (node-server preset)"
/// app = "api-prod"        # run in this app's dir, inherit its static_env
/// run = ["doppler", "run", "-c", "dev_local",
///        "--preserve-env=NITRO_PRESET", "--", "bun", "nitro", "build"]
/// env = { NITRO_PRESET = "node-server" }
///
/// [tasks.commit]
/// run = ["git", "commit", "-m", "{% if ticket is defined %}{{ ticket }}: {% endif %}{{ msg }}"]
/// guard = true            # redirect an agent's own `git commit` here
///
/// [tasks.profile-lab-os]
/// description = "prod api + profiled lab-os, wired together"
/// steps = [
///   { task = "api-prod-build" },
///   { up = "api-prod" },
/// ]
/// # "#).unwrap();
/// # let build = &cfg.tasks["api-prod-build"];
/// # assert_eq!(build.app.as_deref(), Some("api-prod"));
/// # assert_eq!(build.env["NITRO_PRESET"], "node-server");
/// # assert_eq!(cfg.tasks["commit"].guard, Some(true));
/// # assert!(cfg.tasks["profile-lab-os"].run.is_empty());
/// # assert_eq!(cfg.tasks["profile-lab-os"].steps.len(), 2);
/// ```
///
/// `msg` is an arg of the `commit` task: no `[templates.variables]` entry
/// supplies it, so `devrun task commit --arg msg=...` is required.
#[derive(Debug, Default, Clone, JsonSchema, Deserialize, Serialize)]
pub struct TaskConfig {
    /// One line shown in `devrun task --list` and the session brief.
    #[serde(default)]
    pub description: Option<String>,
    /// App whose directory the task runs in, inheriting that app's
    /// `static_env`. Omit to run at the repo root.
    #[serde(default)]
    pub app: Option<String>,
    /// The command as one argv (program + args), run in the foreground with
    /// its exit code propagated. Every entry is a minijinja template over
    /// `{{ port }}`, `ports['<app>']`, `[templates.variables]`, and `ticket`
    /// (also named `issue`), `slug`, `branch` from the worktree; any other name
    /// read is an arg of the task, required unless a variable supplies a
    /// default. Minijinja's `default` filter and `is defined` do not make
    /// an arg optional. `ticket`, `issue`, `slug` and `branch` are
    /// undefined outside a ticket worktree, so a task run in both guards
    /// them with `{% if ticket is defined %}`. The program must be a plain
    /// string. A Doppler invocation is refused for `prd` the same as an
    /// app's `launch`. Mutually exclusive with `steps`.
    #[serde(default)]
    pub run: Vec<RunArg>,
    /// A sequence run in order, stopping at the first failure, each step a
    /// command task or an `up`. Each step re-resolves its ports and gates
    /// immediately before it runs. A sequence sets only `description` and
    /// `steps`, and cannot name another sequence. Mutually exclusive with
    /// `run`.
    #[serde(default)]
    pub steps: Vec<Step>,
    /// Env vars set for this task, rendered like `run`, layered over the app's
    /// `static_env` and under the CLI's `--env-file` and `--env`. Tasks get no
    /// `url_env` wiring; reference the app through `ports[...]`.
    #[serde(default)]
    pub env: std::collections::BTreeMap<String, String>,
    /// Command tasks only: apps whose server must be live in this worktree
    /// when the task executes. Each name must be referenced through
    /// `ports['<app>']` (not `{{ port }}`); an `--env` override of every value
    /// referencing it waives the check and the allocation. References in
    /// `run` cannot be overridden.
    #[serde(default)]
    pub require_live: Vec<String>,
    /// Force the command guard's decision for this task instead of deriving it.
    /// `true` always redirects a matching command to `devrun task <name>`;
    /// `false` never does. Absent derives from whether devkit changes the
    /// process at all.
    #[serde(default)]
    pub guard: Option<bool>,
    /// Args this task requires beyond what `[templates.variables]` markings
    /// say, as name to marking. A task entry beats a variable entry, including
    /// relaxing one to `never`. Neither can lower the derived floor: an arg
    /// with no default is required whatever this says. Each name must be an
    /// arg the task reads. A sequence step inherits its task's markings.
    #[serde(default)]
    pub required_args: std::collections::BTreeMap<String, Required>,
}

/// Longest branch `workspace setup` renders before it shortens the slug to fit,
/// and the width the `workspace status` branch column renders before eliding.
/// One number so a branch devkit created is never the one the table has to cut.
pub const DEFAULT_BRANCH_MAX: usize = 46;
/// Longest worktree directory name `workspace setup` renders. Shorter than the
/// branch limit because a directory name is charged against a filesystem path
/// limit and a branch name is not.
pub const DEFAULT_WORKTREE_DIR_MAX: usize = 24;
/// Longest worktree directory name `pr checkout` renders.
pub const DEFAULT_CHECKOUT_WORKTREE_DIR_MAX: usize = 46;

pub const DEFAULT_BRANCH: &str = "{{ prefix }}{{ slug }}";
pub const DEFAULT_WORKTREE_DIR: &str = "{{ slug }}";
pub const DEFAULT_PR_TITLE: &str = "{{ input }}";
pub const DEFAULT_PR_BODY: &str = "{{ input }}";
pub const DEFAULT_TICKET_TITLE: &str = "{{ input }}";
pub const DEFAULT_TICKET_BODY: &str = "{{ input }}";
pub const DEFAULT_REVIEW_REQUEST: &str = "{{ input }} {{ pr_url }}";
pub const DEFAULT_REVIEW_FINISH: &str = "{{ input }} {{ pr_url }}";
pub const DEFAULT_COMMIT_MESSAGE: &str = r#"{{- subject | trim }}
{%- if body | trim %}

{{ body | trim }}
{%- endif %}
{%- if coauthors | trim(" ;") %}
{% for c in coauthors | split(";") | map("trim") | reject("eq", "") %}
Co-authored-by: {{ c }}
{%- endfor %}
{%- endif %}"#;
pub const DEFAULT_TICKET_SUMMARY_PATH: &str =
    "{{ worktree }}/.devkit/TICKET_SUMMARY_{{ ticket }}.md";
pub const DEFAULT_TICKET_SUMMARY: &str = "\
# {{ ticket }}: {{ title }}\n\
\n\
- **Ticket:** {{ url }}\n\
{% if parent %}- **Parent:** {{ parent }}\n{% endif %}\
{% if project %}- **Project:** {{ project }}\n{% endif %}\
- **Worktree:** {{ worktree }}\n\
- **Branch:** {{ branch }}\n\
{% if apps %}- **Apps in scope:** {{ apps | join(\", \") }}\n{% endif %}\
- **State / assignee:** {{ state }} / {{ assignee }}\n\
- **Priority{% if estimate %} / estimate{% endif %}:** {{ priority }}\
{% if estimate %} / {{ estimate }}{% endif %}\n\
{% if labels %}- **Labels:** {{ labels | join(\", \") }}\n{% endif %}\
\n\
## Description\n\
\n\
{{ description }}\n\
\n\
## Summary\n\
\n\
## Pointers\n";

pub const DEFAULT_CHECKOUT_WORKTREE_DIR: &str =
    "{{ pr_number }}-{{ pr_title }}{% if linear_id %}_[{{ linear_id }}]{% endif %}";

/// Names devkit supplies when it renders a worktree's templates and hooks:
/// `role` for every worktree it creates, `sha` for a baseline, whose fork-point
/// commit it names. A `[templates.variables]` entry of the same name would be
/// shadowed silently there, because `template::render` merges variables
/// underneath the context.
///
/// Only these two. `issue`, `slug`, `branch`, `apps` and `prefix` have been
/// context keys from the start, and `ticket` names the same value as `issue`,
/// so a project may already shadow one on purpose.
const RESERVED_VARIABLES: [&str; 2] = ["role", "sha"];

/// Who must supply an `--arg` even though a default exists. `Never` is the
/// absence of a marking, not a licence to omit: the derived rule (an arg with
/// no default is required) is a floor this enum sits on top of and cannot
/// lower. `Never` is therefore meaningful only as a task-level override of a
/// variable-level marking. Who counts as an agent is `DEVKIT_CALLER`, then a
/// harness session variable, then a non-terminal stdin; a harness session
/// variable outranks `DEVKIT_CALLER=human`.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, JsonSchema, Deserialize, Serialize)]
#[serde(rename_all = "lowercase")]
pub enum Required {
    #[default]
    Never,
    Humans,
    Agents,
    Always,
}

/// One `[templates.variables]` entry: a bare string, or a table carrying a
/// `default`, a `required` marking and a `description`.
///
/// `deny_unknown_fields` for the reason `RunAction` documents: under untagged
/// matching a misspelled key beside a well-formed pair deserializes silently,
/// and the author sees no diagnostic while their guard does nothing.
///
/// ```
/// # use devkit_config::{Config, Required};
/// # let cfg = Config::parse(r#"
/// [templates.variables]
/// team = "platform"                              # a constant, never required
/// msg = { default = "wip", required = "agents" } # defaulted, but agents must pass it
/// reviewer = { required = "always" }             # declared, no default, always required
/// body = { default = "", description = "why the change was made, if the subject does not say" }
/// # "#).unwrap();
/// # let v = &cfg.templates.variables;
/// # assert_eq!(v["team"].required(), Required::Never);
/// # assert_eq!(v["msg"].default_value(), Some("wip"));
/// # assert_eq!(v["reviewer"].default_value(), None);
/// # assert!(v["body"].description().unwrap().starts_with("why"));
/// ```
///
/// `default` is the fallback used when nothing else supplies the name, which
/// is what these entries have always been: `template::render` merges them
/// underneath the context, and `--arg` overwrites them. Note that minijinja's
/// own `default` filter is a different thing and does not affect whether an
/// arg is required.
#[derive(Debug, Clone, PartialEq, Eq, JsonSchema, Deserialize, Serialize)]
#[serde(untagged, deny_unknown_fields)]
pub enum VariableDecl {
    Value(String),
    Table {
        #[serde(default, skip_serializing_if = "Option::is_none")]
        default: Option<String>,
        /// `None` is a marking the author did not write, which is not the same
        /// as one written as `never`: an unmarked valueless entry is required
        /// by the derived rule, while `required = "never"` on the same entry
        /// asks to relax that and is refused at load.
        #[serde(default, skip_serializing_if = "Option::is_none")]
        required: Option<Required>,
        /// What to pass for this arg, shown beside it where devkit asks for
        /// it: a missing-arg error (`pr create` and `pr review`
        /// included), a command-guard redirect to a task that reads it,
        /// `devkit config tasks <name>` and `devkit config variables`.
        /// Explain an arg here rather than in a guard rule's `reason`.
        #[serde(default, skip_serializing_if = "Option::is_none")]
        description: Option<String>,
    },
}

impl VariableDecl {
    /// The fallback value, absent for a declaration that only marks a name.
    pub fn default_value(&self) -> Option<&str> {
        match self {
            VariableDecl::Value(v) => Some(v),
            VariableDecl::Table { default, .. } => default.as_deref(),
        }
    }

    /// The marking, defaulted for an entry that carries none.
    pub fn required(&self) -> Required {
        match self {
            VariableDecl::Value(_) => Required::Never,
            VariableDecl::Table { required, .. } => required.unwrap_or_default(),
        }
    }

    /// What to pass, absent for a bare string or an entry that says nothing.
    pub fn description(&self) -> Option<&str> {
        match self {
            VariableDecl::Value(_) => None,
            VariableDecl::Table { description, .. } => description.as_deref(),
        }
    }

    /// The marking exactly as written, `None` when the author wrote none.
    /// Only load-time validation needs this distinction; resolution reads
    /// `required()`.
    pub fn written_required(&self) -> Option<Required> {
        match self {
            VariableDecl::Value(_) => None,
            VariableDecl::Table { required, .. } => *required,
        }
    }
}

impl From<&str> for VariableDecl {
    fn from(v: &str) -> Self {
        VariableDecl::Value(v.to_string())
    }
}

/// Config-driven minijinja templates for the ticket-lifecycle strings. Each
/// `None` field falls back to its `DEFAULT_*` constant, which reproduces the
/// historical hardcoded output. `variables` are user constants merged under
/// every render context. Rendering is strict: an undefined variable is an
/// error, so a typo surfaces on the first run.
///
/// ```
/// # use devkit_config::Config;
/// # let cfg = Config::parse(r#"
/// [templates]
/// branch              = "{{ prefix }}{{ ticket }}-{{ slug }}"
/// worktree_dir        = "{{ slug }}"
/// pr_title            = "{{ ticket }}: {{ input }}"
/// pr_body             = "Closes {{ ticket }}.\n\n{{ input }}"
/// ticket_summary_path = "{{ worktree }}/.devkit/ticket.md"
///
/// [templates.variables]
/// team = "platform"
/// # "#).unwrap();
/// # let t = &cfg.templates;
/// # assert_eq!(t.branch(), "{{ prefix }}{{ ticket }}-{{ slug }}");
/// # assert_eq!(t.pr_body(), "Closes {{ ticket }}.\n\n{{ input }}");
/// # assert_eq!(t.worktree_dir_max(), 24);
/// # assert_eq!(t.variables["team"].default_value(), Some("platform"));
/// ```
///
/// `ticket_summary_path` renders `{{ worktree }}` here, which keeps the summary
/// inside the worktree where a `[preserve]` pattern can name it; left relative
/// it is taken from `defaults.worktree_root` instead.
#[derive(Debug, JsonSchema, Deserialize, Serialize, Default)]
pub struct Templates {
    /// Branch name created by `workspace setup`. Context: `prefix`, `ticket`
    /// (also named `issue`), `slug`, `short_slug`, `apps`. Defaults to
    /// `{{ prefix }}{{ slug }}`.
    pub branch: Option<String>,
    /// Longest branch `workspace setup` will render. A derived slug is
    /// shortened on a word boundary to fit. A template whose fixed text
    /// already fills this yields the shortest slug still worth reading
    /// rather than an error, since a git ref has no hard length limit.
    /// `short_slug` is not measured by it. Defaults to 46.
    pub branch_max: Option<usize>,
    /// Worktree directory name created by `workspace setup`, relative to
    /// `defaults.worktree_root`. Same context as `branch`; defaults to
    /// `{{ slug }}`.
    pub worktree_dir: Option<String>,
    /// Longest worktree directory name `workspace setup` will render from
    /// `{{ short_slug }}`. A template whose fixed text already fills this is an
    /// error: a limit on a filesystem path that does not hold is worse than a
    /// setup that stops. Has no effect on a `worktree_dir` that does not render
    /// `{{ short_slug }}`. Defaults to 24.
    pub worktree_dir_max: Option<usize>,
    /// Worktree directory name created by `pr checkout`. Context:
    /// `pr_number`, `pr_title`, `linear_id`, `linear_title`. Titles are
    /// slugified, and the `linear_*` names are historical: they carry
    /// whichever tracker's id and title resolved, and are empty on the
    /// PR-only path. Defaults to `{{ pr_number }}-{{ pr_title }}`, plus
    /// `_[{{ linear_id }}]` when reached through an issue.
    pub checkout_worktree_dir: Option<String>,
    /// Longest worktree directory name `pr checkout` will render.
    /// `pr_title` and `linear_title` are shortened to fit, splitting the budget
    /// when a template renders both. A template whose fixed text already fills
    /// this is an error. Defaults to 46.
    pub checkout_worktree_dir_max: Option<usize>,
    /// Title of a PR rendered by `pr render` or opened by `pr
    /// create`. `{{ input }}` is the `--pr-title` argument; the rendered title
    /// must not be empty.
    pub pr_title: Option<String>,
    /// Body of a PR rendered by `pr render` or opened by `pr
    /// create`. `{{ input }}` is the `--pr-body` or `--pr-body-file` argument.
    /// `pr create` renders it only when it opens a PR, not when it reuses an
    /// open one.
    pub pr_body: Option<String>,
    /// Title of a ticket rendered by `ticket render`, created by `ticket
    /// create`, or written by `ticket edit --title`. `{{ input }}` is the
    /// `--title` argument; the rendered title must not be empty. `ticket edit`
    /// without `--title` keeps the ticket's title and does not render this.
    /// `issue_title`, its old name, is read as this key.
    pub ticket_title: Option<String>,
    /// Body of a ticket rendered by `ticket render`, created by `ticket
    /// create`, or written over an existing ticket by `ticket edit`. `{{
    /// input }}` is the `--body` argument and `ticket_title` (or
    /// `issue_title`) is the rendered title, or the ticket's current title
    /// when `ticket edit` runs without `--title`. A `[templates.variables]`
    /// entry either rendered template reads, marked `required`, must be passed
    /// as `--arg`; `ticket edit` without `--title` asks only for the ones this
    /// template reads. `issue_body`, its old name, is read as this key.
    pub ticket_body: Option<String>,
    /// Slack message sent by `pr review request`. Rendered once per
    /// recipient with `name`, `slack_id` (empty for a channel), `pr_url`,
    /// `pr_title` (the PR's own title from GitHub), `input`, and `branch`,
    /// `ticket` (also named `issue`), `slug`, `apps` from the worktree's
    /// `.devkit/ticket.toml`.
    pub review_request: Option<String>,
    /// Slack message sent by `pr review finish`. Same context as
    /// `review_request`, plus `author`.
    pub review_finish: Option<String>,
    /// Message `devkit commit` records. `subject` is the `--subject`
    /// argument, `body` the `--body` argument, and `coauthors` every
    /// `--coauthor`, `;`-separated. Defaults to the subject, then the body
    /// after a blank line, then a `Co-authored-by` trailer per co-author.
    pub commit_message: Option<String>,
    /// Where `workspace setup --summary` writes the ticket summary file. A
    /// relative path is taken from `defaults.worktree_root`, so the file
    /// sits beside the worktree and outlives it, and is refused when there
    /// is no `worktree_root`. Context: the `ticket_summary` context below.
    /// Defaults to `{{ worktree }}/.devkit/TICKET_SUMMARY_{{ ticket }}.md`:
    /// inside the worktree, or the checkout `workspace setup --here` binds,
    /// where it stays untracked and goes when `workspace end` removes the
    /// worktree.
    pub ticket_summary_path: Option<String>,
    /// Body of the file `workspace setup --summary` writes when the tracker
    /// keeps no summary of its own; a GitHub issue's non-empty body is
    /// written verbatim instead. Context: `ticket` (also named `issue`),
    /// `title`, `url`, `description`, `state`, `assignee`, `priority`,
    /// `estimate`, `labels`, `parent`, `project`, `worktree`, `branch`, `slug`,
    /// `prefix`, `apps`. A field the tracker left empty renders as the empty
    /// string, so `{% if parent %}` drops its line.
    pub ticket_summary: Option<String>,
    /// Templates no command sends, rendered by `devkit template render
    /// <name>` for the caller to deliver itself. A built-in template never
    /// takes one's name: `render` looks here first.
    #[serde(default)]
    pub custom: std::collections::BTreeMap<String, CustomTemplate>,
    /// Constants available to every template above. A context field of the same
    /// name wins, and `--arg key=value` overrides either. An entry may instead
    /// be a table carrying a `default`, a `required` marking and a
    /// `description` of what to pass. `role` and `sha` are reserved and
    /// rejected here.
    #[serde(default)]
    pub variables: std::collections::BTreeMap<String, VariableDecl>,
}

impl Templates {
    pub fn branch(&self) -> &str {
        self.branch.as_deref().unwrap_or(DEFAULT_BRANCH)
    }

    pub fn branch_max(&self) -> usize {
        self.branch_max.unwrap_or(DEFAULT_BRANCH_MAX)
    }

    pub fn worktree_dir(&self) -> &str {
        self.worktree_dir.as_deref().unwrap_or(DEFAULT_WORKTREE_DIR)
    }

    pub fn worktree_dir_max(&self) -> usize {
        self.worktree_dir_max.unwrap_or(DEFAULT_WORKTREE_DIR_MAX)
    }

    pub fn checkout_worktree_dir(&self) -> &str {
        self.checkout_worktree_dir
            .as_deref()
            .unwrap_or(DEFAULT_CHECKOUT_WORKTREE_DIR)
    }

    pub fn checkout_worktree_dir_max(&self) -> usize {
        self.checkout_worktree_dir_max
            .unwrap_or(DEFAULT_CHECKOUT_WORKTREE_DIR_MAX)
    }

    pub fn pr_title(&self) -> &str {
        self.pr_title.as_deref().unwrap_or(DEFAULT_PR_TITLE)
    }

    pub fn pr_body(&self) -> &str {
        self.pr_body.as_deref().unwrap_or(DEFAULT_PR_BODY)
    }

    pub fn ticket_title(&self) -> &str {
        self.ticket_title.as_deref().unwrap_or(DEFAULT_TICKET_TITLE)
    }

    pub fn ticket_body(&self) -> &str {
        self.ticket_body.as_deref().unwrap_or(DEFAULT_TICKET_BODY)
    }

    pub fn review_request(&self) -> &str {
        self.review_request
            .as_deref()
            .unwrap_or(DEFAULT_REVIEW_REQUEST)
    }

    pub fn ticket_summary_path(&self) -> &str {
        self.ticket_summary_path
            .as_deref()
            .unwrap_or(DEFAULT_TICKET_SUMMARY_PATH)
    }

    pub fn ticket_summary(&self) -> &str {
        self.ticket_summary
            .as_deref()
            .unwrap_or(DEFAULT_TICKET_SUMMARY)
    }

    pub fn review_finish(&self) -> &str {
        self.review_finish
            .as_deref()
            .unwrap_or(DEFAULT_REVIEW_FINISH)
    }

    pub fn commit_message(&self) -> &str {
        self.commit_message
            .as_deref()
            .unwrap_or(DEFAULT_COMMIT_MESSAGE)
    }

    /// Name to value, for building a render context. A declaration with no
    /// `default` is omitted, so a template reading it hits strict-undefined
    /// until a caller supplies the name.
    pub fn defaults(&self) -> std::collections::BTreeMap<String, String> {
        self.variables
            .iter()
            .filter_map(|(k, d)| d.default_value().map(|v| (k.clone(), v.to_string())))
            .collect()
    }

    /// Every declared name, valueless ones included. This is the `--arg`
    /// allowlist: without it a name declared only to be marked required would
    /// be unpassable.
    pub fn declared(&self) -> std::collections::BTreeSet<String> {
        self.variables.keys().cloned().collect()
    }
}

/// One `[templates.custom]` entry: a template a project writes once and an
/// agent renders with `devkit template render <name> --arg key=value`. It
/// reads `[templates.variables]` like every other template, plus `branch`,
/// and `ticket` (also named `issue`), `slug` and `apps` from the worktree's
/// `.devkit/ticket.toml`.
///
/// ```
/// # use devkit_config::Config;
/// # let cfg = Config::parse(r#"
/// [templates.custom.standup]
/// description = "Daily update for #eng-standup"
/// body = """
/// **Yesterday:** {{ yesterday }}
/// **Today:** {{ today }}
/// {% if blockers %}**Blocked on:** {{ blockers }}{% endif %}
/// """
///
/// [templates.variables]
/// yesterday = { required = "always", description = "what shipped, one line per item" }
/// today = { required = "always" }
/// blockers = { default = "" }
/// # "#).unwrap();
/// # let t = &cfg.templates.custom["standup"];
/// # assert_eq!(t.description.as_deref(), Some("Daily update for #eng-standup"));
/// # assert!(t.body.starts_with("**Yesterday:** {{ yesterday }}\n"));
/// ```
#[derive(Debug, Clone, PartialEq, Eq, JsonSchema, Deserialize, Serialize)]
#[serde(deny_unknown_fields)]
pub struct CustomTemplate {
    /// What the template is for, shown by `devkit template list` so a caller
    /// can pick the right one.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub description: Option<String>,
    /// The minijinja source. Rendering is strict: a variable nothing supplies
    /// is an error, and a trailing newline is kept.
    pub body: String,
}

/// The `url` an app is addressed at when it sets none of its own.
pub const DEFAULT_APP_URL: &str = "http://localhost:{{ port }}";

/// One runnable app. `base_port` and `launch` are required; `path` is required
/// too whenever `defaults.doppler_yaml` cannot infer the directory.
///
/// ```
/// # use devkit_config::Config;
/// # let cfg = Config::parse(r#"
/// [apps.api]
/// base_port    = 9100
/// launch       = ["doppler", "run", "-c", "dev_local", "--", "nitro", "dev", "--port", "{{ port }}"]
/// url_env      = "API_BASE_URL"
/// provides_url = true
/// static_env   = { SOME_JWT_SECRET = "local-dev-placeholder-value" }
///
/// [apps.web]
/// base_port = 4100
/// path      = "apps/web"
/// launch    = ["next", "dev", "-p", "{{ port }}"]
/// url_env   = "API_BASE_URL"
/// # "#).unwrap();
/// # assert!(cfg.apps["api"].provides_url);
/// # assert_eq!(cfg.apps["web"].path.as_deref(), Some("apps/web"));
/// # assert_eq!(cfg.apps["web"].launch.last().unwrap(), "{{ port }}");
/// # assert_eq!(cfg.apps["api"].static_env["SOME_JWT_SECRET"], "local-dev-placeholder-value");
/// ```
///
/// `web` names the provider through `url_env` rather than by port, so the two
/// apps stay wired together in every worktree.
///
/// A per-app memory cap the daemon does not enforce is the runtime's own:
/// `static_env = { NODE_OPTIONS = "--max-old-space-size=2048" }`, or a
/// `ulimit -v` wrapper in `launch`. The runtime aborts on breach and the
/// crash path respawns it. `[daemon] memory_max_mb` is the kernel-enforced
/// alternative on Linux.
#[derive(Debug, Default, JsonSchema, Deserialize, Serialize)]
pub struct AppConfig {
    /// Start of the app's port band. Each worktree is allocated its own port
    /// from here by the registry, so two worktrees never collide.
    pub base_port: u16,
    /// The complete launch command as one argv, run verbatim. devkit builds no
    /// prefix of its own, so any `doppler run -c <config> --` wrapper belongs
    /// here, and a Doppler launch whose config resolves to `prd` (or cannot be
    /// resolved) is refused. The config comes from `-c`/`--config` here, then
    /// `DOPPLER_CONFIG` in the app's env, then
    /// `doppler configure get config --scope <app dir>`. Rendered as strict
    /// minijinja over `{{ port }}`, `ports['<app>']` and
    /// `[templates.variables]`. `ports['<app>']` is that app's port in this
    /// worktree; when it is not running, devkit writes a pid-less reservation
    /// that a later `devrun up <app>` claims, so a consumer can bake the port
    /// first. A misspelled app name is an error, and a leftover `{port}` fails
    /// the launch.
    pub launch: Vec<String>,
    /// Address the app serves on, as a template over the same variables as
    /// `launch`. Defaults to `http://localhost:{{ port }}`; set it for https, a
    /// custom host, or a path prefix. It is what `devrun up` prints and what
    /// the provider wires into consumers. devkit never terminates TLS, and
    /// readiness stays a TCP probe of the port.
    #[serde(default)]
    pub url: Option<String>,
    /// Env var this app receives the `provides_url` app's URL through.
    #[serde(default)]
    pub url_env: Option<String>,
    /// This app serves the URL that consumer apps wire to via their `url_env`.
    /// Exactly one app should be marked; when several are, the first by name
    /// serves. `devrun up` of a consumer brings the provider up too.
    #[serde(default)]
    pub provides_url: bool,
    /// Commands run in the app's directory during `workspace setup`, in order.
    /// Each inner array is one argv (program + args), e.g.
    /// `[["doppler","run","-c","local","--","bun","install"]]`.
    #[serde(default)]
    pub setup: Vec<Vec<String>>,
    /// App subdirectory relative to the repo root, when it differs from the
    /// app's own name. Required unless `defaults.doppler_yaml` infers it, and
    /// wins over the inferred path when set.
    #[serde(default)]
    pub path: Option<String>,
    // Table-like fields (`static_env`, `prep_files`) kept last so the
    // serialized TOML groups scalars/arrays before the nested table and
    // array-of-tables — readable, stable output. (toml 0.8 also orders values
    // before tables on its own, so this is for source layout, not a serializer
    // requirement.)
    /// Env vars always set for this app, rendered as minijinja over the same
    /// variables as `launch`. The lowest layer: a task's `env` and the CLI's
    /// `--env` both win over it.
    #[serde(default)]
    pub static_env: HashMap<String, String>,
    /// Files written into the app's directory during `workspace setup`, before
    /// `setup` runs. A deeper layer's list replaces this one whole.
    #[serde(default)]
    pub prep_files: Vec<PrepFile>,
}

impl Config {
    pub fn parse(s: &str) -> Result<Self> {
        let mut table: toml::Table = toml::from_str(s).context("parsing devkit.toml")?;
        read_renamed_keys(&mut table).context("parsing devkit.toml")?;
        let cfg: Config = toml::Value::Table(table)
            .try_into()
            .context("parsing devkit.toml")?;
        Ok(cfg)
    }

    /// The tables of one layer's text a task's command renders from:
    /// `[tasks]`, `[apps]`, `[templates]` and `[defaults]`. The rest of the
    /// layer is not read, so a key this build does not know elsewhere in it
    /// does not stop the tasks loading.
    ///
    /// ```
    /// # use devkit_config::Config;
    /// let cfg = Config::tasks_layer("[tasks.t]\nrun = [\"x\"]\n[unknown]\nkey = 1\n").unwrap();
    /// assert!(cfg.tasks.contains_key("t"));
    /// ```
    pub fn tasks_layer(text: &str) -> Result<Self> {
        let mut table: toml::Table = toml::from_str(text).context("parsing devkit.toml")?;
        read_renamed_keys(&mut table).context("parsing devkit.toml")?;
        table.retain(|key, _| matches!(key, "tasks" | "apps" | "templates" | "defaults"));
        toml::Value::Table(table)
            .try_into()
            .context("parsing devkit.toml's tasks")
    }

    /// [`Config::tasks_layer`] across a stack of layer texts, lowest
    /// precedence first, each its own directory's `devkit.toml`: the layers
    /// a `[config] root = true` marker cuts off are dropped, and the rest
    /// merge as [`merge_layers`] merges them.
    pub fn tasks_layers(layers: &[(PathBuf, String)]) -> Result<Self> {
        let mut tables = Vec::with_capacity(layers.len());
        for (path, text) in layers {
            let mut table: toml::Table =
                toml::from_str(text).with_context(|| format!("parsing {}", path.display()))?;
            if is_root_layer(&table) {
                tables.clear();
            }
            read_renamed_keys(&mut table).with_context(|| format!("parsing {}", path.display()))?;
            table.retain(|key, _| matches!(key, "tasks" | "apps" | "templates" | "defaults"));
            tables.push((path.clone(), table));
        }
        let (merged, ..) = merge_layers(&tables);
        toml::Value::Table(merged)
            .try_into()
            .context("parsing devkit.toml's tasks")
    }
}

/// Templates renamed from their `issue_` spelling, old name first. A layer
/// may still set the old name, and `devkit template` still takes it.
pub const RENAMED_TEMPLATES: [renamed::Renamed; 4] = [
    renamed::Renamed {
        old: "issue_title",
        new: "ticket_title",
    },
    renamed::Renamed {
        old: "issue_body",
        new: "ticket_body",
    },
    renamed::Renamed {
        old: "issue_summary_path",
        new: "ticket_summary_path",
    },
    renamed::Renamed {
        old: "issue_summary",
        new: "ticket_summary",
    },
];

/// Move each key a layer sets under its old name to its current one, so
/// layers merge as though every one used the current names. A layer setting
/// one key under both names is refused: neither spelling outranks the other
/// within a file.
fn read_renamed_keys(layer: &mut toml::Table) -> Result<()> {
    rename_key(layer, "", "issue", "ticket")?;
    if let Some(toml::Value::Table(templates)) = layer.get_mut("templates") {
        for renamed::Renamed { old, new } in RENAMED_TEMPLATES {
            rename_key(templates, "templates.", old, new)?;
        }
    }
    if let Some(toml::Value::Table(defaults)) = layer.get_mut("defaults") {
        rename_key(defaults, "defaults.", "issue_summary", "ticket_summary")?;
    }
    if let Some(toml::Value::Table(harness)) = layer.get_mut("harness") {
        read_renamed_harness_keys(harness)?;
    }
    Ok(())
}

/// [`read_renamed_keys`] for one layer's `[harness]` table, which the hooks
/// merge apart from the rest of the config. On a refusal the table keeps the
/// current spelling and drops the old one.
pub fn read_renamed_harness_keys(harness: &mut toml::Table) -> Result<()> {
    rename_key(harness, "harness.", "issue_tools", "ticket_tools")
}

fn rename_key(table: &mut toml::Table, prefix: &str, old: &str, new: &str) -> Result<()> {
    let Some(value) = table.remove(old) else {
        return Ok(());
    };
    if table.contains_key(new) {
        bail!(
            "`{prefix}{old}` is the old name of `{prefix}{new}`, and one layer sets both; \
             keep only `{prefix}{new}`"
        );
    }
    table.insert(new.to_string(), value);
    Ok(())
}

/// Per-leaf record of which config layer supplied each value.
#[derive(Debug, Default)]
pub struct Provenance {
    /// Resolved layer files, lowest->highest precedence.
    pub layers: Vec<PathBuf>,
    /// Dotted config path (e.g. `apps.api.base_port`) -> file that supplied it.
    pub origin: HashMap<String, PathBuf>,
    /// Dotted config path -> the layers a higher one overrode, lowest first.
    /// A leaf only one layer sets has no entry here.
    pub shadowed: HashMap<String, Vec<Shadow>>,
}

/// A value a later config layer overrode.
#[derive(Debug, Clone, PartialEq)]
pub struct Shadow {
    /// The layer that set it.
    pub file: PathBuf,
    /// What it held there.
    pub value: toml::Value,
}

/// Deep-merge parsed layers given lowest->highest precedence. Tables merge key
/// by key; every non-table value (scalar or array) is replaced wholesale by a
/// higher layer. Records, per leaf dotted-path, the highest layer that set it.
///
/// Public because the `[harness]` probe merges that one table across the same
/// layer files without resolving the whole config, and must not carry a second
/// copy of these semantics.
pub fn merge_layers(
    layers: &[(PathBuf, toml::Table)],
) -> (
    toml::Table,
    HashMap<String, PathBuf>,
    HashMap<String, Vec<Shadow>>,
) {
    let mut merged = toml::Table::new();
    let mut seen = Seen::default();
    for (path, table) in layers {
        deep_merge(&mut merged, table, path, "", &mut seen);
    }
    (merged, seen.winner, seen.shadowed)
}

/// What each leaf has been set to so far, as the layers are merged in
/// precedence order. `value` tracks the winning value alongside its file so
/// that overwriting a leaf can record both halves of what it displaced.
#[derive(Default)]
struct Seen {
    winner: HashMap<String, PathBuf>,
    value: HashMap<String, toml::Value>,
    shadowed: HashMap<String, Vec<Shadow>>,
}

fn deep_merge(
    acc: &mut toml::Table,
    overlay: &toml::Table,
    src: &Path,
    prefix: &str,
    seen: &mut Seen,
) {
    for (k, v) in overlay {
        let path = if prefix.is_empty() {
            k.clone()
        } else {
            format!("{prefix}.{k}")
        };
        if let (Some(toml::Value::Table(at)), toml::Value::Table(ot)) = (acc.get_mut(k), v) {
            deep_merge(at, ot, src, &path, seen);
        } else {
            record_origin(&path, v, src, seen);
            acc.insert(k.clone(), v.clone());
        }
    }
}

/// Record the source file for every scalar/array leaf reachable from `v`. A
/// table recurses into its keys; everything else is a single leaf.
fn record_origin(path: &str, v: &toml::Value, src: &Path, seen: &mut Seen) {
    match v {
        toml::Value::Table(t) => {
            for (k, sub) in t {
                record_origin(&format!("{path}.{k}"), sub, src, seen);
            }
        }
        _ => {
            let prev_file = seen.winner.insert(path.to_string(), src.to_path_buf());
            let prev_value = seen.value.insert(path.to_string(), v.clone());
            if let (Some(file), Some(value)) = (prev_file, prev_value) {
                seen.shadowed
                    .entry(path.to_string())
                    .or_default()
                    .push(Shadow { file, value });
            }
        }
    }
}

/// Flatten a serialized config `Value` into `(dotted-path, leaf-value)` pairs.
/// Tables recurse; scalars and arrays are leaves. Mirrors `record_origin`'s
/// leaf model so every emitted path can be looked up in `Provenance::origin`.
pub fn flatten(v: &toml::Value, prefix: &str, out: &mut Vec<(String, toml::Value)>) {
    match v {
        toml::Value::Table(t) => {
            for (k, sub) in t {
                let path = if prefix.is_empty() {
                    k.clone()
                } else {
                    format!("{prefix}.{k}")
                };
                flatten(sub, &path, out);
            }
        }
        _ => out.push((prefix.to_string(), v.clone())),
    }
}

fn read_layer(p: &Path) -> Result<(PathBuf, toml::Table)> {
    // The recorded path is what `layer_dir` anchors this layer's relative
    // `[defaults]` paths to, so it has to be absolute however the caller
    // spelled it — an explicit `--config` and `$DEVKIT_CONFIG` both arrive
    // verbatim.
    let path = absolutize(p)?;
    let body = std::fs::read_to_string(&path)
        .with_context(|| format!("reading config layer {}", path.display()))?;
    let table: toml::Table = toml::from_str(&body)
        .with_context(|| format!("parsing config layer {}", path.display()))?;
    Ok((path, table))
}

/// A path anchored to the process's current directory, resolved lexically —
/// a config layer is routinely named relative to a directory that is not the
/// one the config describes.
fn absolutize(p: &Path) -> Result<PathBuf> {
    if p.is_absolute() {
        return Ok(p.to_path_buf());
    }
    let cwd = std::env::current_dir()
        .context("resolving the current directory to absolutize a config path")?;
    Ok(normalize_lexically(&cwd.join(p)))
}

/// The user's home directory. Windows sets `USERPROFILE` and not `HOME`, so a
/// `~` path and the personal config layer would both go missing there on `HOME`
/// alone. Matches what `devkit-common`'s `paths` resolves.
fn home_dir() -> Option<PathBuf> {
    std::env::var_os("HOME")
        .filter(|s| !s.is_empty())
        .or_else(|| std::env::var_os("USERPROFILE").filter(|s| !s.is_empty()))
        .map(PathBuf::from)
}

/// The personal fallback config layer (`~/.config/devkit/config.toml`).
/// Public so callers can tell a project-level layer from this global one.
pub fn home_config_path() -> Option<PathBuf> {
    Some(home_dir()?.join(".config/devkit/config.toml"))
}

/// The `[config]` table. Read straight off the raw layer by `is_root_layer`
/// rather than through `Config`, because it decides which layers exist before
/// there is a merged config to deserialize; this type exists so the published
/// JSON Schema can still describe it.
///
/// ```
/// # use devkit_config::LayerMarker;
/// # let doc: toml::Table = toml::from_str(r#"
/// [config]
/// root = true
/// # "#).unwrap();
/// # let marker: LayerMarker = doc["config"].clone().try_into().unwrap();
/// # assert!(marker.root);
/// ```
#[derive(Debug, Default, JsonSchema, Deserialize, Serialize)]
pub struct LayerMarker {
    /// Stop walking upward at this file, and drop
    /// `~/.config/devkit/config.toml` from the layer stack, all but its
    /// `[todo]` table, which describes the machine rather than a project.
    #[serde(default)]
    pub root: bool,
}

/// Whether a parsed layer declares `[config] root = true`.
pub(crate) fn is_root_layer(t: &toml::Table) -> bool {
    t.get("config")
        .and_then(|c| c.as_table())
        .and_then(|c| c.get("root"))
        .and_then(|r| r.as_bool())
        .unwrap_or(false)
}

/// The environment variable that names one config file to load in place of
/// every layer, as `--config` does. The harness also reads it as the global
/// config.
pub const CONFIG_VAR: &str = "DEVKIT_CONFIG";

/// The environment variable that names the `--config` file of the devkit
/// that started this process. It applies only in the checkout that
/// [`PARENT_CONFIG_CHECKOUT_VAR`] names, and it never changes the global
/// config.
pub const PARENT_CONFIG_VAR: &str = "DEVKIT_PARENT_CONFIG";

/// The environment variable that holds the root of the checkout where
/// [`PARENT_CONFIG_VAR`] applies, or empty for a directory outside any
/// checkout.
pub const PARENT_CONFIG_CHECKOUT_VAR: &str = "DEVKIT_PARENT_CONFIG_CHECKOUT";

/// The one config file the environment selects for a process in the checkout
/// at the root `checkout_root` answers: the parent's `--config` file when
/// [`PARENT_CONFIG_CHECKOUT_VAR`] names that checkout, else the
/// [`CONFIG_VAR`] file. `checkout_root` runs only when [`PARENT_CONFIG_VAR`]
/// is set, since finding a checkout can spawn a process.
pub fn env_config(checkout_root: impl FnOnce() -> Option<PathBuf>) -> Option<PathBuf> {
    env_config_from(checkout_root).map(|(_, path)| path)
}

/// [`env_config`], with the name of the variable that selected the file.
pub fn env_config_from(
    checkout_root: impl FnOnce() -> Option<PathBuf>,
) -> Option<(&'static str, PathBuf)> {
    let inherited = std::env::var_os(PARENT_CONFIG_VAR).filter(|_| {
        let owner = std::env::var_os(PARENT_CONFIG_CHECKOUT_VAR).unwrap_or_default();
        same_checkout(Path::new(&owner), checkout_root().as_deref())
    });
    match inherited {
        Some(path) => Some((PARENT_CONFIG_VAR, PathBuf::from(path))),
        None => std::env::var_os(CONFIG_VAR).map(|path| (CONFIG_VAR, PathBuf::from(path))),
    }
}

/// Whether `owner`, a [`PARENT_CONFIG_CHECKOUT_VAR`] value, names the
/// checkout at `root`. Both resolve symlinks first, since a checkout root
/// reads the same directory through different paths.
fn same_checkout(owner: &Path, root: Option<&Path>) -> bool {
    let canonical = |p: &Path| p.canonicalize().unwrap_or_else(|_| p.to_path_buf());
    match root {
        None => owner.as_os_str().is_empty(),
        Some(root) => !owner.as_os_str().is_empty() && canonical(owner) == canonical(root),
    }
}

/// Build the ordered layer list (lowest->highest precedence): the home config
/// (only its `[todo]` table when a `root = true` marker cuts it off), then the
/// project layers `project_layers` finds for `start`, then the `--option`
/// values. An explicit path or the [`env_config`] file for `checkout_root`
/// replaces the project layers and the home config, all but its `[todo]`
/// table. `pending` stands in for its file. The `--option` values alone are a
/// config, so `NoConfig` means that no file and no option applies.
fn discover(
    explicit: Option<&Path>,
    start: &Path,
    main_checkout: Option<&Path>,
    checkout_root: Option<&Path>,
    home: Option<&Path>,
    pending: Option<PendingLayer<'_>>,
    options: &Options,
) -> Result<Vec<(PathBuf, toml::Table)>> {
    let mut layers = discover_files(explicit, start, main_checkout, checkout_root, home, pending)?;
    layers.extend(options.layers());
    if layers.is_empty() {
        return Err(anyhow::Error::new(NoConfig));
    }
    Ok(layers)
}

/// The config files [`discover`] layers, without the command line's values.
fn discover_files(
    explicit: Option<&Path>,
    start: &Path,
    main_checkout: Option<&Path>,
    checkout_root: Option<&Path>,
    home: Option<&Path>,
    pending: Option<PendingLayer<'_>>,
) -> Result<Vec<(PathBuf, toml::Table)>> {
    let explicit = explicit
        .map(Path::to_path_buf)
        .or_else(|| env_config(|| checkout_root.map(Path::to_path_buf)));
    if let Some(p) = explicit {
        let mut layers: Vec<_> = home_todo_layer(home)?.into_iter().collect();
        match pending.filter(|l| l.is(&p)) {
            Some(l) => layers.push((absolutize(&p)?, l.table()?)),
            None => layers.push(read_layer(&p)?),
        }
        return Ok(layers);
    }

    let found = layers::project_layers_rooted(start, main_checkout, pending)?;

    let mut layers: Vec<(PathBuf, toml::Table)> = Vec::new();
    if found.rooted {
        layers.extend(home_todo_layer(home)?);
    } else if let Some(h) = home
        && h.is_file()
    {
        layers.push(read_layer(h)?);
    }
    // The root-barrier scan already parsed every layer it reached; reuse those
    // bodies rather than reading and parsing the same files a second time.
    for (layer, parsed) in found.layers.into_iter().zip(found.parsed) {
        match parsed {
            Some(table) => layers.push((absolutize(&layer.path)?, table)),
            None => match pending.filter(|l| l.is(&layer.path)) {
                Some(l) => layers.push((absolutize(&layer.path)?, l.table()?)),
                None => layers.push(read_layer(&layer.path)?),
            },
        }
    }

    Ok(layers)
}

/// The home config's `[todo]` table alone, as the base layer under an explicit
/// or rooted config that otherwise drops the home config. Where todos are
/// kept is a fact about the machine, so a project's config never cuts it off.
fn home_todo_layer(home: Option<&Path>) -> Result<Option<(PathBuf, toml::Table)>> {
    let Some(h) = home.filter(|h| h.is_file()) else {
        return Ok(None);
    };
    let (path, mut table) = read_layer(h)?;
    Ok(table.remove("todo").map(|todo| {
        let mut only = toml::Table::new();
        only.insert("todo".to_string(), todo);
        (path, only)
    }))
}

/// No config file exists anywhere the search looks. Carried as a distinct type
/// so a caller can tell it apart from a config that exists and fails to load:
/// the first means "not a devkit project" and warrants silence, the second is
/// a fault the user needs told about.
#[derive(Debug)]
pub struct NoConfig;

impl std::fmt::Display for NoConfig {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str(
            "no devkit.toml found (--config / $DEVKIT_CONFIG / ./devkit.toml + ./devkit.local.toml walking up / ~/.config/devkit/config.toml)",
        )
    }
}

impl std::error::Error for NoConfig {}

/// What the config layers reachable from `start` amount to. `devkit brief` and
/// `devkit doctor` both have to report a fault without failing on one, and
/// both have to stay quiet outside a devkit project — neither is possible
/// while every failure is one opaque `Err`.
#[derive(Debug, PartialEq, Eq)]
pub enum Health {
    /// No devkit.toml anywhere: not a devkit project.
    Absent,
    Ok,
    /// A config exists and does not load. The string is the full `anyhow`
    /// cause chain, which names the offending file for a parse error and the
    /// offending key for a deserialization error.
    Broken(String),
}

impl Health {
    /// Classify what a `resolve` produced. Callers that need the config itself
    /// as well as the verdict classify their own `resolve` through this, so the
    /// two can never describe different loads — a caller that resolved an
    /// explicit `--config` must not be told a discovered one is fine.
    pub fn of(resolved: &Result<(Config, Provenance)>) -> Health {
        match resolved {
            Ok(_) => Health::Ok,
            Err(e) if e.downcast_ref::<NoConfig>().is_some() => Health::Absent,
            Err(e) => Health::Broken(
                e.chain()
                    .map(|c| c.to_string())
                    .collect::<Vec<_>>()
                    .join(": "),
            ),
        }
    }
}

#[cfg(test)]
pub(crate) fn health_with_home(
    start: &Path,
    main_checkout: Option<&Path>,
    home: Option<&Path>,
    default_worktree_root: Option<&Path>,
) -> Health {
    Health::of(&resolve_with_home(
        None,
        start,
        main_checkout,
        None,
        home,
        default_worktree_root,
    ))
}

/// Resolve the effective config by layering and deep-merging all applicable
/// files. `main_checkout` is this repository's main checkout when `start` is
/// a linked worktree of one, and `checkout_root` is the repository checkout
/// `start` lives in — both resolved by the caller, because `devkit-config`
/// asks git nothing. `default_worktree_root` fills an unset
/// `[defaults] worktree_root` — also resolved by the caller, for the same
/// reason.
pub fn resolve(
    explicit: Option<&Path>,
    start: &Path,
    main_checkout: Option<&Path>,
    checkout_root: Option<&Path>,
    default_worktree_root: Option<&Path>,
    options: &Options,
) -> Result<(Config, Provenance)> {
    resolve_layers(
        explicit,
        start,
        main_checkout,
        checkout_root,
        home_config_path().as_deref(),
        default_worktree_root,
        None,
        options,
    )
}

/// [`resolve`] as it would be once `pending` is written, so a command can
/// refuse a config edit the loader would refuse before making it.
pub fn resolve_pending(
    explicit: Option<&Path>,
    start: &Path,
    main_checkout: Option<&Path>,
    checkout_root: Option<&Path>,
    default_worktree_root: Option<&Path>,
    pending: PendingLayer<'_>,
    options: &Options,
) -> Result<(Config, Provenance)> {
    resolve_layers(
        explicit,
        start,
        main_checkout,
        checkout_root,
        home_config_path().as_deref(),
        default_worktree_root,
        Some(pending),
        options,
    )
}

/// `resolve` with an injectable home-config path (tests pass a controlled path
/// or `None` so the real `~/.config/devkit/config.toml` never participates).
#[cfg(test)]
pub(crate) fn resolve_with_home(
    explicit: Option<&Path>,
    start: &Path,
    main_checkout: Option<&Path>,
    checkout_root: Option<&Path>,
    home: Option<&Path>,
    default_worktree_root: Option<&Path>,
) -> Result<(Config, Provenance)> {
    resolve_layers(
        explicit,
        start,
        main_checkout,
        checkout_root,
        home,
        default_worktree_root,
        None,
        &Options::default(),
    )
}

#[allow(clippy::too_many_arguments)]
fn resolve_layers(
    explicit: Option<&Path>,
    start: &Path,
    main_checkout: Option<&Path>,
    checkout_root: Option<&Path>,
    home: Option<&Path>,
    default_worktree_root: Option<&Path>,
    pending: Option<PendingLayer<'_>>,
    options: &Options,
) -> Result<(Config, Provenance)> {
    // Every discovered layer path, and every `[defaults]` path resolved against
    // it, must be absolute — `strays/mod.rs` uses `worktree_root` as holder
    // identity and for prefix matching, so a relative `start` (e.g. `doctor`
    // passing `.`) must not leak into that value.
    let start_buf = absolutize(start)?;
    let start = start_buf.as_path();
    let mut layers = discover(
        explicit,
        start,
        main_checkout,
        checkout_root,
        home,
        pending,
        options,
    )?;
    for (path, table) in &mut layers {
        read_renamed_keys(table)
            .with_context(|| format!("reading config layer {}", path.display()))?;
    }
    let order: Vec<PathBuf> = layers.iter().map(|(p, _)| p.clone()).collect();
    let (merged, origin, shadowed) = merge_layers(&layers);
    if let Some(warning) = check_baseline_path(&origin, home)? {
        eprintln!("{warning}");
    }
    let mut cfg: Config = toml::Value::Table(merged).try_into().with_context(|| {
        let layers: Vec<String> = order.iter().map(|p| p.display().to_string()).collect();
        format!("deserializing merged devkit config ({})", layers.join(", "))
    })?;
    reject_reserved_variables(&cfg, &origin)?;
    reject_invalid_fields(&cfg, &origin)?;
    reject_never_without_default(&cfg, &origin)?;
    resolve_defaults(
        &mut cfg,
        &origin,
        checkout_root,
        default_worktree_root,
        start,
    )?;
    let unfilled = reject_unfilled_fields(&cfg, &origin);
    let loaded = (cfg, Provenance {
        layers: order,
        origin,
        shadowed,
    });
    match unfilled {
        Ok(()) => Ok(loaded),
        Err(error) => Err(UnfilledFields {
            error,
            loaded: Box::new(loaded),
        }
        .into()),
    }
}

/// Check a leftover `defaults.baseline_path`: baselines are now per-fork-point
/// worktrees created under `defaults.baseline_dir`, not one checkout at a
/// fixed path, so the old key can no longer be honored. A project layer gets a
/// hard error naming the replacement. The home layer only gets a warning to
/// print (`Ok(Some(_))`) and is otherwise ignored — a home config is read
/// from every directory on the machine, including repositories that are not
/// devkit projects, and erroring there would fail every command run from any
/// of them. `Ok(None)` means the key is absent.
fn check_baseline_path(
    origin: &HashMap<String, PathBuf>,
    home: Option<&Path>,
) -> Result<Option<String>> {
    let Some(from) = origin.get("defaults.baseline_path") else {
        return Ok(None);
    };
    let home = home.map(absolutize).transpose()?;
    if home.as_deref() == Some(from.as_path()) {
        return Ok(Some(format!(
            "warning: `defaults.baseline_path` in {} is ignored; \
             baselines now live under `defaults.baseline_dir`",
            from.display()
        )));
    }
    bail!(
        "`defaults.baseline_path` in {} is no longer a checkout path. Set \
         `defaults.baseline_dir` to the directory baselines are created \
         under, and remove the old checkout with \
         `git worktree remove --force <path>`",
        from.display()
    );
}

/// Refuse a `[templates.variables]` entry that a render context already
/// supplies. Such an entry never reaches a template, so accepting it would
/// leave the author reading a value that is not the one being rendered.
fn reject_reserved_variables(cfg: &Config, origin: &HashMap<String, PathBuf>) -> Result<()> {
    for name in RESERVED_VARIABLES {
        if !cfg.templates.variables.contains_key(name) {
            continue;
        }
        let key = format!("templates.variables.{name}");
        let declared = match origin.get(&key) {
            Some(p) => format!(" in {}", p.display()),
            None => String::new(),
        };
        bail!(
            "`[templates.variables] {name}`{declared} is a reserved name: \
             devkit supplies `{name}` to every render context, so this value \
             would never be used. Rename the variable."
        );
    }
    Ok(())
}

/// Refuse a `[ticket.fields]` declaration no write could honour. With
/// `[tracker] kind` set, its table is checked in full and the other skipped.
/// Unset, the tracker in use is detected only later, from secrets and
/// remotes, so either table may be the unused tracker's: both get the checks
/// that hold whichever tracker is in use, and a field lacking `type` or
/// `where` waits for [`check_ticket_fields`].
fn reject_invalid_fields(cfg: &Config, origin: &HashMap<String, PathBuf>) -> Result<()> {
    if let Some(kind) = cfg.tracker.kind {
        return validate_field_table(cfg, kind, origin, true);
    }
    for kind in [TrackerKind::Github, TrackerKind::Linear] {
        validate_field_table(cfg, kind, origin, false)?;
    }
    Ok(())
}

/// Refuse an error-level `enum` with no `values` in the `[ticket.fields]`
/// tables [`reject_invalid_fields`] checks.
fn reject_unfilled_fields(cfg: &Config, origin: &HashMap<String, PathBuf>) -> Result<()> {
    let kinds = match cfg.tracker.kind {
        Some(kind) => vec![kind],
        None => vec![TrackerKind::Github, TrackerKind::Linear],
    };
    for kind in kinds {
        with_field_context(cfg, origin, |cx| {
            ticket_fields::reject_unfilled(kind, cfg.ticket.fields.for_tracker(kind), cx)
        })?;
    }
    Ok(())
}

/// A config that loads but for an error-level `enum` with no `values`,
/// which `ticket fields discover` fills in. It carries the loaded config,
/// so discover can read it.
#[derive(Debug)]
pub struct UnfilledFields {
    error: anyhow::Error,
    loaded: Box<(Config, Provenance)>,
}

impl UnfilledFields {
    /// The config as it loaded, with its provenance.
    pub fn into_loaded(self) -> (Config, Provenance) {
        *self.loaded
    }
}

impl std::fmt::Display for UnfilledFields {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        write!(f, "{:#}", self.error)
    }
}

impl std::error::Error for UnfilledFields {}

/// Refuse a declaration in `kind`'s `[ticket.fields]` table that no write
/// could honour, once `kind` is known to be the tracker in use. `origin` is
/// [`Provenance::origin`], which names the layer behind each refusal.
pub fn check_ticket_fields(
    cfg: &Config,
    kind: TrackerKind,
    origin: &HashMap<String, PathBuf>,
) -> Result<()> {
    validate_field_table(cfg, kind, origin, true)?;
    with_field_context(cfg, origin, |cx| {
        ticket_fields::reject_unfilled(kind, cfg.ticket.fields.for_tracker(kind), cx)
    })
}

fn validate_field_table(
    cfg: &Config,
    kind: TrackerKind,
    origin: &HashMap<String, PathBuf>,
    in_use: bool,
) -> Result<()> {
    with_field_context(cfg, origin, |cx| {
        ticket_fields::validate(kind, cfg.ticket.fields.for_tracker(kind), cx, in_use)
    })
}

fn with_field_context(
    cfg: &Config,
    origin: &HashMap<String, PathBuf>,
    check: impl FnOnce(&ticket_fields::FieldContext<'_>) -> Result<()>,
) -> Result<()> {
    let variables = cfg.templates.declared();
    check(&ticket_fields::FieldContext {
        status_field: cfg.github.status_field(),
        github_project: cfg.github.project.is_some(),
        template_variables: &variables,
        origin,
    })
}

/// Refuse `required = "never"` on a variable with no default. The derived rule
/// already requires such a name, `never` cannot lower that floor, and
/// honouring it would replace a named error with minijinja's strict-undefined
/// chain, which never mentions the arg.
///
/// Only a marking the author wrote is refused. A valueless entry carrying no
/// marking is the ordinary way to declare a name as passable, and stays
/// required by the derived rule.
///
/// A task's `required_args` is checked the same way: `never` there relaxes a
/// variable's marking, and with no default underneath there is no marking to
/// relax.
fn reject_never_without_default(cfg: &Config, origin: &HashMap<String, PathBuf>) -> Result<()> {
    for (name, decl) in &cfg.templates.variables {
        if decl.written_required() != Some(Required::Never) || decl.default_value().is_some() {
            continue;
        }
        // Provenance records the leaf that was written, and for a table entry
        // that is the `required` key rather than the variable itself.
        let declared = layer_note(origin, &format!("templates.variables.{name}.required"));
        anyhow::bail!(
            "`[templates.variables] {name}`{declared} sets `required = \"never\"` \
             with no `default`. An arg with nothing to fall back on is required \
             either way; give it a `default` or drop the marking."
        );
    }
    for (task, t) in &cfg.tasks {
        for (name, marking) in &t.required_args {
            if *marking != Required::Never {
                continue;
            }
            let has_default = cfg
                .templates
                .variables
                .get(name)
                .and_then(|d| d.default_value())
                .is_some();
            if has_default {
                continue;
            }
            let declared = layer_note(origin, &format!("tasks.{task}.required_args.{name}"));
            anyhow::bail!(
                "`[tasks.{task}] required_args.{name}`{declared} is `\"never\"`, but \
                 `{name}` has no `default` in `[templates.variables]`. A task can relax \
                 a marking, not the derived rule underneath it; give `{name}` a \
                 `default` or drop the entry."
            );
        }
    }
    Ok(())
}

/// ` (declared in <layer>)` when provenance knows which layer wrote `key`, and
/// nothing when it does not. An error that cannot name the layer still reads.
fn layer_note(origin: &HashMap<String, PathBuf>, key: &str) -> String {
    origin
        .get(key)
        .map(|p| format!(" (declared in {})", p.display()))
        .unwrap_or_default()
}

/// Expand `${VAR}` references in a config value. `$$` is a literal `$`; a `$`
/// followed by anything else is left alone, since it is a legal path character.
/// An unset variable is an error naming both the config key and the variable —
/// silently substituting an empty string would produce a plausible wrong path.
fn expand_vars(raw: &str, key: &str) -> Result<String> {
    let mut out = String::with_capacity(raw.len());
    let mut rest = raw;
    while let Some(i) = rest.find('$') {
        out.push_str(&rest[..i]);
        let after = &rest[i + 1..];
        if let Some(tail) = after.strip_prefix('$') {
            out.push('$');
            rest = tail;
        } else if let Some(tail) = after.strip_prefix('{') {
            let end = tail
                .find('}')
                .with_context(|| format!("`{key}`: unterminated `${{` in {raw:?}"))?;
            let name = &tail[..end];
            let val = std::env::var(name).map_err(|_| {
                anyhow::anyhow!("`{key}`: `${{{name}}}` is not set in the environment")
            })?;
            out.push_str(&val);
            rest = &tail[end + 1..];
        } else {
            out.push('$');
            rest = after;
        }
    }
    out.push_str(rest);
    Ok(out)
}

/// Resolve `.` and `..` without touching the filesystem, so one directory has
/// one spelling. `fs::canonicalize` cannot stand in: a
/// `worktree_root`, or a `[preserve]` destination, is routinely a directory
/// that does not exist yet, and on Windows canonicalizing yields a verbatim
/// `\\?\` prefix that compares unequal to every other spelling of the same
/// path. Symlinks are therefore not followed, and neither is case folded — the
/// result names the path the components spell, not the one the filesystem
/// would resolve. A caller that needs those resolved canonicalizes the deepest
/// ancestor that exists and compares that, keeping this for the paths where
/// canonicalization fails.
///
/// Every caller comparing two paths needs this first. The ports registry
/// compares holder paths as strings, and `Path::starts_with` is a
/// component-prefix test that an unresolved `..` walks straight past — so a
/// containment gate applied to raw paths accepts a path that reaches back
/// inside the tree it was meant to exclude.
///
/// `PathBuf::pop`'s boolean return can't drive this: it pops a trailing `..`
/// just as readily as a real component (`Path::new("..").parent()` is
/// `Some("")`), which would let a second `ParentDir` cancel the first instead
/// of accumulating. Components are tracked explicitly instead: a `ParentDir`
/// pops only when the top of the stack is a real named component; otherwise it
/// is either appended (relative, nothing to pop) or dropped (already at root).
pub fn normalize_lexically(p: &Path) -> PathBuf {
    use std::path::Component;
    let mut stack: Vec<Component> = Vec::new();
    let mut has_root = false;
    for c in p.components() {
        match c {
            Component::CurDir => {}
            Component::RootDir | Component::Prefix(_) => {
                has_root = true;
                stack.push(c);
            }
            Component::ParentDir => match stack.last() {
                Some(Component::Normal(_)) => {
                    stack.pop();
                }
                Some(Component::ParentDir) | None if !has_root => {
                    stack.push(c);
                }
                _ => {}
            },
            Component::Normal(_) => stack.push(c),
        }
    }
    stack.into_iter().collect()
}

/// The directory of the layer that set `key`. An `--option` value has none.
fn layer_dir<'a>(origin: &'a HashMap<String, PathBuf>, key: &str) -> Option<&'a Path> {
    origin
        .get(key)
        .filter(|p| !is_option_source(p))
        .and_then(|p| p.parent())
}

/// A `[defaults]` field that holds a path.
type DefaultsPath = for<'a> fn(&'a mut Defaults) -> &'a mut String;

/// The `[defaults]` path keys in the order they resolve, with what each names
/// and its field. `defaults.baseline_dir` defaults to a path below the
/// resolved `defaults.worktree_root`, so it resolves after it.
const DEFAULTS_PATHS: [(&str, PathKind, DefaultsPath); 3] = [
    ("defaults.worktree_root", PathKind::Host, |d| {
        &mut d.worktree_root
    }),
    ("defaults.baseline_dir", PathKind::Host, |d| {
        &mut d.baseline_dir
    }),
    ("defaults.doppler_yaml", PathKind::RepoRelative, |d| {
        &mut d.doppler_yaml
    }),
];

/// What a `[defaults]` path key names, which decides what a relative value
/// anchors to.
#[derive(Clone, Copy)]
enum PathKind {
    /// A location on this machine. Only the layer that declared it gives the
    /// value meaning, so it anchors to that layer's directory.
    Host,
    /// A file inside the repository being worked on. It anchors to the
    /// checkout reading the config, so each checkout resolves its own copy
    /// regardless of which layer declared the key.
    RepoRelative,
}

/// Expand `${VAR}`, then `~`, then anchor a still-relative path. A `Host` path
/// anchors to the config layer that declared it; a `RepoRelative` path anchors
/// to `checkout_root` when one is known, falling back to the declaring layer
/// otherwise — there is no repository to anchor to outside one. A path with
/// no layer directory, as from `--option`, anchors to `start`, the directory
/// the command runs in. Empty stays
/// empty — an unset optional path must not silently become a directory.
/// Emptiness is checked after expansion: a variable that is set but empty
/// (`export FOO=`) must resolve to `""`, not to `dir.join("")`.
fn resolve_path_key(
    raw: &str,
    key: &str,
    kind: PathKind,
    origin: &HashMap<String, PathBuf>,
    checkout_root: Option<&Path>,
    start: &Path,
) -> Result<String> {
    let expanded = expand_vars(raw, key)?;
    if expanded.is_empty() {
        return Ok(String::new());
    }
    let p = expand_tilde(&expanded);
    let anchor = match kind {
        PathKind::Host => layer_dir(origin, key),
        PathKind::RepoRelative => checkout_root.or_else(|| layer_dir(origin, key)),
    };
    let joined = match p.is_absolute() {
        true => p,
        false => anchor.unwrap_or(start).join(p),
    };
    Ok(normalize_lexically(&joined).to_string_lossy().into_owned())
}

/// Resolve every `[defaults]` value that carries a path or an environment
/// reference, in place, once, at load time.
fn resolve_defaults(
    cfg: &mut Config,
    origin: &HashMap<String, PathBuf>,
    checkout_root: Option<&Path>,
    default_worktree_root: Option<&Path>,
    start: &Path,
) -> Result<()> {
    if cfg.defaults.worktree_root.is_empty()
        && let Some(d) = default_worktree_root
    {
        cfg.defaults.worktree_root = d.to_string_lossy().into_owned();
    }
    for (key, kind, field) in DEFAULTS_PATHS {
        // Computed from the already-resolved worktree_root, so a derived value
        // is absolute before it goes through its own resolve_path_key.
        if key == "defaults.baseline_dir"
            && cfg.defaults.baseline_dir.is_empty()
            && !cfg.defaults.worktree_root.is_empty()
        {
            cfg.defaults.baseline_dir = Path::new(&cfg.defaults.worktree_root)
                .join("_baselines")
                .to_string_lossy()
                .into_owned();
        }
        let field = field(&mut cfg.defaults);
        *field = resolve_path_key(field, key, kind, origin, checkout_root, start)?;
    }
    cfg.defaults.branch_prefix =
        expand_vars(&cfg.defaults.branch_prefix, "defaults.branch_prefix")?;
    Ok(())
}

/// Expand `${VAR}` and `~` in a host path key, then anchor a still-relative one
/// to the directory that declared it, the way every other path key resolves.
///
/// Public because the `[harness]` probe reads its table outside the main
/// resolver — the hook cannot afford a full config load — and a path key there
/// must still obey the same rules. Empty stays empty: an unset optional path
/// must not silently become a directory.
pub fn resolve_host_path(raw: &str, key: &str, anchor: Option<&Path>) -> Result<PathBuf> {
    let expanded = expand_vars(raw, key)?;
    if expanded.is_empty() {
        return Ok(PathBuf::new());
    }
    let p = expand_tilde(&expanded);
    let joined = match (p.is_absolute(), anchor) {
        (true, _) | (false, None) => p,
        (false, Some(dir)) => dir.join(p),
    };
    Ok(normalize_lexically(&joined))
}

pub fn expand_tilde(p: &str) -> PathBuf {
    if let Some(rest) = p.strip_prefix("~/")
        && let Some(h) = home_dir()
    {
        return h.join(rest);
    }
    PathBuf::from(p)
}

#[cfg(test)]
pub fn tests_sample() -> &'static str {
    tests::SAMPLE
}

#[cfg(test)]
mod tests {
    use std::io::Write as _;

    use devkit_git::child_env::child_env;

    use super::*;

    #[test]
    fn a_user_layer_is_absent_parsed_or_refused() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("config.toml");
        assert_eq!(read_user_layer(&path).unwrap(), None);
        std::fs::write(&path, "[pr]\nbase = \"main\"\n").unwrap();
        let layer = read_user_layer(&path).unwrap().unwrap();
        assert_eq!(layer["pr"]["base"].as_str(), Some("main"));
        std::fs::write(&path, "[pr\n").unwrap();
        assert!(read_user_layer(&path).is_err());
    }

    pub(crate) const SAMPLE: &str = r#"
[defaults]
worktree_root = "~/git/example"
branch_prefix = "lev/"
baseline_ref = "origin/staging"
baseline_dir = "~/git/example/_baselines"
doppler_yaml = "~/git/example/app/doppler.yaml"
[apps.api]
base_port = 9100
launch = ["doppler", "run", "-c", "dev_local", "--", "nitro", "dev", "--port", "{{ port }}"]
url_env = "FOUNDRY_API_BASE_URL"
static_env = { SUPABASE_JWT_SECRET = "s" }
"#;

    #[test]
    fn tasks_layers_merge_deeper_over_shallower_and_stop_at_a_root_marker() {
        let layer = |path: &str, text: &str| (PathBuf::from(path), text.to_string());
        let outer = layer(
            "devkit.toml",
            "[tasks.a]\nrun = [\"x\"]\n[tasks.b]\nrun = [\"b\"]\n",
        );
        let inner = layer("in/devkit.toml", "[tasks.a]\nrun = [\"y\"]\n");
        let cfg = Config::tasks_layers(&[outer.clone(), inner.clone()]).unwrap();
        assert_eq!(cfg.tasks["a"].run[0].template(), "y");
        assert!(cfg.tasks.contains_key("b"));

        let rooted = layer(
            "in/devkit.toml",
            "[config]\nroot = true\n[tasks.a]\nrun = [\"y\"]\n",
        );
        let cfg = Config::tasks_layers(&[outer, rooted]).unwrap();
        assert!(
            !cfg.tasks.contains_key("b"),
            "the marker cuts off the outer layer"
        );
    }

    #[test]
    fn worktree_include_parses_and_defaults_empty() {
        let cfg: Config = toml::from_str(
            r#"
            [defaults]
            worktree_root = "/w"
            branch_prefix = "you/"
            baseline_ref = "origin/staging"
            worktree_include = ["apps/*/.env.local", ".tool-versions"]
            [apps]
            "#,
        )
        .unwrap();
        assert_eq!(cfg.defaults.worktree_include, vec![
            "apps/*/.env.local".to_string(),
            ".tool-versions".to_string()
        ]);

        let bare: Config = toml::from_str(
            r#"
            [defaults]
            worktree_root = "/w"
            branch_prefix = "you/"
            baseline_ref = "origin/staging"
            [apps]
            "#,
        )
        .unwrap();
        assert!(bare.defaults.worktree_include.is_empty());
    }
    #[test]
    fn the_rules_source_defaults_to_file_and_rejects_an_unknown_one() {
        let set = Config::parse("[rules]\nsource = \"file\"\n").unwrap();
        assert_eq!(set.rules.source, RulesSource::File);
        let unset = Config::parse("[rules]\nenabled = true\n").unwrap();
        assert_eq!(unset.rules.source, RulesSource::File);

        let err = Config::parse("[rules]\nsource = \"sqlite3\"\n").unwrap_err();
        let err = format!("{err:#}");
        assert!(err.contains("sqlite3"), "{err}");
        assert!(err.contains("`file`"), "{err}");
    }
    #[test]
    fn the_postgres_rules_source_names_its_repository() {
        let cfg = Config::parse(
            "[rules]\nsource = \"postgres\"\n[rules.postgres]\n\
             repository = \"0b6f6c1e-8f0e-4a43-9d55-3c0d2b1f9a10\"\n\
             doppler_project = \"rules\"\ndoppler_config = \"prd\"\n",
        )
        .unwrap();
        assert_eq!(cfg.rules.source, RulesSource::Postgres);
        let pg = &cfg.rules.postgres;
        assert_eq!(
            pg.repository.as_deref(),
            Some("0b6f6c1e-8f0e-4a43-9d55-3c0d2b1f9a10")
        );
        assert_eq!(pg.doppler_project.as_deref(), Some("rules"));
        assert_eq!(pg.doppler_config.as_deref(), Some("prd"));
        assert!(Config::parse("[rules.postgres]\nurl = \"postgres://x\"\n").is_err());
    }
    #[test]
    fn a_defaults_table_with_one_key_deserializes() {
        let cfg: Config = toml::from_str("[defaults]\nbranch_prefix = 'lev/'\n").unwrap();
        assert_eq!(cfg.defaults.branch_prefix, "lev/");
        assert_eq!(cfg.defaults.worktree_root, "");
        assert_eq!(cfg.defaults.baseline_ref, "");
    }
    #[test]
    fn a_config_with_a_section_but_no_defaults_resolves() {
        let dir = tempfile::tempdir().unwrap();
        std::fs::write(
            dir.path().join("devkit.toml"),
            "[config]\nroot = true\n[github]\nissues_repo = 'a/b'\n",
        )
        .unwrap();
        let (cfg, _) = resolve_with_home(None, dir.path(), None, None, None, None).unwrap();
        assert_eq!(cfg.defaults.worktree_root, "");
    }
    #[test]
    fn a_template_variable_colliding_with_a_context_key_is_rejected() {
        let dir = tempfile::tempdir().unwrap();
        std::fs::write(
            dir.path().join("devkit.toml"),
            "[config]\nroot = true\n[templates.variables]\nrole = 'x'\n",
        )
        .unwrap();
        let err = resolve_with_home(None, dir.path(), None, None, None, None).unwrap_err();
        let msg = format!("{err:#}");
        assert!(msg.contains("role"), "{msg}");
    }

    /// Resolve `body` as the only, root config layer.
    fn resolve_root(body: &str) -> Result<Config> {
        let dir = tempfile::tempdir().unwrap();
        std::fs::write(
            dir.path().join("devkit.toml"),
            format!("[config]\nroot = true\n{body}"),
        )
        .unwrap();
        resolve_with_home(None, dir.path(), None, None, None, None).map(|(cfg, _)| cfg)
    }

    /// Parse `body` under a `[defaults]` table that satisfies validation.
    fn parse_with_defaults(body: &str) -> Config {
        Config::parse(&format!(
            "[defaults]\nworktree_root='w'\nbranch_prefix='x/'\nbaseline_ref='m'\n{body}"
        ))
        .unwrap()
    }

    #[test]
    fn never_without_a_default_is_rejected() {
        let err =
            resolve_root("[templates.variables]\nticket = { required = 'never' }\n").unwrap_err();
        let msg = format!("{err:#}");
        assert!(
            msg.contains("ticket"),
            "the error names the variable: {msg}"
        );
        assert!(msg.contains("never"), "the error names the marking: {msg}");
    }

    #[test]
    fn a_task_never_on_an_arg_without_a_default_is_rejected() {
        for variables in ["", "[templates.variables]\nticket = {}\n"] {
            let err = resolve_root(&format!(
                "{variables}[tasks.commit]\nrun = ['git', '{{{{ ticket }}}}']\n\
                 required_args = {{ ticket = 'never' }}\n"
            ))
            .unwrap_err();
            let msg = format!("{err:#}");
            assert!(
                msg.contains("commit") && msg.contains("ticket") && msg.contains("never"),
                "the error names the task, the arg and the marking: {msg}"
            );
        }
    }

    #[test]
    fn a_task_never_relaxing_a_defaulted_variable_is_accepted() {
        let cfg = resolve_root(
            "[templates.variables]\nmsg = { default = 'wip', required = 'always' }\n\
             [tasks.commit]\nrun = ['git', '{{ msg }}']\nrequired_args = { msg = 'never' }\n",
        )
        .unwrap();
        assert_eq!(cfg.tasks["commit"].required_args["msg"], Required::Never);
    }

    #[test]
    fn a_valueless_entry_with_no_marking_is_accepted() {
        let cfg = resolve_root("[templates.variables]\nticket = {}\n")
            .expect("declaring a name without marking it is how an arg is made passable");
        let decl = &cfg.templates.variables["ticket"];
        assert_eq!(decl.default_value(), None);
        assert_eq!(decl.written_required(), None);
        assert_eq!(decl.required(), Required::Never);
    }

    #[test]
    fn never_with_a_default_is_accepted() {
        let cfg =
            resolve_root("[templates.variables]\nmsg = { default = 'wip', required = 'never' }\n")
                .unwrap();
        assert_eq!(cfg.templates.variables["msg"].default_value(), Some("wip"));
    }

    #[test]
    fn an_ordinary_template_variable_is_still_accepted() {
        let cfg = resolve_root("[templates.variables]\nregion = 'eu'\n").unwrap();
        assert_eq!(
            cfg.templates.variables["region"].default_value(),
            Some("eu")
        );
    }

    #[test]
    fn variable_declarations_parse_in_all_three_forms() {
        let c = parse_with_defaults(
            "[templates.variables]\n\
             team = 'platform'\n\
             msg = { default = 'wip', required = 'agents', description = 'commit subject' }\n\
             ticket = { required = 'always' }\n",
        );
        let v = &c.templates.variables;
        assert_eq!(v["team"].default_value(), Some("platform"));
        assert_eq!(v["team"].required(), Required::Never);
        assert_eq!(v["team"].description(), None);
        assert_eq!(v["msg"].default_value(), Some("wip"));
        assert_eq!(v["msg"].required(), Required::Agents);
        assert_eq!(v["msg"].description(), Some("commit subject"));
        assert_eq!(v["ticket"].default_value(), None);
        assert_eq!(v["ticket"].required(), Required::Always);

        // A plain string must still round-trip as a bare string.
        let out = toml::to_string(&c).unwrap();
        assert!(out.contains("team = \"platform\""), "{out}");
        let c2 = Config::parse(&out).unwrap();
        assert_eq!(c2.templates.variables["msg"].required(), Required::Agents);
        assert_eq!(
            c2.templates.variables["msg"].description(),
            Some("commit subject")
        );
        assert_eq!(c2.templates.variables["ticket"].default_value(), None);
    }

    #[test]
    fn defaults_omits_valueless_entries_and_declared_keeps_them() {
        let c = parse_with_defaults(
            "[templates.variables]\n\
             team = 'platform'\n\
             ticket = { required = 'always' }\n",
        );
        let d = c.templates.defaults();
        assert_eq!(d.get("team").map(String::as_str), Some("platform"));
        assert!(
            !d.contains_key("ticket"),
            "a valueless entry must not reach the render context"
        );
        let declared = c.templates.declared();
        assert!(declared.contains("team") && declared.contains("ticket"));
    }

    #[test]
    fn a_misspelled_key_in_a_variable_table_is_rejected() {
        let s = "[defaults]\nworktree_root='w'\nbranch_prefix='x/'\nbaseline_ref='m'\n\
                 [templates.variables]\n\
                 msg = { deafult = 'wip', required = 'agents' }\n";
        assert!(
            Config::parse(s).is_err(),
            "deny_unknown_fields must catch the typo"
        );
    }

    #[test]
    fn an_unset_worktree_root_takes_the_derived_default() {
        let dir = tempfile::tempdir().unwrap();
        std::fs::write(
            dir.path().join("devkit.toml"),
            "[config]\nroot = true\n[defaults]\nbranch_prefix = 'lev/'\n",
        )
        .unwrap();
        let derived = dir.path().join("proj_worktrees");
        let (cfg, _) =
            resolve_with_home(None, dir.path(), None, None, None, Some(derived.as_path())).unwrap();
        assert_eq!(
            Path::new(&cfg.defaults.worktree_root),
            normalize_lexically(&derived)
        );
    }
    #[test]
    fn a_set_worktree_root_wins_over_the_derived_default() {
        let dir = tempfile::tempdir().unwrap();
        let explicit = dir.path().join("explicit");
        std::fs::write(
            dir.path().join("devkit.toml"),
            format!(
                "[config]\nroot = true\n[defaults]\nworktree_root = '{}'\n",
                explicit.display()
            ),
        )
        .unwrap();
        let derived = dir.path().join("proj_worktrees");
        let (cfg, _) =
            resolve_with_home(None, dir.path(), None, None, None, Some(derived.as_path())).unwrap();
        assert_eq!(
            Path::new(&cfg.defaults.worktree_root),
            normalize_lexically(&explicit)
        );
    }
    #[test]
    fn a_worktree_root_containing_a_backslash_round_trips() {
        // Backslash is a legal filename character on Linux, so this builds a
        // directory whose name genuinely contains one and checks that a TOML
        // literal string carries it through verbatim: TOML literal strings
        // (single-quoted) take their content as-is, with no escape handling.
        // This discriminates on platforms where a backslash is an ordinary
        // filename character (Linux, macOS); where it is a path separator,
        // `normalize_lexically`'s component walk collapses the doubled and
        // single-backslash forms to the same path, absorbing the distinction.
        let dir = tempfile::tempdir().unwrap();
        let explicit = dir.path().join("a\\b");
        std::fs::write(
            dir.path().join("devkit.toml"),
            format!(
                "[config]\nroot = true\n[defaults]\nworktree_root = '{}'\n",
                explicit.display()
            ),
        )
        .unwrap();
        let (cfg, _) = resolve_with_home(None, dir.path(), None, None, None, None).unwrap();
        assert_eq!(
            Path::new(&cfg.defaults.worktree_root),
            normalize_lexically(&explicit)
        );
    }
    #[test]
    fn baseline_dir_defaults_under_worktree_root() {
        let dir = tempfile::tempdir().unwrap();
        let root = dir.path().join("w");
        std::fs::write(
            dir.path().join("devkit.toml"),
            format!(
                "[config]\nroot = true\n[defaults]\nworktree_root = '{}'\n",
                root.display()
            ),
        )
        .unwrap();
        let (cfg, _) = resolve_with_home(None, dir.path(), None, None, None, None).unwrap();
        assert_eq!(
            Path::new(&cfg.defaults.baseline_dir),
            normalize_lexically(&root.join("_baselines"))
        );
    }
    #[test]
    fn an_explicit_baseline_dir_wins_over_the_default() {
        let dir = tempfile::tempdir().unwrap();
        let root = dir.path().join("w");
        let explicit = dir.path().join("elsewhere");
        std::fs::write(
            dir.path().join("devkit.toml"),
            format!(
                "[config]\nroot = true\n[defaults]\nworktree_root = '{}'\nbaseline_dir = '{}'\n",
                root.display(),
                explicit.display()
            ),
        )
        .unwrap();
        let (cfg, _) = resolve_with_home(None, dir.path(), None, None, None, None).unwrap();
        assert_eq!(
            Path::new(&cfg.defaults.baseline_dir),
            normalize_lexically(&explicit)
        );
    }
    #[test]
    fn no_worktree_root_leaves_baseline_dir_empty() {
        let dir = tempfile::tempdir().unwrap();
        std::fs::write(
            dir.path().join("devkit.toml"),
            "[config]\nroot = true\n[defaults]\n",
        )
        .unwrap();
        let (cfg, _) = resolve_with_home(None, dir.path(), None, None, None, None).unwrap();
        assert_eq!(cfg.defaults.baseline_dir, "");
    }
    #[test]
    fn parses_sample() {
        let c = Config::parse(SAMPLE).unwrap();
        assert_eq!(c.apps["api"].base_port, 9100);
        assert_eq!(
            c.apps["api"].url_env.as_deref(),
            Some("FOUNDRY_API_BASE_URL")
        );
    }
    #[test]
    fn linear_section_parses_and_defaults_off() {
        let c = Config::parse(&format!("{SAMPLE}\n[linear]\nresolve_pr_links = true\n")).unwrap();
        assert!(c.linear.resolve_pr_links);
        let bare = Config::parse(SAMPLE).unwrap();
        assert!(!bare.linear.resolve_pr_links);
    }
    #[test]
    fn github_section_parses_and_defaults_absent() {
        let c = Config::parse(&format!(
            "{SAMPLE}\n[github]\nissues_repo = \"org/planning\"\npr_repo = \"upstream/app\"\n"
        ))
        .unwrap();
        assert_eq!(c.github.issues_repo.as_deref(), Some("org/planning"));
        assert_eq!(c.github.pr_repo.as_deref(), Some("upstream/app"));
        let bare = Config::parse(SAMPLE).unwrap();
        assert_eq!(bare.github.issues_repo, None);
        assert_eq!(bare.github.pr_repo, None);
    }
    #[test]
    fn pr_create_state_defaults_to_draft() {
        let c = Config::parse(SAMPLE).unwrap();
        assert_eq!(c.defaults.pr_create_state, PrCreateState::Draft);
    }
    #[test]
    fn pr_create_state_parses_ready() {
        let src = r#"
[defaults]
worktree_root = "/w"
branch_prefix = "you/"
baseline_ref = "origin/main"
pr_create_state = "ready"
"#;
        let c = Config::parse(src).unwrap();
        assert_eq!(c.defaults.pr_create_state, PrCreateState::Ready);
        assert_eq!(c.defaults.pr_create_state.to_string(), "ready");
    }
    #[test]
    fn an_unknown_pr_create_state_is_an_error() {
        let src = r#"
[defaults]
worktree_root = "/w"
branch_prefix = "you/"
baseline_ref = "origin/main"
pr_create_state = "wip"
"#;
        assert!(Config::parse(src).is_err());
    }
    #[test]
    fn parses_app_setup_commands() {
        let src = format!(
            "{SAMPLE}setup = [[\"doppler\", \"run\", \"-c\", \"local\", \"--\", \"bun\", \"install\"]]\n"
        );
        let c = Config::parse(&src).unwrap();
        assert_eq!(c.apps["api"].setup, vec![vec![
            "doppler".to_string(),
            "run".to_string(),
            "-c".to_string(),
            "local".to_string(),
            "--".to_string(),
            "bun".to_string(),
            "install".to_string(),
        ]]);
    }
    #[test]
    fn setup_defaults_empty() {
        let c = Config::parse(SAMPLE).unwrap();
        assert!(c.apps["api"].setup.is_empty());
    }
    #[test]
    fn stray_scan_width_defaults_to_64() {
        let c = Config::parse(SAMPLE).unwrap();
        assert_eq!(c.defaults.stray_scan_width, 64);
    }
    #[test]
    fn stray_scan_width_parses_override() {
        let src = r#"
[defaults]
worktree_root = "~/git/example"
branch_prefix = "lev/"
baseline_ref = "origin/staging"
doppler_yaml = "~/git/example/app/doppler.yaml"
stray_scan_width = 128
[apps.api]
base_port = 9100
launch = ["nitro", "dev", "--port", "{{ port }}"]
"#;
        let c = Config::parse(src).unwrap();
        assert_eq!(c.defaults.stray_scan_width, 128);
    }
    #[test]
    fn parses_people_and_pr_base() {
        let src = r#"
[defaults]
worktree_root = "~/git/example"
branch_prefix = "lev/"
baseline_ref = "origin/staging"
doppler_yaml = "~/git/example/app/doppler.yaml"
pr_base = "staging"
[apps.api]
base_port = 9100
launch = ["nitro", "dev", "--port", "{{ port }}"]
[people.igor]
slack = "U0XXXXXXXXX"
github = "exampleuser"
"#;
        let c = Config::parse(src).unwrap();
        assert_eq!(c.defaults.pr_base, "staging");
        let igor = c.people.get("igor").unwrap();
        assert_eq!(igor.slack.as_deref(), Some("U0XXXXXXXXX"));
        assert_eq!(igor.github.as_deref(), Some("exampleuser"));
    }
    #[test]
    fn pr_base_defaults_to_main() {
        let cfg: Config = toml::from_str("[defaults]\n").unwrap();
        assert_eq!(cfg.defaults.pr_base, "main");
    }
    #[test]
    fn ignored_checks_parse_and_default() {
        assert!(
            Config::parse(SAMPLE)
                .unwrap()
                .defaults
                .ignored_checks
                .is_empty()
        );
        let src = r#"
[defaults]
worktree_root = "~/git/example"
branch_prefix = "lev/"
baseline_ref = "origin/staging"
ignored_checks = ["vercel*", "*Preview*"]
[apps.api]
base_port = 9100
launch = ["nitro", "dev", "--port", "{{ port }}"]
"#;
        let c = Config::parse(src).unwrap();
        assert_eq!(c.defaults.ignored_checks, vec!["vercel*", "*Preview*"]);
    }
    #[test]
    fn require_pr_reviewer_parses_and_defaults_off() {
        assert!(!Config::parse(SAMPLE).unwrap().defaults.require_pr_reviewer);
        let src = r#"
[defaults]
worktree_root = "~/git/example"
branch_prefix = "lev/"
baseline_ref = "origin/staging"
require_pr_reviewer = true
[apps.api]
base_port = 9100
launch = ["nitro", "dev", "--port", "{{ port }}"]
"#;
        assert!(Config::parse(src).unwrap().defaults.require_pr_reviewer);
    }
    #[test]
    fn doppler_yaml_optional() {
        let without = SAMPLE
            .lines()
            .filter(|l| !l.trim_start().starts_with("doppler_yaml"))
            .collect::<Vec<_>>()
            .join("\n");
        let c = Config::parse(&without).unwrap();
        assert_eq!(c.defaults.doppler_yaml, "");
    }
    #[test]
    fn daemon_defaults_when_absent() {
        let c = Config::parse(SAMPLE).unwrap();
        assert!(!c.daemon.enabled);
        assert_eq!(c.daemon.idle_timeout_secs, 1800);
        assert_eq!(c.daemon.max_restarts, 5);
        assert_eq!(c.daemon.restart_window_secs, 60);
        assert_eq!(c.daemon.memory_warn_mb, 0);
        assert_eq!(c.daemon.memory_limit_mb, 0);
        assert_eq!(c.daemon.memory_action, "warn");
        assert_eq!(c.daemon.health_probe_secs, 0);
        assert_eq!(c.daemon.health_fail_threshold, 3);
        assert_eq!(c.daemon.memory_limit_ticks, 3);
        assert_eq!(c.daemon.memory_max_mb, 0);
    }
    #[test]
    fn parses_explicit_daemon_block() {
        let src = format!(
            "{SAMPLE}\n[daemon]\nenabled = true\nidle_timeout_secs = 600\nmemory_warn_mb = 6000\n"
        );
        let c = Config::parse(&src).unwrap();
        assert!(c.daemon.enabled);
        assert_eq!(c.daemon.idle_timeout_secs, 600);
        assert_eq!(c.daemon.memory_warn_mb, 6000);
        assert_eq!(c.daemon.max_restarts, 5); // untouched field keeps its default
    }

    #[test]
    fn config_roundtrips_through_toml_serialization() {
        let c = Config::parse(SAMPLE).unwrap();
        let s = toml::to_string_pretty(&c).expect("serialize config to toml");
        let c2 = Config::parse(&s).expect("reparse serialized config");
        assert_eq!(c2.apps["api"].base_port, 9100);
        assert_eq!(c2.defaults.branch_prefix, "lev/");
    }

    #[test]
    fn task_split_roundtrips_and_rejects_unknown_fields() {
        let text = r#"[tasks.stage]
run = ["git", "add", "--", { split = "{{ files }}", on = ";" }]
"#;
        let config: Config = toml::from_str(text).unwrap();
        let serialized = toml::to_string(&config).unwrap();
        let roundtrip: Config = toml::from_str(&serialized).unwrap();
        assert_eq!(roundtrip.tasks["stage"].run, config.tasks["stage"].run);
        assert_eq!(
            config.tasks["stage"].run[3],
            RunArg::Action(RunAction::Split {
                split: "{{ files }}".into(),
                on: ";".into()
            })
        );
        assert_eq!(config.tasks["stage"].run[3].template(), "{{ files }}");
        assert!(toml::from_str::<Config>(&text.replace("split =", "typo =")).is_err());
        assert!(toml::from_str::<Config>(&text.replace(", on =", ", typo =")).is_err());
        assert!(toml::from_str::<Config>(&text.replace("{ split", "{ typo = 1, split")).is_err());
    }

    #[test]
    fn roundtrips_app_with_static_env_and_prep_files() {
        let src = format!(
            "{SAMPLE}\n\
[[apps.api.prep_files]]\n\
path = \".env.local\"\n\
content = \"FOO=bar\\n\"\n\
overwrite = true\n\
\n\
[[apps.api.prep_files]]\n\
path = \"config/extra.toml\"\n\
content = \"key = 1\\n\"\n"
        );
        let c = Config::parse(&src).unwrap();
        let s = toml::to_string(&c).expect("serialize app with static_env and prep_files");
        let c2 = Config::parse(&s).expect("reparse serialized config");

        let a1 = &c.apps["api"];
        let a2 = &c2.apps["api"];
        assert_eq!(a2.static_env, a1.static_env);
        assert_eq!(a2.prep_files.len(), 2);
        assert_eq!(a2.prep_files.len(), a1.prep_files.len());
        for (p1, p2) in a1.prep_files.iter().zip(a2.prep_files.iter()) {
            assert_eq!(p2.path, p1.path);
            assert_eq!(p2.content, p1.content);
            assert_eq!(p2.overwrite, p1.overwrite);
        }
        assert!(a2.prep_files[0].overwrite);
        assert!(!a2.prep_files[1].overwrite);
    }

    #[test]
    fn config_serializes_app_with_static_env_and_trailing_scalars() {
        // An app carrying both a map field (static_env) and scalar/array fields
        // (setup, path) serializes cleanly with all keys present.
        let src = format!("{SAMPLE}setup = [[\"bun\", \"install\"]]\npath = \"apps/api\"\n");
        let c = Config::parse(&src).unwrap();
        let s = toml::to_string_pretty(&c).expect("serialize app with trailing scalars");
        assert!(s.contains("setup"));
        assert!(s.contains("path"));
    }

    fn tbl(s: &str) -> toml::Table {
        toml::from_str(s).unwrap()
    }

    #[test]
    fn deeper_layer_overrides_scalar_keeps_others() {
        let base = tbl("[defaults]\nworktree_root='/a'\nbranch_prefix='x/'\n");
        let top = tbl("[defaults]\nbranch_prefix='y/'\n");
        let (m, origin, shadowed) =
            merge_layers(&[(PathBuf::from("/base"), base), (PathBuf::from("/top"), top)]);
        assert_eq!(m["defaults"]["branch_prefix"].as_str(), Some("y/"));
        assert_eq!(m["defaults"]["worktree_root"].as_str(), Some("/a"));
        assert_eq!(origin["defaults.branch_prefix"], PathBuf::from("/top"));
        assert_eq!(origin["defaults.worktree_root"], PathBuf::from("/base"));
        // the overridden value is kept alongside the layer that held it
        assert_eq!(shadowed["defaults.branch_prefix"], vec![Shadow {
            file: PathBuf::from("/base"),
            value: toml::Value::String("x/".into()),
        }]);
        // a leaf only one layer sets is not recorded as shadowing anything
        assert!(!shadowed.contains_key("defaults.worktree_root"));
    }

    #[test]
    fn arrays_replace_wholesale() {
        let base = tbl("[apps.api]\nlaunch=['a','b']\n");
        let top = tbl("[apps.api]\nlaunch=['c']\n");
        let (m, origin, _) =
            merge_layers(&[(PathBuf::from("/b"), base), (PathBuf::from("/t"), top)]);
        let launch = m["apps"]["api"]["launch"].as_array().unwrap();
        assert_eq!(launch.len(), 1);
        assert_eq!(launch[0].as_str(), Some("c"));
        assert_eq!(origin["apps.api.launch"], PathBuf::from("/t"));
    }

    #[test]
    fn nested_maps_merge_per_key() {
        let base = tbl("[apps.api.static_env]\nA='1'\nB='2'\n");
        let top = tbl("[apps.api.static_env]\nB='9'\nC='3'\n");
        let (m, origin, _) =
            merge_layers(&[(PathBuf::from("/b"), base), (PathBuf::from("/t"), top)]);
        let se = &m["apps"]["api"]["static_env"];
        assert_eq!(se["A"].as_str(), Some("1"));
        assert_eq!(se["B"].as_str(), Some("9"));
        assert_eq!(se["C"].as_str(), Some("3"));
        assert_eq!(origin["apps.api.static_env.B"], PathBuf::from("/t"));
        assert_eq!(origin["apps.api.static_env.A"], PathBuf::from("/b"));
    }

    /// An absolute path, spelled the way the host spells one.
    /// `resolve_path_key` anchors anything `Path::is_absolute` rejects to
    /// its declaring layer, and a leading `/` is not absolute on Windows,
    /// so a fixture that spelled one there would move with the layer
    /// instead of standing still.
    #[cfg(not(windows))]
    const ABS_W: &str = "/w";
    #[cfg(windows)]
    const ABS_W: &str = "C:\\w";

    /// Every `[defaults]` key a `Config` requires, with `ABS_W` as the worktree
    /// root so the layering tests read back what they wrote.
    #[cfg(not(windows))]
    const FULL_DEFAULTS: &str = "worktree_root='/w'\nbranch_prefix='x/'\nbaseline_ref='r'\n";
    #[cfg(windows)]
    const FULL_DEFAULTS: &str = "worktree_root='C:\\w'\nbranch_prefix='x/'\nbaseline_ref='r'\n";

    #[test]
    fn resolve_merges_parent_and_child() {
        let root = tempfile::tempdir().unwrap();
        let child = root.path().join("repo");
        std::fs::create_dir_all(&child).unwrap();
        std::fs::write(
            root.path().join("devkit.toml"),
            format!("[defaults]\n{FULL_DEFAULTS}[apps.api]\nbase_port=1\nlaunch=['a']\n"),
        )
        .unwrap();
        std::fs::write(
            child.join("devkit.toml"),
            "[defaults]\nbranch_prefix='y/'\n[apps.api]\nbase_port=2\n",
        )
        .unwrap();
        let (cfg, prov) = resolve_with_home(None, &child, None, None, None, None).unwrap();
        assert_eq!(cfg.defaults.branch_prefix, "y/"); // child overrides
        assert_eq!(cfg.defaults.worktree_root, ABS_W); // inherited from parent
        assert_eq!(cfg.apps["api"].base_port, 2); // child overrides
        assert_eq!(cfg.apps["api"].launch, vec!["a".to_string()]); // inherited
        assert_eq!(prov.layers.len(), 2);
        assert_eq!(
            prov.origin["defaults.branch_prefix"],
            child.join("devkit.toml")
        );
    }

    /// A linked worktree is a sibling of its main checkout, not a descendant,
    /// so the upward walk from the worktree never reaches the main
    /// checkout's own devkit.toml. Passing `main_checkout` is what lets a
    /// value declared only there survive into the merged config.
    #[test]
    fn resolve_layers_in_the_main_checkouts_config() {
        let main = tempfile::tempdir().unwrap();
        std::fs::write(
            main.path().join("devkit.toml"),
            format!("[defaults]\n{FULL_DEFAULTS}"),
        )
        .unwrap();

        let worktree = tempfile::tempdir().unwrap();

        let (cfg, _) =
            resolve_with_home(None, worktree.path(), Some(main.path()), None, None, None).unwrap();
        assert_eq!(cfg.defaults.worktree_root, ABS_W);
    }

    /// Resolve `defaults.branch_prefix` in a linked worktree whose committed
    /// `devkit.toml` and its main checkout's both carry `tracked`, under the
    /// main checkout's `devkit.local.toml`.
    fn branch_prefix_in_a_worktree(tracked: &str) -> (Config, Provenance, PathBuf) {
        let main = tempfile::tempdir().unwrap();
        let worktree = tempfile::tempdir().unwrap();
        let committed = format!("{tracked}[defaults]\nbranch_prefix = 'committed/'\n");
        std::fs::write(main.path().join("devkit.toml"), &committed).unwrap();
        std::fs::write(worktree.path().join("devkit.toml"), &committed).unwrap();
        let local = main.path().join("devkit.local.toml");
        std::fs::write(&local, "[defaults]\nbranch_prefix = 'mine/'\n").unwrap();

        let (cfg, prov) =
            resolve_with_home(None, worktree.path(), Some(main.path()), None, None, None).unwrap();
        (cfg, prov, local)
    }

    /// The main checkout's untracked overrides apply in every linked
    /// worktree, above the committed `devkit.toml` the worktree checks out.
    #[test]
    fn main_checkout_local_overrides_a_worktrees_tracked_config() {
        let (cfg, prov, local) = branch_prefix_in_a_worktree("");
        assert_eq!(cfg.defaults.branch_prefix, "mine/");
        assert_eq!(prov.origin["defaults.branch_prefix"], local);
    }

    /// A committed `[config] root = true` cuts off what lies above the
    /// repository, not the main checkout's overrides of it.
    #[test]
    fn a_root_marker_in_the_worktree_keeps_the_main_checkouts_local() {
        let (cfg, prov, local) = branch_prefix_in_a_worktree("[config]\nroot = true\n");
        assert_eq!(cfg.defaults.branch_prefix, "mine/");
        assert_eq!(prov.origin["defaults.branch_prefix"], local);
    }

    #[test]
    fn root_marker_stops_walk() {
        let root = tempfile::tempdir().unwrap();
        let child = root.path().join("repo");
        std::fs::create_dir_all(&child).unwrap();
        let home = root.path().join("home.toml");
        std::fs::write(&home, "[defaults]\nbranch_prefix='HOME/'\n").unwrap();
        std::fs::write(
            root.path().join("devkit.toml"),
            "[defaults]\nworktree_root='/PARENT'\n",
        )
        .unwrap();
        std::fs::write(
            child.join("devkit.toml"),
            format!("[config]\nroot=true\n[defaults]\n{FULL_DEFAULTS}[apps.api]\nbase_port=2\nlaunch=['a']\n"),
        )
        .unwrap();
        let (cfg, prov) = resolve_with_home(None, &child, None, None, Some(&home), None).unwrap();
        assert_eq!(cfg.defaults.worktree_root, ABS_W); // parent's /PARENT dropped
        assert_eq!(cfg.defaults.branch_prefix, "x/"); // home's HOME/ dropped
        assert_eq!(prov.layers, vec![child.join("devkit.toml")]);
    }

    #[test]
    fn home_layer_is_lowest_precedence() {
        let root = tempfile::tempdir().unwrap();
        let repo = root.path().join("repo");
        std::fs::create_dir_all(&repo).unwrap();
        let home = root.path().join("home.toml");
        std::fs::write(
            &home,
            "[defaults]\nbranch_prefix='HOME/'\nworktree_root='/hw'\n",
        )
        .unwrap();
        std::fs::write(
            repo.join("devkit.toml"),
            format!("[defaults]\n{FULL_DEFAULTS}[apps.api]\nbase_port=2\nlaunch=['a']\n"),
        )
        .unwrap();
        let (cfg, prov) = resolve_with_home(None, &repo, None, None, Some(&home), None).unwrap();
        assert_eq!(cfg.defaults.branch_prefix, "x/"); // repo wins over home
        assert_eq!(
            prov.origin["defaults.branch_prefix"],
            repo.join("devkit.toml")
        );
        // a field only the home layer sets still resolves, attributed to home
        assert_eq!(prov.layers.first(), Some(&home));
    }

    #[test]
    fn local_layer_overrides_the_tracked_file_beside_it() {
        let repo = tempfile::tempdir().unwrap();
        std::fs::write(
            repo.path().join("devkit.toml"),
            format!("[defaults]\n{FULL_DEFAULTS}[apps.api]\nbase_port=1\nlaunch=['a']\n"),
        )
        .unwrap();
        std::fs::write(
            repo.path().join("devkit.local.toml"),
            "[defaults]\nbranch_prefix='local/'\n",
        )
        .unwrap();
        let (cfg, prov) = resolve_with_home(None, repo.path(), None, None, None, None).unwrap();
        assert_eq!(cfg.defaults.branch_prefix, "local/");
        assert_eq!(cfg.defaults.worktree_root, ABS_W); // tracked layer still merges
        assert_eq!(
            prov.origin["defaults.branch_prefix"],
            repo.path().join("devkit.local.toml")
        );
    }

    #[test]
    fn deeper_tracked_layer_beats_a_shallower_local_layer() {
        let root = tempfile::tempdir().unwrap();
        let child = root.path().join("repo");
        std::fs::create_dir_all(&child).unwrap();
        std::fs::write(
            root.path().join("devkit.toml"),
            format!("[defaults]\n{FULL_DEFAULTS}"),
        )
        .unwrap();
        std::fs::write(
            root.path().join("devkit.local.toml"),
            "[defaults]\nbranch_prefix='shallow-local/'\n",
        )
        .unwrap();
        std::fs::write(
            child.join("devkit.toml"),
            "[defaults]\nbranch_prefix='deep/'\n",
        )
        .unwrap();
        let (cfg, _) = resolve_with_home(None, &child, None, None, None, None).unwrap();
        assert_eq!(cfg.defaults.branch_prefix, "deep/");
    }

    #[test]
    fn a_local_layer_alone_resolves() {
        let repo = tempfile::tempdir().unwrap();
        std::fs::write(
            repo.path().join("devkit.local.toml"),
            format!("[defaults]\n{FULL_DEFAULTS}"),
        )
        .unwrap();
        let (cfg, prov) = resolve_with_home(None, repo.path(), None, None, None, None).unwrap();
        assert_eq!(cfg.defaults.worktree_root, ABS_W);
        assert_eq!(prov.layers, vec![repo.path().join("devkit.local.toml")]);
    }

    #[test]
    fn root_marker_in_a_local_layer_stops_walk() {
        let root = tempfile::tempdir().unwrap();
        let child = root.path().join("repo");
        std::fs::create_dir_all(&child).unwrap();
        let home = root.path().join("home.toml");
        std::fs::write(&home, "[defaults]\nbranch_prefix='HOME/'\n").unwrap();
        std::fs::write(
            root.path().join("devkit.toml"),
            "[defaults]\nworktree_root='/PARENT'\n",
        )
        .unwrap();
        std::fs::write(
            child.join("devkit.toml"),
            format!("[defaults]\n{FULL_DEFAULTS}"),
        )
        .unwrap();
        std::fs::write(child.join("devkit.local.toml"), "[config]\nroot=true\n").unwrap();
        let (cfg, prov) = resolve_with_home(None, &child, None, None, Some(&home), None).unwrap();
        assert_eq!(cfg.defaults.worktree_root, ABS_W); // parent's /PARENT dropped
        assert_eq!(cfg.defaults.branch_prefix, "x/"); // home's HOME/ dropped
        assert_eq!(prov.layers, vec![
            child.join("devkit.toml"),
            child.join("devkit.local.toml")
        ]);
    }

    #[test]
    fn explicit_config_bypasses_layering() {
        let root = tempfile::tempdir().unwrap();
        let child = root.path().join("repo");
        std::fs::create_dir_all(&child).unwrap();
        let explicit = root.path().join("custom.toml");
        std::fs::write(
            &explicit,
            format!("[defaults]\n{FULL_DEFAULTS}[apps.api]\nbase_port=7\nlaunch=['a']\n"),
        )
        .unwrap();
        std::fs::write(
            child.join("devkit.toml"),
            "[defaults]\nbranch_prefix='IGNORED/'\n",
        )
        .unwrap();
        let (cfg, prov) =
            resolve_with_home(Some(&explicit), &child, None, None, None, None).unwrap();
        assert_eq!(cfg.apps["api"].base_port, 7);
        assert_eq!(cfg.defaults.branch_prefix, "x/"); // child file not consulted
        assert_eq!(prov.layers, vec![explicit]);
    }

    #[test]
    fn resolve_errors_when_no_config_found() {
        let root = tempfile::tempdir().unwrap();
        let err = resolve_with_home(None, root.path(), None, None, None, None).unwrap_err();
        assert!(err.to_string().contains("no devkit.toml"));
    }

    #[test]
    fn parses_prep_files_with_overwrite_default() {
        let toml = r#"
[defaults]
worktree_root = "~/wt"
branch_prefix = "x/"
baseline_ref = "origin/main"

[apps.api]
base_port = 9100
launch = ["nitro", "dev"]

[[apps.api.prep_files]]
path = ".env.local"
content = "A=1\n"

[[apps.api.prep_files]]
path = "config/local.json"
content = "{}\n"
overwrite = true
"#;
        let c = Config::parse(toml).unwrap();
        let pf = &c.apps["api"].prep_files;
        assert_eq!(pf.len(), 2);
        assert_eq!(pf[0].path, ".env.local");
        assert_eq!(pf[0].content, "A=1\n");
        assert!(!pf[0].overwrite); // default false
        assert!(pf[1].overwrite);
    }

    #[test]
    fn flatten_yields_sorted_dotted_leaves() {
        let v: toml::Value = toml::from_str("[a]\nx=1\n[a.b]\ny='z'\nlist=['p','q']\n").unwrap();
        let mut out = Vec::new();
        flatten(&v, "", &mut out);
        let paths: Vec<&str> = out.iter().map(|(p, _)| p.as_str()).collect();
        assert!(paths.contains(&"a.x"));
        assert!(paths.contains(&"a.b.y"));
        // arrays are single leaves, not flattened element-by-element
        assert!(paths.contains(&"a.b.list"));
        assert!(!paths.iter().any(|p| p.starts_with("a.b.list.")));
    }

    #[test]
    fn templates_default_when_absent() {
        let t: Templates = toml::from_str("").unwrap();
        assert!(t.branch.is_none());
        assert!(t.variables.is_empty());
        assert_eq!(t.branch(), DEFAULT_BRANCH);
        assert_eq!(t.worktree_dir(), DEFAULT_WORKTREE_DIR);
        assert_eq!(t.pr_title(), DEFAULT_PR_TITLE);
        assert_eq!(t.pr_body(), DEFAULT_PR_BODY);
        assert_eq!(t.review_request(), DEFAULT_REVIEW_REQUEST);
        assert_eq!(t.review_finish(), DEFAULT_REVIEW_FINISH);
    }

    #[test]
    fn ticket_templates_default_to_the_input() {
        let t = Templates::default();
        assert_eq!(t.ticket_title(), "{{ input }}");
        assert_eq!(t.ticket_body(), "{{ input }}");
        let c = Config::parse("[templates]\nissue_body = \"x {{ input }}\"\n").unwrap();
        assert_eq!(c.templates.ticket_body(), "x {{ input }}");
    }

    #[test]
    fn templates_partial_override() {
        let t: Templates = toml::from_str("branch = \"{{ slug }}\"\n").unwrap();
        assert_eq!(t.branch(), "{{ slug }}");
        assert_eq!(t.worktree_dir(), DEFAULT_WORKTREE_DIR);
    }

    #[test]
    fn templates_variables_parse() {
        let t: Templates = toml::from_str("[variables]\nteam = \"platform\"\n").unwrap();
        assert_eq!(
            t.variables
                .get("team")
                .and_then(VariableDecl::default_value),
            Some("platform")
        );
    }

    #[test]
    fn config_has_default_templates() {
        let cfg = Config::parse(tests_sample()).unwrap();
        assert_eq!(cfg.templates.branch(), DEFAULT_BRANCH);
    }

    #[test]
    fn default_checkout_worktree_dir_template() {
        let t = Templates::default();
        assert_eq!(t.checkout_worktree_dir(), DEFAULT_CHECKOUT_WORKTREE_DIR);
        assert!(t.checkout_worktree_dir().contains("pr_number"));
        assert!(t.checkout_worktree_dir().contains("linear_id"));
    }

    #[test]
    fn default_length_limits() {
        let t: Templates = toml::from_str("").unwrap();
        assert_eq!(t.branch_max(), 46);
        assert_eq!(t.worktree_dir_max(), 24);
        assert_eq!(t.checkout_worktree_dir_max(), 46);
    }

    #[test]
    fn length_limit_overrides_win() {
        let t: Templates = toml::from_str(
            "branch_max = 60\nworktree_dir_max = 18\ncheckout_worktree_dir_max = 30\n",
        )
        .unwrap();
        assert_eq!(t.branch_max(), 60);
        assert_eq!(t.worktree_dir_max(), 18);
        assert_eq!(t.checkout_worktree_dir_max(), 30);
    }

    #[test]
    fn checkout_worktree_dir_override_wins() {
        let t: Templates = toml::from_str("checkout_worktree_dir = \"{{ pr_number }}\"\n").unwrap();
        assert_eq!(t.checkout_worktree_dir(), "{{ pr_number }}");
    }

    #[test]
    fn tasks_parse_command_and_sequence() {
        let src = r#"
[defaults]
worktree_root = "wts"
branch_prefix = "x/"
baseline_ref = "origin/main"

[tasks.api-prod-build]
description = "prod nitro build"
app = "api-prod"
run = ["doppler", "run", "-c", "dev_local", "--", "bun", "nitro", "build"]
env = { NITRO_PRESET = "node-server" }

[tasks.profile-lab-os]
steps = [
  { task = "api-prod-build" },
  { up = "api-prod" },
]
"#;
        let c = Config::parse(src).unwrap();
        let t = &c.tasks["api-prod-build"];
        assert_eq!(t.app.as_deref(), Some("api-prod"));
        assert_eq!(t.run[0], RunArg::Scalar("doppler".into()));
        assert_eq!(t.env["NITRO_PRESET"], "node-server");
        assert!(t.steps.is_empty());
        let s = &c.tasks["profile-lab-os"];
        assert_eq!(s.steps, vec![
            Step::Task("api-prod-build".to_string()),
            Step::Up("api-prod".to_string())
        ]);
        assert!(s.run.is_empty());
    }

    #[test]
    fn tasks_roundtrip_through_toml() {
        let src = "[defaults]\nworktree_root = \"w\"\nbranch_prefix = \"x/\"\n\
                   baseline_ref = \"m\"\n\
                   [tasks.t]\nrun = [\"git\", \"version\"]\n\
                   [tasks.s]\nsteps = [{ task = \"t\" }, { up = \"api\" }]\n";
        let c = Config::parse(src).unwrap();
        let out = toml::to_string(&c).expect("serialize config with tasks");
        let c2 = Config::parse(&out).unwrap();
        assert_eq!(c2.tasks["s"].steps, c.tasks["s"].steps);
        assert_eq!(c2.tasks["t"].run, c.tasks["t"].run);
    }

    #[test]
    fn tasks_absent_is_empty() {
        let c = Config::parse(tests_sample()).unwrap();
        assert!(c.tasks.is_empty());
    }

    #[test]
    fn tasks_merge_across_layers() {
        let base = tbl("[tasks.build]\nrun = ['git', 'version']\n[tasks.build.env]\nA = '1'\n");
        let top = tbl("[tasks.build.env]\nA = '9'\nB = '2'\n");
        let (m, ..) = merge_layers(&[(PathBuf::from("/b"), base), (PathBuf::from("/t"), top)]);
        let t = &m["tasks"]["build"];
        assert_eq!(t["run"][0].as_str(), Some("git"));
        assert_eq!(t["env"]["A"].as_str(), Some("9"));
        assert_eq!(t["env"]["B"].as_str(), Some("2"));
    }

    #[test]
    fn brief_defaults_on_and_the_project_layer_wins() {
        // The home layer supplies [defaults] so this fixture exercises [brief]
        // merging across two layers rather than the standalone-section path.
        let tmp = tempfile::tempdir().unwrap();
        let home = tmp.path().join("home.toml");
        std::fs::write(
            &home,
            format!("[defaults]\n{FULL_DEFAULTS}[brief]\npins = true\n"),
        )
        .unwrap();
        let project = tmp.path().join("proj");
        std::fs::create_dir_all(&project).unwrap();
        std::fs::write(project.join("devkit.toml"), "[brief]\npins = false\n").unwrap();

        let (cfg, _) = resolve_with_home(None, &project, None, None, Some(&home), None).unwrap();
        assert!(cfg.brief.enabled, "enabled defaults on");
        assert!(!cfg.brief.pins, "the project layer wins");

        // A config with no [brief] table at all gets every default.
        let bare = tmp.path().join("bare");
        std::fs::create_dir_all(&bare).unwrap();
        std::fs::write(
            bare.join("devkit.toml"),
            format!("[defaults]\n{FULL_DEFAULTS}"),
        )
        .unwrap();
        let (cfg, _) = resolve_with_home(None, &bare, None, None, None, None).unwrap();
        assert!(cfg.brief.enabled);
        assert!(cfg.brief.pins);
        assert!(cfg.brief.locks);
        assert!(cfg.brief.apps);
        assert!(cfg.brief.tasks);
    }

    #[test]
    fn a_config_of_standalone_sections_needs_no_defaults() {
        // `[harness]`, `[docs]`, `[brief]`, and `[config]` are read without any
        // path or branch convention — this repository's own devkit.toml is
        // `[harness]` alone, and a `[docs]`-only overlay is the documented way
        // to register a library for one project.
        let tmp = tempfile::tempdir().unwrap();
        let project = tmp.path().join("harness-only");
        std::fs::create_dir_all(&project).unwrap();
        std::fs::write(
            project.join("devkit.toml"),
            "[config]\nroot = true\n[harness]\nenforce_writes = true\n[parallelism]\nthreads = 2\n",
        )
        .unwrap();

        let (cfg, _) = resolve_with_home(None, &project, None, None, None, None).unwrap();
        assert_eq!(cfg.defaults.worktree_root, "");
        assert_eq!(cfg.defaults.apps_dir, "apps");
        assert_eq!(cfg.defaults.pr_base, "main");
        assert_eq!(cfg.defaults.stray_scan_width, 64);
        assert_eq!(health_with_home(&project, None, None, None), Health::Ok);
    }

    #[test]
    fn health_tells_an_absent_config_from_a_broken_one() {
        let tmp = tempfile::tempdir().unwrap();

        let empty = tmp.path().join("empty");
        std::fs::create_dir_all(&empty).unwrap();
        assert_eq!(health_with_home(&empty, None, None, None), Health::Absent);

        let good = tmp.path().join("good");
        std::fs::create_dir_all(&good).unwrap();
        std::fs::write(
            good.join("devkit.toml"),
            format!("[config]\nroot = true\n[defaults]\n{FULL_DEFAULTS}"),
        )
        .unwrap();
        assert_eq!(health_with_home(&good, None, None, None), Health::Ok);

        // A required app key left out: the exact fault a user hits by adding
        // an app entry by hand.
        let missing_key = tmp.path().join("missing-key");
        std::fs::create_dir_all(&missing_key).unwrap();
        std::fs::write(
            missing_key.join("devkit.toml"),
            format!("[config]\nroot = true\n[defaults]\n{FULL_DEFAULTS}[apps.foobar]\nlaunch = ['echo']\n"),
        )
        .unwrap();
        let Health::Broken(msg) = health_with_home(&missing_key, None, None, None) else {
            panic!("a config that does not deserialize is Broken");
        };
        assert!(msg.contains("base_port"), "{msg}");
        assert!(msg.contains("apps.foobar"), "{msg}");

        let unparseable = tmp.path().join("unparseable");
        std::fs::create_dir_all(&unparseable).unwrap();
        std::fs::write(unparseable.join("devkit.toml"), "this is not toml [[[").unwrap();
        let Health::Broken(msg) = health_with_home(&unparseable, None, None, None) else {
            panic!("a config that does not parse is Broken");
        };
        assert!(msg.contains("parsing config layer"), "{msg}");
    }

    #[test]
    fn brief_sections_can_be_turned_off_per_project() {
        let tmp = tempfile::tempdir().unwrap();
        let project = tmp.path().join("proj");
        std::fs::create_dir_all(&project).unwrap();
        std::fs::write(
            project.join("devkit.toml"),
            format!(
                "[defaults]\n{FULL_DEFAULTS}[brief]\nlocks = false\napps = false\ntasks = false\n"
            ),
        )
        .unwrap();

        let (cfg, _) = resolve_with_home(None, &project, None, None, None, None).unwrap();
        assert!(!cfg.brief.locks);
        assert!(!cfg.brief.apps);
        assert!(!cfg.brief.tasks);
        assert!(cfg.brief.enabled, "the other keys keep their defaults");
        assert!(cfg.brief.pins);
    }

    #[test]
    fn brief_merges_per_key_not_per_section() {
        // Home sets `enabled` only; the project layer sets `pins` only. If the
        // project's [brief] table replaced home's wholesale, `enabled` would
        // fall back to the type default (true) instead of home's `false`.
        let tmp = tempfile::tempdir().unwrap();
        let home = tmp.path().join("home.toml");
        std::fs::write(
            &home,
            format!("[defaults]\n{FULL_DEFAULTS}[brief]\nenabled = false\n"),
        )
        .unwrap();
        let project = tmp.path().join("proj");
        std::fs::create_dir_all(&project).unwrap();
        std::fs::write(project.join("devkit.toml"), "[brief]\npins = false\n").unwrap();

        let (cfg, _) = resolve_with_home(None, &project, None, None, Some(&home), None).unwrap();
        assert!(!cfg.brief.enabled, "the home-layer key survives");
        assert!(!cfg.brief.pins, "the project-layer key overrides");
    }

    #[test]
    fn task_require_live_roundtrips() {
        let s = "[defaults]\nworktree_root='w'\nbranch_prefix='x/'\nbaseline_ref='m'\n[tasks.build]\nrun=['git']\nrequire_live=['api']\n";
        let c = Config::parse(s).unwrap();
        assert_eq!(c.tasks["build"].require_live, vec!["api"]);
        let out = toml::to_string(&c).unwrap();
        let c2 = Config::parse(&out).unwrap();
        assert_eq!(c2.tasks["build"].require_live, vec!["api"]);
    }

    #[test]
    fn expand_vars_substitutes_a_set_variable() {
        child_env().set("DEVKIT_TEST_ROOT", "/srv/work").run(|| {
            let got = expand_vars("${DEVKIT_TEST_ROOT}/trees", "defaults.worktree_root").unwrap();
            assert_eq!(got, "/srv/work/trees");
        });
    }

    #[test]
    fn expand_vars_errors_naming_the_key_and_the_variable() {
        let err = expand_vars("${DEVKIT_TEST_ABSENT}/x", "defaults.worktree_root")
            .expect_err("an unset variable must be an error");
        let msg = err.to_string();
        assert!(
            msg.contains("defaults.worktree_root"),
            "message names the key: {msg}"
        );
        assert!(
            msg.contains("DEVKIT_TEST_ABSENT"),
            "message names the variable: {msg}"
        );
    }

    #[test]
    fn expand_vars_treats_double_dollar_as_a_literal() {
        let got = expand_vars("/opt/$${NOT_A_VAR}/x", "defaults.baseline_dir").unwrap();
        assert_eq!(got, "/opt/${NOT_A_VAR}/x");
    }

    #[test]
    fn expand_vars_passes_a_bare_dollar_through() {
        // A `$` not followed by `{` or `$` is a legal path character, so it
        // stays.
        let got = expand_vars("/opt/a$b/c", "defaults.baseline_dir").unwrap();
        assert_eq!(got, "/opt/a$b/c");
    }

    #[test]
    fn expand_vars_errors_on_an_unterminated_brace() {
        let err = expand_vars("${OPEN", "defaults.worktree_root").expect_err("unterminated");
        assert!(err.to_string().contains("unterminated"), "{err}");
    }

    #[test]
    fn expand_vars_leaves_a_plain_value_alone() {
        let got = expand_vars("~/git/example", "defaults.worktree_root").unwrap();
        assert_eq!(got, "~/git/example");
    }

    /// Write `body` to `<dir>/devkit.toml` and return the file's path.
    fn write_cfg(dir: &Path, body: &str) -> PathBuf {
        std::fs::create_dir_all(dir).unwrap();
        let p = dir.join("devkit.toml");
        let mut f = std::fs::File::create(&p).unwrap();
        f.write_all(body.as_bytes()).unwrap();
        p
    }

    #[test]
    fn normalize_lexically_drops_dot_and_pops_dotdot() {
        assert_eq!(
            normalize_lexically(Path::new("/a/b/../c/./d")),
            PathBuf::from("/a/c/d")
        );
        assert_eq!(
            normalize_lexically(Path::new("/a/../..")),
            PathBuf::from("/")
        );
        assert_eq!(
            normalize_lexically(Path::new("/a/../../..")),
            PathBuf::from("/")
        );
    }

    #[test]
    fn normalize_lexically_accumulates_leading_dotdot_in_a_relative_path() {
        // `PathBuf::pop()`'s boolean can't drive this: it happily pops a
        // trailing `..` (`Path::new("..").parent()` is `Some("")`), so a naive
        // implementation lets the second `ParentDir` cancel the first instead
        // of appending another.
        assert_eq!(normalize_lexically(Path::new("..")), PathBuf::from(".."));
        assert_eq!(
            normalize_lexically(Path::new("../..")),
            PathBuf::from("../..")
        );
        assert_eq!(
            normalize_lexically(Path::new("../a/../..")),
            PathBuf::from("../..")
        );
        assert_eq!(
            normalize_lexically(Path::new("a/../../b")),
            PathBuf::from("../b")
        );
    }

    #[test]
    fn a_relative_path_resolves_against_its_declaring_layer() {
        let tmp = tempfile::tempdir().unwrap();
        let proj = tmp.path().join("proj");
        write_cfg(
            &proj,
            "[defaults]\n\
             worktree_root = \"../proj-worktrees\"\n\
             branch_prefix = \"lev/\"\n\
             baseline_ref = \"origin/main\"\n\
             baseline_dir = \"../proj-worktrees/_baseline\"\n",
        );
        let (cfg, _) = resolve_with_home(None, &proj, None, None, None, None).unwrap();
        assert_eq!(
            cfg.defaults.worktree_root,
            tmp.path().join("proj-worktrees").to_string_lossy()
        );
        assert_eq!(
            cfg.defaults.baseline_dir,
            tmp.path()
                .join("proj-worktrees")
                .join("_baseline")
                .to_string_lossy()
        );
    }

    #[test]
    fn the_same_relative_path_resolves_alike_from_two_start_dirs() {
        let tmp = tempfile::tempdir().unwrap();
        let proj = tmp.path().join("proj");
        let nested = proj.join("a").join("b");
        std::fs::create_dir_all(&nested).unwrap();
        write_cfg(
            &proj,
            "[defaults]\n\
             worktree_root = \"../proj-worktrees\"\n\
             branch_prefix = \"lev/\"\n\
             baseline_ref = \"origin/main\"\n",
        );
        let (from_root, _) = resolve_with_home(None, &proj, None, None, None, None).unwrap();
        let (from_nested, _) = resolve_with_home(None, &nested, None, None, None, None).unwrap();
        assert_eq!(
            from_root.defaults.worktree_root,
            from_nested.defaults.worktree_root
        );
    }

    #[test]
    fn an_absolute_path_and_a_tilde_path_are_left_absolute() {
        let tmp = tempfile::tempdir().unwrap();
        write_cfg(
            tmp.path(),
            &format!(
                "[defaults]\n\
             worktree_root = '{ABS_W}'\n\
             branch_prefix = \"lev/\"\n\
             baseline_ref = \"origin/main\"\n\
             baseline_dir = \"~/wt/_baseline\"\n"
            ),
        );
        let (cfg, _) = resolve_with_home(None, tmp.path(), None, None, None, None).unwrap();
        assert_eq!(cfg.defaults.worktree_root, ABS_W);
        let home = home_dir().expect("a home directory to expand `~` against");
        assert_eq!(
            cfg.defaults.baseline_dir,
            home.join("wt").join("_baseline").to_string_lossy()
        );
    }

    #[test]
    fn an_empty_path_key_stays_empty() {
        let tmp = tempfile::tempdir().unwrap();
        write_cfg(
            tmp.path(),
            "[defaults]\n\
             worktree_root = \"/srv/trees\"\n\
             branch_prefix = \"lev/\"\n\
             baseline_ref = \"origin/main\"\n\
             doppler_yaml = \"\"\n",
        );
        let (cfg, _) = resolve_with_home(None, tmp.path(), None, None, None, None).unwrap();
        assert_eq!(
            cfg.defaults.doppler_yaml, "",
            "an unset path must not become the layer dir"
        );
    }

    #[test]
    fn branch_prefix_expands_vars_but_is_not_a_path() {
        child_env().set("DEVKIT_TEST_DEV", "lev").run(|| {
            let tmp = tempfile::tempdir().unwrap();
            write_cfg(
                tmp.path(),
                "[defaults]\n\
                 worktree_root = \"/srv/trees\"\n\
                 branch_prefix = \"${DEVKIT_TEST_DEV}/\"\n\
                 baseline_ref = \"origin/main\"\n",
            );
            let (cfg, _) = resolve_with_home(None, tmp.path(), None, None, None, None).unwrap();
            assert_eq!(cfg.defaults.branch_prefix, "lev/");
        });
    }

    #[test]
    fn an_unset_var_fails_the_whole_config_load() {
        let tmp = tempfile::tempdir().unwrap();
        write_cfg(
            tmp.path(),
            "[defaults]\n\
             worktree_root = \"${DEVKIT_TEST_MISSING_ROOT}/trees\"\n\
             branch_prefix = \"lev/\"\n\
             baseline_ref = \"origin/main\"\n",
        );
        let err = resolve_with_home(None, tmp.path(), None, None, None, None)
            .expect_err("unset var must fail the load");
        assert!(
            err.to_string().contains("DEVKIT_TEST_MISSING_ROOT"),
            "{err}"
        );
    }

    #[test]
    fn a_set_but_empty_var_stays_empty_not_the_layer_dir() {
        // `std::env::var` only errors on an *unset* variable — a variable set
        // to the empty string (`export FOO=`, common under direnv/CI) expands
        // to `""` and must be treated the same as an unset optional path, not
        // silently resolved to the declaring layer's own directory.
        child_env().set("DEVKIT_TEST_EMPTY", "").run(|| {
            let tmp = tempfile::tempdir().unwrap();
            write_cfg(
                tmp.path(),
                "[defaults]\n\
                 worktree_root = \"/srv/trees\"\n\
                 branch_prefix = \"lev/\"\n\
                 baseline_ref = \"origin/main\"\n\
                 doppler_yaml = \"${DEVKIT_TEST_EMPTY}\"\n",
            );
            let (cfg, _) = resolve_with_home(None, tmp.path(), None, None, None, None).unwrap();
            assert_eq!(
                cfg.defaults.doppler_yaml, "",
                "a set-but-empty variable must not become the layer dir"
            );
        });
    }

    #[test]
    fn a_relative_start_still_resolves_to_an_absolute_path() {
        // `devkit doctor` calls `load(None, Path::new("."))` — a relative
        // `start` must not leak into the resolved `worktree_root`, since the
        // ports registry uses it as holder identity and for prefix matching.
        let tmp = tempfile::tempdir().unwrap();
        write_cfg(
            tmp.path(),
            "[defaults]\n\
             worktree_root = \"../proj-worktrees\"\n\
             branch_prefix = \"lev/\"\n\
             baseline_ref = \"origin/main\"\n",
        );
        // `resolve_with_home` absolutizes a relative `start` against the
        // process's current directory, so this test drives that path the same
        // way `devkit doctor` does. Other tests in this suite only ever *read*
        // `current_dir()` (to build an already-absolute path), so a transient
        // cwd change here does not corrupt them even if `cargo test` runs
        // threads concurrently.
        let cwd = std::env::current_dir().unwrap();
        std::env::set_current_dir(tmp.path()).unwrap();
        // The expectation is anchored to the directory the process reports, not
        // to `tmp`: macOS resolves a `/var/folders/...` temp dir through the
        // `/var` -> `/private/var` symlink, so the two spellings differ.
        let here = std::env::current_dir().unwrap();
        let result = resolve_with_home(None, Path::new("."), None, None, None, None);
        std::env::set_current_dir(&cwd).unwrap();
        let (cfg, _) = result.unwrap();
        let root = Path::new(&cfg.defaults.worktree_root);
        assert!(root.is_absolute(), "{root:?} must be absolute");
        let expected = here.parent().unwrap().join("proj-worktrees");
        assert_eq!(cfg.defaults.worktree_root, expected.to_string_lossy());
    }

    #[test]
    fn tracker_kind_parses_from_the_table() {
        let c: Config = toml::from_str(
            "[defaults]\nworktree_root = \"/x\"\nbranch_prefix = \"l/\"\n\
             baseline_ref = \"origin/main\"\n\
             [tracker]\nkind = \"github\"\n",
        )
        .unwrap();
        assert_eq!(c.tracker.kind, Some(TrackerKind::Github));
    }

    /// `as_str` is the config spelling, so it has to stay equal to what serde
    /// writes and reads — a divergence would have `devkit doctor` naming a
    /// `kind` value no config accepts.
    #[test]
    fn tracker_kind_spelling_matches_its_serialized_form() {
        for k in [TrackerKind::Linear, TrackerKind::Github, TrackerKind::None] {
            let wire = toml::Value::try_from(k).expect("a kind serializes");
            assert_eq!(wire, toml::Value::String(k.as_str().to_string()));
            assert_eq!(wire.try_into::<TrackerKind>().unwrap(), k);
        }
    }

    #[test]
    fn an_absent_tracker_table_leaves_the_kind_unset() {
        let c: Config = toml::from_str(
            "[defaults]\nworktree_root = \"/x\"\nbranch_prefix = \"l/\"\n\
             baseline_ref = \"origin/main\"\n",
        )
        .unwrap();
        assert_eq!(c.tracker.kind, None, "absent means detect, not linear");
    }

    #[test]
    fn baseline_path_in_a_project_layer_is_an_error() {
        let dir = tempfile::tempdir().unwrap();
        std::fs::write(
            dir.path().join("devkit.toml"),
            "[config]\nroot = true\n[defaults]\nbaseline_path = '/old'\n",
        )
        .unwrap();
        let err = resolve_with_home(None, dir.path(), None, None, None, None).unwrap_err();
        let msg = format!("{err:#}");
        assert!(msg.contains("baseline_dir"), "names the replacement: {msg}");
        assert!(msg.contains("devkit.toml"), "names the layer: {msg}");
    }

    /// `check_baseline_path` is what `resolve_with_home` calls, tested directly
    /// against the origin map so the outcome depends only on which layer
    /// declared the key — not on whatever else discovery would merge in above
    /// a tempdir. Paired with the error-arm test below: swapping the two
    /// branches in the implementation fails both.
    #[test]
    fn check_baseline_path_warns_when_its_origin_is_the_home_layer() {
        let home = tempfile::tempdir().unwrap();
        let home_cfg = home.path().join("config.toml");
        let mut origin = HashMap::new();
        origin.insert("defaults.baseline_path".to_string(), home_cfg.clone());

        let warning = check_baseline_path(&origin, Some(&home_cfg))
            .unwrap()
            .expect("the home layer warns rather than erroring");
        assert!(warning.contains("baseline_dir"), "{warning}");
    }

    #[test]
    fn check_baseline_path_errors_when_its_origin_is_not_the_home_layer() {
        let home = tempfile::tempdir().unwrap();
        let home_cfg = home.path().join("config.toml");
        let project = tempfile::tempdir().unwrap();
        let project_cfg = project.path().join("devkit.toml");
        let mut origin = HashMap::new();
        origin.insert("defaults.baseline_path".to_string(), project_cfg.clone());

        let err = check_baseline_path(&origin, Some(&home_cfg)).unwrap_err();
        let msg = format!("{err:#}");
        assert!(msg.contains("baseline_dir"), "names the replacement: {msg}");
        assert!(
            msg.contains(&project_cfg.display().to_string()),
            "names the layer: {msg}"
        );
    }

    /// A typo in `required` is the one config mistake that produces no signal
    /// without `deny_unknown_fields`: serde consumes the unknown key as
    /// `IgnoredAny`, the entry stays fail-open, and files the user believed
    /// were protected are removed with the worktree.
    #[test]
    fn a_misspelled_preserve_key_is_rejected() {
        let err = toml::from_str::<Config>(
            "[preserve.notes]\nfrom = [\"a.md\"]\nto = \"/archive\"\nrequred = true\n",
        )
        .unwrap_err();
        assert!(err.to_string().contains("requred"), "{err}");
    }

    #[test]
    fn a_preserve_entry_parses_with_required_defaulting_off() {
        let cfg: Config = toml::from_str(
            "[preserve.notes]\nfrom = [\"scratch/\"]\nto = \"/archive/{{ issue }}\"\n",
        )
        .unwrap();
        let entry = &cfg.preserve["notes"];
        assert_eq!(entry.from, vec!["scratch/".to_string()]);
        assert_eq!(entry.to, "/archive/{{ issue }}");
        assert!(!entry.required);
    }

    /// A thread count is machine tuning, set in the personal layer, so a config
    /// carrying only `[parallelism]` has to resolve with no project around it.
    #[test]
    fn a_parallelism_only_config_needs_no_defaults() {
        let tmp = tempfile::tempdir().unwrap();
        let project = tmp.path().join("parallelism-only");
        std::fs::create_dir_all(&project).unwrap();
        std::fs::write(
            project.join("devkit.toml"),
            "[config]\nroot = true\n[parallelism]\nthreads = 8\n",
        )
        .unwrap();

        let (cfg, _) = resolve_with_home(None, &project, None, None, None, None).unwrap();
        assert_eq!(cfg.parallelism.threads.map(|n| n.get()), Some(8));
        assert_eq!(health_with_home(&project, None, None, None), Health::Ok);
    }

    /// `ThreadPoolBuilder::num_threads(0)` means one thread per core, so zero
    /// is the opposite of what it looks like. `NonZeroUsize` refuses it at
    /// parse time instead of leaving a runtime clamp to remember.
    #[test]
    fn a_zero_thread_count_is_refused() {
        let tmp = tempfile::tempdir().unwrap();
        let project = tmp.path().join("zero-threads");
        std::fs::create_dir_all(&project).unwrap();
        std::fs::write(
            project.join("devkit.toml"),
            "[config]\nroot = true\n[parallelism]\nthreads = 0\n",
        )
        .unwrap();

        assert!(resolve_with_home(None, &project, None, None, None, None).is_err());
    }

    /// An absent table takes the pool's own default rather than a serde one, so
    /// the number lives in exactly one place.
    #[test]
    fn an_absent_parallelism_table_leaves_threads_unset() {
        let tmp = tempfile::tempdir().unwrap();
        let project = tmp.path().join("no-parallelism");
        std::fs::create_dir_all(&project).unwrap();
        std::fs::write(project.join("devkit.toml"), "[config]\nroot = true\n").unwrap();

        let (cfg, _) = resolve_with_home(None, &project, None, None, None, None).unwrap();
        assert!(cfg.parallelism.threads.is_none());
    }

    #[test]
    fn parses_the_issue_end_hook_keys() {
        let cfg: Config = toml::from_str(
            "[hooks]\n\
             after_worktree_remove = [[\"zoxide\", \"remove\", \"{{ worktree }}\"]]\n\
             after_end = [[\"alacritree\", \"project\", \"refresh\"]]\n",
        )
        .unwrap();
        assert_eq!(cfg.hooks.after_worktree_remove.len(), 1);
        assert_eq!(cfg.hooks.after_worktree_remove[0], [
            "zoxide",
            "remove",
            "{{ worktree }}"
        ]);
        assert_eq!(cfg.hooks.after_end.len(), 1);
        assert_eq!(cfg.hooks.after_end[0], ["alacritree", "project", "refresh"]);
    }

    #[test]
    fn the_issue_end_hook_keys_default_empty() {
        let cfg: Config = toml::from_str("").unwrap();
        assert!(cfg.hooks.after_worktree_remove.is_empty());
        assert!(cfg.hooks.after_end.is_empty());
    }

    #[test]
    fn issue_events_parse_and_default_from_to_any() {
        let cfg = Config::parse("[issue.events.start]\nto = \"In progress\"\n").unwrap();
        let t = cfg.ticket.events.get(IssueEvent::Start).unwrap();
        assert_eq!(
            (t.from.clone(), t.to.as_str()),
            (vec!["*".to_string()], "In progress")
        );
        assert!(cfg.ticket.events.get(IssueEvent::Setup).is_none());
        assert!(cfg.ticket.events.any());
        assert!(!Config::parse("").unwrap().ticket.events.any());
    }

    /// Resolve a tracked `devkit.toml` under a `devkit.local.toml` beside it.
    fn resolve_two_layers(tracked: &str, local: &str) -> Result<(Config, Provenance)> {
        let repo = tempfile::tempdir().unwrap();
        std::fs::write(
            repo.path().join("devkit.toml"),
            format!("[config]\nroot = true\n{tracked}"),
        )
        .unwrap();
        std::fs::write(repo.path().join("devkit.local.toml"), local).unwrap();
        resolve_with_home(None, repo.path(), None, None, None, None)
    }

    #[test]
    fn the_ticket_table_loads_and_the_issue_table_still_does() {
        for table in ["ticket", "issue"] {
            let (cfg, prov) = resolve_two_layers(
                &format!("[{table}.events.setup]\nto = \"Todo\"\n"),
                &format!("[{table}.events.start]\nto = \"In progress\"\n"),
            )
            .unwrap();
            let events = &cfg.ticket.events;
            assert_eq!(
                events.get(IssueEvent::Setup).unwrap().to,
                "Todo",
                "[{table}]"
            );
            assert_eq!(
                events.get(IssueEvent::Start).unwrap().to,
                "In progress",
                "[{table}]"
            );
            assert!(
                prov.origin["ticket.events.start.to"].ends_with("devkit.local.toml"),
                "[{table}]"
            );
        }
    }

    #[test]
    fn an_issue_table_in_a_higher_layer_overrides_a_ticket_table_below_it() {
        let (cfg, prov) = resolve_two_layers(
            "[ticket.events.pr_open]\nto = \"In review\"\n[ticket.events.setup]\nto = \"Todo\"\n",
            "[issue.events.pr_open]\nto = \"Review\"\n",
        )
        .unwrap();
        let events = &cfg.ticket.events;
        assert_eq!(events.get(IssueEvent::PrOpen).unwrap().to, "Review");
        assert_eq!(events.get(IssueEvent::Setup).unwrap().to, "Todo");
        assert_eq!(prov.shadowed["ticket.events.pr_open.to"].len(), 1);

        let (cfg, _) = resolve_two_layers(
            "[issue.events.pr_open]\nto = \"Review\"\n",
            "[ticket.events.pr_open]\nto = \"In review\"\n",
        )
        .unwrap();
        assert_eq!(
            cfg.ticket.events.get(IssueEvent::PrOpen).unwrap().to,
            "In review"
        );
    }

    #[test]
    fn the_ticket_templates_load_and_the_issue_templates_still_do() {
        let (cfg, _) = resolve_two_layers(
            "[templates]\nticket_title = \"t {{ input }}\"\nticket_body = \"b {{ input }}\"\n",
            "",
        )
        .unwrap();
        assert_eq!(cfg.templates.ticket_title(), "t {{ input }}");
        assert_eq!(cfg.templates.ticket_body(), "b {{ input }}");

        let (cfg, prov) = resolve_two_layers(
            "[templates]\nticket_title = \"t {{ input }}\"\nticket_body = \"b {{ input }}\"\n",
            "[templates]\nissue_body = \"old {{ input }}\"\n",
        )
        .unwrap();
        assert_eq!(cfg.templates.ticket_title(), "t {{ input }}");
        assert_eq!(cfg.templates.ticket_body(), "old {{ input }}");
        assert!(prov.origin["templates.ticket_body"].ends_with("devkit.local.toml"));
    }

    #[test]
    fn the_old_summary_and_tool_keys_load_as_their_ticket_names() {
        let (cfg, prov) = resolve_two_layers(
            "[defaults]\nticket_summary = false\n\
             [templates]\nticket_summary = \"new\"\n",
            "[defaults]\nissue_summary = true\n\
             [templates]\nissue_summary_path = \"old.md\"\nissue_summary = \"old\"\n",
        )
        .unwrap();
        assert!(cfg.defaults.ticket_summary);
        assert_eq!(cfg.templates.ticket_summary_path(), "old.md");
        assert_eq!(cfg.templates.ticket_summary(), "old");
        assert!(prov.origin["defaults.ticket_summary"].ends_with("devkit.local.toml"));
    }

    #[test]
    fn one_layer_setting_a_key_under_both_names_is_refused() {
        for (body, old, new) in [
            (
                "[issue.events.setup]\nto = \"a\"\n[ticket.events.start]\nto = \"b\"\n",
                "issue",
                "ticket",
            ),
            (
                "[templates]\nissue_title = \"a\"\nticket_title = \"b\"\n",
                "templates.issue_title",
                "templates.ticket_title",
            ),
            (
                "[templates]\nissue_body = \"a\"\nticket_body = \"b\"\n",
                "templates.issue_body",
                "templates.ticket_body",
            ),
            (
                "[templates]\nissue_summary_path = \"a\"\nticket_summary_path = \"b\"\n",
                "templates.issue_summary_path",
                "templates.ticket_summary_path",
            ),
            (
                "[templates]\nissue_summary = \"a\"\nticket_summary = \"b\"\n",
                "templates.issue_summary",
                "templates.ticket_summary",
            ),
            (
                "[defaults]\nissue_summary = true\nticket_summary = false\n",
                "defaults.issue_summary",
                "defaults.ticket_summary",
            ),
            (
                "[harness.issue_tools.a]\ntitle = \"t\"\nbody = \"b\"\n\
                 [harness.ticket_tools.b]\ntitle = \"t\"\nbody = \"b\"\n",
                "harness.issue_tools",
                "harness.ticket_tools",
            ),
        ] {
            let msg = format!("{:#}", resolve_two_layers(body, "").unwrap_err());
            assert!(msg.contains(&format!("`{old}`")), "{msg}");
            assert!(msg.contains(&format!("`{new}`")), "{msg}");
            assert!(msg.contains("devkit.toml"), "{msg}");
            let msg = format!("{:#}", Config::parse(body).unwrap_err());
            assert!(msg.contains(&format!("`{new}`")), "{msg}");
        }
    }

    #[test]
    fn an_unknown_event_name_fails_to_parse() {
        assert!(Config::parse("[issue.events.started]\nto = \"x\"\n").is_err());
        assert!(Config::parse("[issue.events.start]\nfrom = [\"Todo\"]\n").is_err());
    }

    #[test]
    fn github_project_takes_a_number_or_owner_slash_number() {
        let n = Config::parse("[github]\nproject = 3\n").unwrap();
        assert_eq!(
            n.github.project,
            Some(ProjectRef {
                owner: None,
                number: 3
            })
        );
        let o = Config::parse("[github]\nproject = \"some-org/7\"\n").unwrap();
        assert_eq!(
            o.github.project,
            Some(ProjectRef {
                owner: Some("some-org".into()),
                number: 7
            })
        );
        assert!(Config::parse("[github]\nproject = \"7\"\n").is_err());
        assert!(Config::parse("[github]\nproject = \"org/x\"\n").is_err());
        assert_eq!(n.github.status_field(), "Status");
        let f = Config::parse("[github]\nstatus_field = \"Stage\"\n").unwrap();
        assert_eq!(f.github.status_field(), "Stage");
    }

    #[test]
    fn the_status_source_defaults_by_project() {
        let unset = Config::parse("[github]\n").unwrap();
        assert_eq!(unset.github.status_source(), StatusSource::Issue);
        let with_project = Config::parse("[github]\nproject = 3\n").unwrap();
        assert_eq!(with_project.github.status_source(), StatusSource::Project);
        let issue = Config::parse("[github]\nproject = 3\nstatus_source = \"issue\"\n").unwrap();
        assert_eq!(issue.github.status_source(), StatusSource::Issue);
        let project = Config::parse("[github]\nstatus_source = \"project\"\n").unwrap();
        assert_eq!(project.github.status_source(), StatusSource::Project);
        assert!(Config::parse("[github]\nstatus_source = \"both\"\n").is_err());
    }

    #[test]
    fn a_project_ref_serializes_back_to_its_written_form() {
        let n = toml::Value::try_from(ProjectRef {
            owner: None,
            number: 3,
        })
        .unwrap();
        assert_eq!(n, toml::Value::Integer(3));
        let o = toml::Value::try_from(ProjectRef {
            owner: Some("org".into()),
            number: 7,
        })
        .unwrap();
        assert_eq!(o, toml::Value::String("org/7".into()));
    }

    #[test]
    fn an_unknown_rule_key_is_a_parse_error() {
        let err = Config::parse("[[ticket.sync.rules]]\nasignee = \"me\"\n").unwrap_err();
        assert!(format!("{err:#}").contains("asignee"), "{err:#}");
        let err = Config::parse("[[ticket.sync.rules]]\nassignee = \"  \"\n").unwrap_err();
        assert!(format!("{err:#}").contains("assignee is blank"), "{err:#}");
        let err = Config::parse("[ticket.sync.statuses]\nTodo = \"open\"\n").unwrap_err();
        assert!(format!("{err:#}").contains("open"), "{err:#}");
        assert!(Config::parse("[[ticket.sync.rules]]\nassignee = \"me\"\n").is_ok());
    }

    #[test]
    fn push_defaults_to_empty() {
        let sync = Config::parse("").unwrap().ticket.sync;
        assert!(sync.push.is_empty());
        assert!(!sync.pushes(PushKind::Status));
    }

    #[test]
    fn push_parses_status_parent_blocking() {
        let cfg = Config::parse("[ticket.sync]\npush = [\"status\", \"parent\", \"blocking\"]\n")
            .unwrap();
        let sync = &cfg.ticket.sync;
        assert_eq!(sync.push, [
            PushKind::Status,
            PushKind::Parent,
            PushKind::Blocking
        ]);
        assert!(sync.pushes(PushKind::Parent));
        let cfg = Config::parse("[ticket.sync]\npush = [\"blocking\"]\n").unwrap();
        assert!(!cfg.ticket.sync.pushes(PushKind::Status));
    }

    #[test]
    fn an_unknown_push_kind_is_a_parse_error() {
        let err = Config::parse("[ticket.sync]\npush = [\"labels\"]\n").unwrap_err();
        assert!(format!("{err:#}").contains("labels"), "{err:#}");
    }

    #[test]
    fn todo_cancel_event_parses() {
        let cfg =
            Config::parse("[ticket.events.todo_cancel]\nfrom = [\"Todo\"]\nto = \"Canceled\"\n")
                .unwrap();
        let t = cfg.ticket.events.get(IssueEvent::TodoCancel).unwrap();
        assert_eq!(t.to, "Canceled");
        assert_eq!(t.from, ["Todo"]);
        assert_eq!(IssueEvent::TodoCancel.to_string(), "todo_cancel");
        assert!(IssueEvent::ALL.contains(&IssueEvent::TodoCancel));
    }

    #[test]
    fn rule_labels_are_trimmed_and_a_blank_one_refused() {
        let err = Config::parse("[[ticket.sync.rules]]\nlabels = [\"bug\", \"  \"]\n").unwrap_err();
        let err = format!("{err:#}");
        assert!(
            err.contains("[ticket.sync.rules] labels: a label is blank"),
            "{err}"
        );
        let cfg = Config::parse("[[ticket.sync.rules]]\nlabels = [\" Backend \"]\n").unwrap();
        assert_eq!(cfg.ticket.sync.rules[0].labels, ["Backend"]);
    }

    #[test]
    fn issue_event_display_matches_the_config_spelling() {
        assert_eq!(IssueEvent::PrOpen.to_string(), "pr_open");
        assert_eq!(IssueEvent::Start.to_string(), "start");
    }

    /// Resolve `repo` as a root repository layer under the home layer
    /// `home.toml`, with the error flattened to one line of its causes.
    fn field_load(home: Option<&str>, repo: &str) -> Result<(Config, Provenance)> {
        let root = tempfile::tempdir().unwrap();
        let dir = root.path().join("repo");
        std::fs::create_dir_all(&dir).unwrap();
        let home_path = root.path().join("home.toml");
        if let Some(h) = home {
            std::fs::write(&home_path, h).unwrap();
        }
        std::fs::write(dir.join("devkit.toml"), repo).unwrap();
        let home_arg = home.map(|_| home_path.as_path());
        resolve_with_home(None, &dir, None, None, home_arg, None)
            .map_err(|e| anyhow::anyhow!("{e:#}"))
    }

    fn field_error(home: Option<&str>, repo: &str) -> String {
        field_load(home, repo).unwrap_err().to_string()
    }

    #[test]
    fn a_status_place_is_refused_pointing_at_ticket_events() {
        let linear = field_error(
            None,
            "[ticket.fields.linear.status]\ntype = \"enum\"\nwhere = \"state\"\n",
        );
        assert!(
            linear.contains("[ticket.events]") && linear.contains("status"),
            "{linear}"
        );
        let github = field_error(
            None,
            "[ticket.fields.github.stage]\ntype = \"enum\"\nvalues = [{ name = \"Todo\", id = \"t\" }]\n\
             where = { project_field = \"PVTSSF_s\", name = \"status\" }\n",
        );
        assert!(
            github.contains("[ticket.events]") && github.contains("stage"),
            "{github}"
        );
    }

    #[test]
    fn an_enum_that_can_reach_error_needs_values() {
        let e = field_error(
            None,
            "[ticket.fields.github.size]\ntype = \"enum\"\nlevel = \"info\"\n\
             where = { project_field = \"PVTSSF_z\", name = \"Size\" }\n\
             when = [{ if = { caller = \"agent\" }, level = \"error\" }]\n",
        );
        assert!(e.contains("size") && e.contains("values"), "{e}");
    }

    #[test]
    fn a_merged_declaration_without_type_names_the_layer_of_its_level() {
        let e = field_error(
            Some("[ticket.fields.github.priority]\nlevel = \"error\"\n"),
            "[tracker]\nkind = \"github\"\n",
        );
        assert!(
            e.contains("priority") && e.contains("`type`") && e.contains("home.toml"),
            "{e}"
        );
    }

    #[test]
    fn two_fields_with_one_place_are_refused() {
        let e = field_error(
            None,
            "[ticket.fields.github.area]\ntype = \"string\"\nlist = true\nwhere = \"labels\"\n\
             [ticket.fields.github.kind]\ntype = \"string\"\nlist = true\nwhere = \"labels\"\n",
        );
        assert!(
            e.contains("area") && e.contains("kind") && e.contains("labels"),
            "{e}"
        );
    }

    #[test]
    fn a_list_on_a_single_valued_place_is_refused_naming_its_layer() {
        for (kind, name, place) in [
            ("github", "milestone", "\"milestone\""),
            ("github", "kind", "\"issue_type\""),
            ("github", "up", "\"parent\""),
            (
                "github",
                "size",
                "{ project_field = \"PVTF_s\", name = \"Size\" }",
            ),
            ("linear", "team", "\"team\""),
            ("linear", "owner", "\"assignee\""),
            ("linear", "due", "\"due_date\""),
            ("linear", "up", "\"parent\""),
        ] {
            let e = field_error(
                Some(&format!("[ticket.fields.{kind}.{name}]\nlist = true\n")),
                &format!(
                    "[github]\nproject = \"o/1\"\n\
                     [ticket.fields.{kind}.{name}]\ntype = \"string\"\nwhere = {place}\n"
                ),
            );
            assert!(
                e.contains(&format!("[ticket.fields.{kind}.{name}]"))
                    && e.contains("`list = true`")
                    && e.contains("home.toml"),
                "{kind}.{name}: {e}"
            );
        }
        field_load(
            None,
            "[ticket.fields.github.area]\ntype = \"string\"\nlist = true\nwhere = \"labels\"\n\
             [ticket.fields.github.owners]\ntype = \"user\"\nlist = true\nwhere = \"assignees\"\n\
             [ticket.fields.github.blockers]\ntype = \"issue\"\nlist = true\nwhere = \"blocked_by\"\n\
             [ticket.fields.linear.area]\ntype = \"string\"\nlist = true\nwhere = \"labels\"\n\
             [ticket.fields.linear.blockers]\ntype = \"issue\"\nlist = true\nwhere = \"blocked_by\"\n",
        )
        .unwrap();
    }

    #[test]
    fn a_condition_on_an_undeclared_field_is_refused() {
        let e = field_error(
            None,
            "[ticket.fields.github.milestone]\ntype = \"string\"\nwhere = \"milestone\"\n\
             when = [{ if = { project = \"*\" }, level = \"warning\" }]\n",
        );
        assert!(e.contains("milestone") && e.contains("`project`"), "{e}");
    }

    #[test]
    fn a_place_from_the_other_tracker_is_refused() {
        let e = field_error(
            None,
            "[ticket.fields.github.cycle]\ntype = \"string\"\nwhere = \"cycle\"\n",
        );
        assert!(e.contains("cycle") && e.contains("github"), "{e}");
    }

    #[test]
    fn a_field_named_like_a_template_variable_or_context_key_is_refused() {
        let var = field_error(
            None,
            "[templates.variables]\npriority = { description = \"p\" }\n\
             [ticket.fields.github.priority]\ntype = \"string\"\nwhere = \"milestone\"\n",
        );
        assert!(
            var.contains("priority") && var.contains("[templates.variables]"),
            "{var}"
        );
        for reserved in ["issue_title", "caller"] {
            let e = field_error(
                None,
                &format!(
                    "[ticket.fields.github.{reserved}]\ntype = \"string\"\nwhere = \"milestone\"\n"
                ),
            );
            assert!(e.contains(reserved) && e.contains("Rename"), "{e}");
        }
    }

    #[test]
    fn values_replace_whole_across_layers() {
        let cfg = field_load(
            Some(
                "[ticket.fields.github.priority]\nvalues = [{ name = \"P0\", id = \"a\" }, \
                 { name = \"P1\", id = \"b\" }, { name = \"P2\", id = \"c\" }]\nlevel = \"warning\"\n",
            ),
            "[ticket.fields.github.priority]\ntype = \"enum\"\n\
             where = { project_field = \"PVTSSF_p\", name = \"Priority\" }\n\
             values = [{ name = \"High\", id = \"h\" }, { name = \"Low\", id = \"l\" }]\n",
        )
        .unwrap()
        .0;
        let p = &cfg.ticket.fields.github["priority"];
        let names: Vec<&str> = p.values.iter().map(|v| v.name.as_str()).collect();
        assert_eq!(names, ["High", "Low"]);
        assert_eq!(p.level, FieldLevel::Warning);
    }

    #[test]
    fn a_person_may_omit_slack() {
        let cfg = Config::parse("[people.lev]\ngithub = \"AbysmalBiscuit\"\n").unwrap();
        assert_eq!(cfg.people["lev"].slack, None);
        assert_eq!(cfg.people["lev"].github.as_deref(), Some("AbysmalBiscuit"));
    }

    #[test]
    fn levels_for_an_unused_tracker_do_not_fail_load() {
        let (cfg, prov) = field_load(
            Some("[ticket.fields.linear.team]\nlevel = \"error\"\n"),
            "[defaults]\n",
        )
        .unwrap();
        check_ticket_fields(&cfg, TrackerKind::Github, &prov.origin).unwrap();
        let e = format!(
            "{:#}",
            check_ticket_fields(&cfg, TrackerKind::Linear, &prov.origin).unwrap_err()
        );
        assert!(
            e.contains("[ticket.fields.linear.team]")
                && e.contains("`type` and `where`")
                && e.contains("home.toml"),
            "{e}"
        );
    }

    #[test]
    fn checks_that_hold_for_either_tracker_run_without_a_kind() {
        let e = field_error(
            Some(
                "[ticket.fields.linear.team]\nlevel = \"error\"\nwhen = [{ if = { nope = \"*\" }, level = \"none\" }]\n",
            ),
            "[defaults]\n",
        );
        assert!(e.contains("nope") && e.contains("not a declared"), "{e}");
    }

    #[test]
    fn a_github_field_no_write_could_honour_is_refused_naming_it() {
        let project = "[github]\nproject = \"o/1\"\n";
        for (name, decl, extra, says) in [
            (
                "board",
                "type = \"string\"\nwhere = \"project\"",
                "",
                "[github] project",
            ),
            (
                "size",
                "type = \"number\"\nwhere = { project_field = \"PVTF_s\", name = \"Size\" }",
                "",
                "[github] project",
            ),
            (
                "owner",
                "type = \"user\"\nwhere = { project_field = \"PVTF_o\", name = \"Owner\" }",
                project,
                "type = \"user\"",
            ),
            (
                "epic",
                "type = \"issue\"\nwhere = { project_field = \"PVTF_e\", name = \"Epic\" }",
                project,
                "type = \"issue\"",
            ),
            (
                "parent",
                "type = \"string\"\nwhere = \"parent\"",
                "",
                "`issue`",
            ),
            (
                "blockers",
                "type = \"number\"\nlist = true\nwhere = \"blocked_by\"",
                "",
                "`issue`",
            ),
        ] {
            let e = field_error(
                None,
                &format!(
                    "[tracker]\nkind = \"github\"\n{extra}[ticket.fields.github.{name}]\n{decl}\n"
                ),
            );
            assert!(
                e.contains(&format!("[ticket.fields.github.{name}]")) && e.contains(says),
                "{name}: {e}"
            );
        }
        let (cfg, prov) = field_load(
            None,
            "[ticket.fields.github.parent]\ntype = \"string\"\nwhere = \"parent\"\n",
        )
        .unwrap();
        let e = format!(
            "{:#}",
            check_ticket_fields(&cfg, TrackerKind::Github, &prov.origin).unwrap_err()
        );
        assert!(e.contains("[ticket.fields.github.parent]"), "{e}");
    }

    #[test]
    fn a_linear_field_at_a_place_taking_ids_must_give_ids() {
        for (name, decl, says) in [
            (
                "labels",
                "type = \"string\"\nlist = true\nwhere = \"labels\"",
                "`enum`",
            ),
            ("team", "type = \"string\"\nwhere = \"team\"", "`enum`"),
            ("cycle", "type = \"number\"\nwhere = \"cycle\"", "`enum`"),
            ("board", "type = \"string\"\nwhere = \"project\"", "`enum`"),
            (
                "stage",
                "type = \"date\"\nwhere = \"project_milestone\"",
                "`enum`",
            ),
            ("owner", "type = \"string\"\nwhere = \"assignee\"", "`user`"),
            (
                "tags",
                "type = \"user\"\nlist = true\nwhere = \"labels\"",
                "`enum`",
            ),
        ] {
            let e = field_error(
                None,
                &format!("[tracker]\nkind = \"linear\"\n[ticket.fields.linear.{name}]\n{decl}\n"),
            );
            assert!(
                e.contains(&format!("[ticket.fields.linear.{name}]")) && e.contains(says),
                "{name}: {e}"
            );
        }
        field_load(
            None,
            "[tracker]\nkind = \"linear\"\n[ticket.fields.linear.owner]\ntype = \"user\"\n\
             where = \"assignee\"\n[ticket.fields.linear.due]\ntype = \"string\"\n\
             where = \"due_date\"\n",
        )
        .unwrap();
    }

    #[test]
    fn a_linear_relation_field_must_be_an_issue() {
        for (name, decl) in [
            ("epic", "type = \"number\"\nwhere = \"parent\""),
            ("up", "type = \"date\"\nwhere = \"parent\""),
            ("lead", "type = \"user\"\nwhere = \"parent\""),
            (
                "deps",
                "type = \"string\"\nlist = true\nwhere = \"blocked_by\"",
            ),
            (
                "after",
                "type = \"number\"\nlist = true\nwhere = \"blocked_by\"",
            ),
        ] {
            let e = field_error(
                None,
                &format!("[tracker]\nkind = \"linear\"\n[ticket.fields.linear.{name}]\n{decl}\n"),
            );
            assert!(
                e.contains(&format!("[ticket.fields.linear.{name}]")) && e.contains("`issue`"),
                "{name}: {e}"
            );
        }
        field_load(
            None,
            "[tracker]\nkind = \"linear\"\n[ticket.fields.linear.epic]\ntype = \"issue\"\n\
             where = \"parent\"\n[ticket.fields.linear.deps]\ntype = \"issue\"\nlist = true\n\
             where = \"blocked_by\"\n",
        )
        .unwrap();
    }

    #[test]
    fn a_table_of_another_configured_tracker_is_not_checked() {
        field_load(
            Some("[ticket.fields.linear.team]\nlevel = \"error\"\n"),
            "[tracker]\nkind = \"github\"\n",
        )
        .unwrap();
    }
}
