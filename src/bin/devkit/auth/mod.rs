use std::{
    io::{IsTerminal, Read},
    path::Path,
};

use anyhow::{Context, Result};
use devkit_common::{
    forge::{Repo, remote::same_host},
    github::{self, Api, TokenSource},
    progress::Steps,
    secrets, slack,
    tracker::linear,
};
use devkit_config::StatusSource;
use new_token::{Board, Holds, TokenPage};

use crate::Provider;

mod browser;
mod new_token;
mod supabase;

pub use supabase::SupabaseLogin;

fn store_linear(path: &Path, token: &str, id: &linear::LinearIdentity) -> Result<()> {
    secrets::store_at(path, "linear_api_key", token)?;
    secrets::store_at(path, "linear_workspace", &id.workspace_url_key)?;
    Ok(())
}

fn store_slack(path: &Path, token: &str) -> Result<()> {
    secrets::store_at(path, "slack_token", token)
}

pub fn run(
    provider: Provider,
    token: Option<String>,
    owner: Option<String>,
    new: bool,
    login: SupabaseLogin,
) -> Result<()> {
    if !matches!(provider, Provider::Supabase) && login.any() {
        anyhow::bail!(
            "--with, --email, --password and --url apply to `devkit auth supabase` alone"
        );
    }
    if !matches!(provider, Provider::Github) && owner.is_some() {
        anyhow::bail!("--owner applies to `devkit auth github` alone");
    }
    if !matches!(provider, Provider::Github) && new {
        anyhow::bail!("--new applies to `devkit auth github` alone");
    }
    if let Provider::Supabase = provider {
        anyhow::ensure!(
            token.is_none(),
            "`devkit auth supabase` takes no --token: it signs in by browser, --email or --password"
        );
        return supabase::run(login);
    }
    if let Provider::Github = provider {
        return github(token, owner, new);
    }
    let token = acquire(provider, token)?;
    let path = secrets::secrets_path();
    let steps = Steps::new();
    match provider {
        Provider::Linear => {
            let id = steps
                .during("Validating Linear API key...", || linear::validate(&token))
                .context("validating Linear API key")?;
            store_linear(&path, &token, &id)?;
            println!(
                "✓ linear: workspace \"{}\" ({})",
                id.workspace_url_key, id.viewer_email
            );
        }
        Provider::Slack => {
            let id = steps
                .during("Validating Slack token...", || slack::validate(&token))
                .context("validating Slack token")?;
            store_slack(&path, &token)?;
            println!("✓ slack: team \"{}\" (user {})", id.team, id.user);
        }
        Provider::Github | Provider::Supabase => unreachable!("handled above"),
    }
    println!("  saved to {}", path.display());
    Ok(())
}

/// The token on standard input, trimmed, or `None` when standard input is a
/// terminal.
fn piped_stdin() -> Result<Option<String>> {
    if std::io::stdin().is_terminal() {
        return Ok(None);
    }
    let mut buf = String::new();
    std::io::stdin()
        .read_to_string(&mut buf)
        .context("reading token from stdin")?;
    Ok(Some(buf.trim().to_string()))
}

fn hidden_prompt(provider: Provider) -> Result<String> {
    let entered = rpassword::prompt_password(format!("Paste your {} token: ", provider.label()))
        .context("reading token")?;
    Ok(entered.trim().to_string())
}

fn prompt_token(provider: Provider) -> Result<String> {
    eprintln!("{}", hint(provider));
    hidden_prompt(provider)
}

fn acquire(provider: Provider, token: Option<String>) -> Result<String> {
    if let Some(t) = token {
        return Ok(t.trim().to_string());
    }
    match piped_stdin()? {
        Some(t) => Ok(t),
        None => prompt_token(provider),
    }
}

fn hint(provider: Provider) -> &'static str {
    match provider {
        Provider::Linear => "Create a Personal API Key at https://linear.app/settings/api",
        Provider::Slack => "Create a bot token on your Slack app's OAuth & Permissions page",
        Provider::Github => "Create a fine-grained token with `devkit auth github --new`",
        Provider::Supabase => "run: devkit auth supabase",
    }
}

fn github(token: Option<String>, owner: Option<String>, new: bool) -> Result<()> {
    if new {
        return new_github_token(owner);
    }
    let Some(token) = github_token(token, owner.is_some())? else {
        return report_github();
    };
    let project = github_project();
    let owner = token_owner(owner, &project.repos)?;
    store_github(&project.host, &owner, &token)
}

/// Shows the page that creates a token for `owner`, then takes the token from
/// the hidden prompt. Off a terminal nothing is read: the command that stores
/// the token is printed instead.
fn new_github_token(owner: Option<String>) -> Result<()> {
    let project = github_project();
    let owner = token_owner(owner, &project.repos)?;
    let board = project.board.map(|(holder, number, holds)| Board {
        owner_kind: github::owner_kind(&project.host, &holder).map_err(|e| format!("{e:#}")),
        owner: holder,
        number,
        holds,
    });
    let page = TokenPage::new(&project.host, &owner, board.as_ref());
    print!("{page}");
    if !std::io::stdin().is_terminal() {
        println!(
            "Then store the token. This command reads it from standard input:\n\n  devkit auth github --token - --owner {owner}"
        );
        return Ok(());
    }
    browser::open(&page.url);
    let token = hidden_prompt(Provider::Github)?;
    anyhow::ensure!(!token.is_empty(), "no token given");
    store_github(&project.host, &owner, &token)
}

/// The GitHub token to store: `-` reads standard input or prompts on a
/// terminal, another flag value is the token, and an owner without a flag
/// prompts on a terminal. With neither a flag nor an owner there is no token to
/// store.
fn github_token(flag: Option<String>, owner_given: bool) -> Result<Option<String>> {
    let token = match flag.as_deref().map(str::trim) {
        Some("-") => match piped_stdin()? {
            Some(piped) => piped,
            None => prompt_token(Provider::Github)?,
        },
        Some(token) => token.to_string(),
        None if owner_given && std::io::stdin().is_terminal() => prompt_token(Provider::Github)?,
        None if owner_given => {
            anyhow::bail!("no token given: pass `--token -` to read one from standard input")
        }
        None => return Ok(None),
    };
    anyhow::ensure!(!token.is_empty(), "no token given");
    Ok(Some(token))
}

/// One `gh` account on one host, as `gh auth status --json hosts` reports it.
struct GhHost {
    login: String,
    host: String,
    active: bool,
}

/// Parse the `hosts` map from `gh auth status --json hosts` (the inner object
/// keyed by host, not the `{"hosts": ...}` envelope). Anything malformed, such
/// as a missing map, a host whose value is not an array, or an entry with no
/// `login`, degrades to leaving that entry out. This is a diagnostic, not a
/// gate: it never errors and never fails the command.
fn parse_gh_hosts(hosts: &serde_json::Value) -> Vec<GhHost> {
    let Some(map) = hosts.as_object() else {
        return Vec::new();
    };
    map.iter()
        .flat_map(|(host, accounts)| {
            let accounts = accounts.as_array().cloned().unwrap_or_default();
            let host = host.clone();
            accounts.into_iter().filter_map(move |a| {
                Some(GhHost {
                    login: a.get("login")?.as_str()?.to_string(),
                    host: host.clone(),
                    active: a.get("active").and_then(|v| v.as_bool()).unwrap_or(false),
                })
            })
        })
        .collect()
}

fn source_label(source: TokenSource) -> String {
    match source {
        TokenSource::Env(var) => var.to_string(),
        TokenSource::Stored(whose) => format!("the one stored for {whose}"),
        TokenSource::Gh => "gh auth token".to_string(),
        TokenSource::None => "none".to_string(),
    }
}

/// One identity line per token devkit would send, then `gh`'s accounts. `gh`'s
/// active account is the same identity only for `TokenSource::Gh`, so the
/// accounts are listed below the identities as diagnostics.
fn github_report(identities: &[(TokenSource, Result<String, String>)], hosts: &[GhHost]) -> String {
    let mut out = String::new();
    for (source, viewer) in identities {
        match (source, viewer) {
            (TokenSource::None, _) => {
                out.push_str("✗ github: no token found\n");
                out.push_str("  set GH_TOKEN or GITHUB_TOKEN, or run: gh auth login\n");
                out.push_str("  or run: devkit auth github --token -\n");
            }
            (source, Ok(login)) => {
                out.push_str(&format!(
                    "✓ github: {login}  (token from {})\n",
                    source_label(*source)
                ));
            }
            (source, Err(why)) => {
                out.push_str(&format!(
                    "⚠ github: token from {} but could not resolve the identity\n  {why}\n",
                    source_label(*source)
                ));
            }
        }
    }
    if !hosts.is_empty() {
        out.push_str("\ngh accounts on this machine:\n");
        for h in hosts {
            let marker = if h.active { "*" } else { " " };
            out.push_str(&format!("  {marker} {} ({})\n", h.login, h.host));
        }
        if identities
            .iter()
            .any(|(source, _)| !matches!(source, TokenSource::Gh))
        {
            out.push_str(
                "  (devkit's identity above comes from the token, not gh's active account)\n",
            );
        }
    }
    out
}

fn gh_auth_status_hosts() -> serde_json::Value {
    devkit_common::cmd::capture("gh", &["auth", "status", "--json", "hosts"], None)
        .ok()
        .and_then(|out| serde_json::from_str(&out).ok())
        .unwrap_or_default()
}

/// What the project devkit runs in says about GitHub.
struct GithubProject {
    /// Its forge's host when that forge is GitHub, GitHub Enterprise included,
    /// github.com otherwise.
    host: String,
    /// Its repositories on that host.
    repos: Vec<Repo>,
    /// The owner and number of the `[github] project` board the token must
    /// reach, with what devkit reads and writes on it.
    board: Option<(String, u64, Holds)>,
}

fn github_project() -> GithubProject {
    let cfg = devkit_ports::load::load(None, Path::new(".")).ok();
    let (forge, gh, fields) = match cfg {
        Some(l) => (
            l.config.forge,
            l.config.github,
            l.config.ticket.fields.github,
        ),
        None => Default::default(),
    };
    let resolved = devkit_common::forge::resolve(&forge, &gh, ".", None);
    let issues_owner = resolved.repos.issues().map(Repo::owner).unwrap_or_default();
    let on_status = gh.status_source() == StatusSource::Project;
    let on_fields = fields.values().any(|d| {
        d.r#where
            .as_ref()
            .is_some_and(|place| place.on_github_project())
    });
    let holds = match (on_status, on_fields) {
        (false, false) => None,
        (true, false) => Some(Holds::Status),
        (false, true) => Some(Holds::Fields),
        (true, true) => Some(Holds::StatusAndFields),
    };
    let board = gh
        .project
        .as_ref()
        .zip(holds)
        .map(|(project, holds)| {
            (
                project.owner_or(issues_owner).to_string(),
                project.number,
                holds,
            )
        })
        .filter(|(owner, ..)| !owner.is_empty());
    let host = resolved.repos.github_host().to_string();
    let repos = [resolved.repos.prs(), resolved.repos.issues()]
        .into_iter()
        .filter_map(Result::ok)
        .filter(|repo| same_host(&repo.host, &host))
        .cloned()
        .collect();
    GithubProject { host, repos, board }
}

/// The owner to store a token for: the one given, else the owner of the
/// project's repository.
fn token_owner(given: Option<String>, repos: &[Repo]) -> Result<String> {
    let owner = match given {
        Some(owner) => owner,
        None => repos
            .first()
            .map(|repo| repo.owner().to_string())
            .context("no GitHub repository here to take the owner from: pass --owner")?,
    };
    anyhow::ensure!(
        !owner.is_empty()
            && owner
                .chars()
                .all(|c| c.is_ascii_alphanumeric() || c == '-' || c == '_'),
        "--owner must be a GitHub account name of ASCII letters, digits, '-' and '_'"
    );
    Ok(owner)
}

fn store_github(host: &str, owner: &str, token: &str) -> Result<()> {
    let login = Steps::new()
        .during("Validating GitHub token...", || {
            github::validate(host, token)
        })
        .context("validating GitHub token")?;
    let path = secrets::secrets_path();
    secrets::store_github_token_at(&path, host, owner, token)?;
    println!("✓ github: {login}, for repositories of {owner} on {host}");
    println!("  saved to {}", path.display());
    if let Some(var) = github::env_override(host) {
        println!("  {var} is set, and wins over a stored token");
    }
    Ok(())
}

fn report_github() -> Result<()> {
    let GithubProject { host, repos, .. } = github_project();
    let apis: Vec<Api> = if repos.is_empty() {
        vec![Api::new(&host)]
    } else {
        repos.iter().map(Api::for_repo).collect()
    };
    let identities: Vec<(TokenSource, Result<String, String>)> = github::by_token(apis)
        .into_iter()
        .map(|(api, _)| {
            let source = api.token_source();
            let viewer = match source {
                TokenSource::None => Err("no token".to_string()),
                TokenSource::Env(_) | TokenSource::Stored(_) | TokenSource::Gh => api
                    .rest_get("/user")
                    .map_err(|e| format!("{e:#}"))
                    .and_then(|v| {
                        v.get("login")
                            .and_then(|l| l.as_str())
                            .map(String::from)
                            .ok_or_else(|| "GitHub's /user response has no login".to_string())
                    }),
            };
            (source, viewer)
        })
        .collect();
    let hosts = parse_gh_hosts(&gh_auth_status_hosts()["hosts"]);
    print!("{}", github_report(&identities, &hosts));
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn linear_store_persists_key_and_workspace() {
        let dir = tempfile::tempdir().unwrap();
        let p = dir.path().join("secrets.toml");
        let id = linear::LinearIdentity {
            workspace_url_key: "adaptyv".into(),
            org_name: "Adaptyv".into(),
            viewer_email: "me@x.io".into(),
        };
        store_linear(&p, "lin_secret", &id).unwrap();
        let body = std::fs::read_to_string(&p).unwrap();
        assert!(body.contains("lin_secret"));
        assert!(body.contains("adaptyv"));
    }

    #[test]
    fn the_identity_comes_from_the_token_not_the_active_gh_account() {
        // devkit reads GH_TOKEN, then GITHUB_TOKEN, and only then falls
        // back to `gh auth token`. With either variable set, the active
        // gh account is not the identity devkit uses, and reporting it
        // as such would mislead precisely the user who most needs the
        // answer.
        let out = github_report(
            &[(TokenSource::Env("GH_TOKEN"), Ok("ci-bot".to_string()))],
            &[GhHost {
                login: "a-human".into(),
                host: "github.com".into(),
                active: true,
            }],
        );
        assert!(out.contains("ci-bot"), "{out}");
        assert!(out.contains("GH_TOKEN"), "{out}");
        // The gh accounts are secondary diagnostics, below the identity line.
        assert!(
            out.find("ci-bot").unwrap() < out.find("a-human").unwrap(),
            "{out}"
        );
    }

    #[test]
    fn a_stored_token_names_the_owner_it_is_stored_for() {
        let out = github_report(
            &[(TokenSource::Stored("github.com/acme"), Ok("me".to_string()))],
            &[],
        );
        assert!(out.contains("✓ github: me"), "{out}");
        assert!(out.contains("the one stored for github.com/acme"), "{out}");
    }

    #[test]
    fn each_token_source_prints_its_own_identity_line() {
        let out = github_report(
            &[
                (TokenSource::Env("GH_TOKEN"), Ok("ci-bot".to_string())),
                (
                    TokenSource::Stored("github.com/acme"),
                    Ok("human".to_string()),
                ),
            ],
            &[],
        );
        assert_eq!(out.matches("✓ github:").count(), 2, "{out}");
        assert!(out.contains("ci-bot") && out.contains("human"), "{out}");
    }

    #[test]
    fn a_failed_identity_lookup_says_why() {
        let why = "TLS certificate not trusted (UnknownIssuer)";
        let out = github_report(&[(TokenSource::Env("GH_TOKEN"), Err(why.to_string()))], &[]);
        assert!(out.contains("could not resolve the identity"), "{out}");
        assert!(out.contains(why), "{out}");
    }

    #[test]
    fn no_token_prints_the_login_instruction() {
        let out = github_report(&[(TokenSource::None, Err("no token".to_string()))], &[]);
        assert!(out.contains("gh auth login"), "{out}");
        assert!(
            out.contains("GH_TOKEN") && out.contains("GITHUB_TOKEN"),
            "{out}"
        );
        assert!(out.contains("devkit auth github --token -"), "{out}");
    }

    #[test]
    fn a_malformed_or_missing_hosts_payload_degrades() {
        assert!(parse_gh_hosts(&serde_json::json!({})).is_empty());
        assert!(parse_gh_hosts(&serde_json::json!({"github.com": "nonsense"})).is_empty());
    }
}
