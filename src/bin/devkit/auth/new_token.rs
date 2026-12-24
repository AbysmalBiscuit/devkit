//! The page on GitHub that creates a fine-grained token for devkit, with its
//! fields filled in. Everything here is decided without IO.

use std::fmt;

use devkit_common::{
    forge::{remote::same_host, rest::encode},
    github::{GITHUB_COM, OwnerKind},
};

/// One permission a token needs, named as GitHub's page names it in a link.
#[derive(Debug, PartialEq, Eq)]
pub struct Permission {
    pub name: &'static str,
    pub access: &'static str,
    /// What devkit does with it.
    pub reason: &'static str,
    needed: Needed,
}

/// The project board that holds the issues' status, ticket fields, or both.
pub struct Board {
    pub owner: String,
    pub number: u64,
    /// What kind of account `owner` is, or why that could not be read.
    pub owner_kind: Result<OwnerKind, String>,
    pub holds: Holds,
}

/// What a project board holds that devkit reads and writes.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Holds {
    Status,
    Fields,
    StatusAndFields,
}

impl Holds {
    fn label(self) -> &'static str {
        match self {
            Holds::Status => "status",
            Holds::Fields => "ticket fields",
            Holds::StatusAndFields => "status and ticket fields",
        }
    }

    fn needs(self) -> &'static str {
        match self {
            Holds::Status => "needs",
            Holds::Fields | Holds::StatusAndFields => "need",
        }
    }
}

/// GitHub's page for a new token, and what to tell the person who fills it in.
pub struct TokenPage {
    pub url: String,
    owner: String,
    host: String,
    permissions: Vec<&'static Permission>,
    notes: Vec<String>,
}

impl TokenPage {
    /// The page for a token that reaches `owner`'s repositories on `host`.
    /// `board` is the project that holds the issues' status, ticket fields, or
    /// both, if any.
    pub fn new(host: &str, owner: &str, board: Option<&Board>) -> TokenPage {
        let on_board = board.is_some_and(|b| {
            b.owner_kind == Ok(OwnerKind::Organization) && b.owner.eq_ignore_ascii_case(owner)
        });
        let permissions: Vec<&'static Permission> = PERMISSIONS
            .iter()
            .filter(|p| match p.needed {
                Needed::Always => true,
                Needed::OrganizationBoard => on_board,
            })
            .collect();
        let mut notes: Vec<String> = board
            .and_then(|b| board_note(b, owner))
            .into_iter()
            .collect();
        if !fills_in_fields(host) {
            notes.push(format!(
                "GitHub does not document filled-in fields for {host}, so check each one on the page."
            ));
        }
        TokenPage {
            url: url(host, owner, &permissions),
            owner: owner.to_string(),
            host: host.to_string(),
            permissions,
            notes,
        }
    }
}

/// The notes, the link, and what the person does on the page.
impl fmt::Display for TokenPage {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        for note in &self.notes {
            writeln!(f, "⚠ {note}\n")?;
        }
        writeln!(
            f,
            "Open this page to create a token for {} on {}:\n\n  {}\n",
            self.owner, self.host, self.url
        )?;
        writeln!(f, "It asks for:")?;
        for p in &self.permissions {
            let grant = format!("{}={}", p.name, p.access);
            writeln!(f, "  {grant:<27}  {}", p.reason)?;
        }
        writeln!(
            f,
            "\nThe link cannot choose repositories: select them on the page, under \"Repository access\".\n"
        )
    }
}

/// When a token needs a permission.
#[derive(Debug, PartialEq, Eq)]
enum Needed {
    Always,
    /// An organization that owns the token also owns the board.
    OrganizationBoard,
}

const PERMISSIONS: [Permission; 5] = [
    Permission {
        name: "issues",
        access: "write",
        reason: "file and edit tickets, and move the status that an issue holds itself",
        needed: Needed::Always,
    },
    Permission {
        name: "pull_requests",
        access: "write",
        reason: "open, read, and edit pull requests, and request reviewers",
        needed: Needed::Always,
    },
    Permission {
        name: "contents",
        access: "read",
        reason: "read the branches and commits that a pull request is made of",
        needed: Needed::Always,
    },
    Permission {
        name: "statuses",
        access: "read",
        reason: "read the commit statuses of a pull request",
        needed: Needed::Always,
    },
    Permission {
        name: "organization_projects",
        access: "write",
        reason: "move an issue's status and write ticket fields on the `[github] project` board",
        needed: Needed::OrganizationBoard,
    },
];

/// The longest token name GitHub's page takes.
const NAME_LIMIT: usize = 40;

/// How long the token lasts, in days. GitHub takes 1 to 366.
const EXPIRES_IN_DAYS: &str = "90";

fn board_note(board: &Board, owner: &str) -> Option<String> {
    let Board {
        owner: holder,
        number,
        owner_kind,
        holds,
    } = board;
    let (label, needs, without) = (holds.label(), holds.needs(), without_board(*holds));
    match owner_kind {
        Ok(OwnerKind::User) => Some(format!(
            "The user account {holder} owns project {number}, and a fine-grained token cannot reach a user's project. {without}"
        )),
        _ if !holder.eq_ignore_ascii_case(owner) => Some(format!(
            "{holder} owns project {number}, so its {label} {needs} a token for that owner too: `devkit auth github --new --owner {holder}`. That token cannot read private issues of another owner, so devkit cannot reach the {label} of those issues."
        )),
        Ok(OwnerKind::Organization) => None,
        Err(why) => Some(format!(
            "Could not tell whether {holder}, which owns project {number}, is an organization ({why}). If it is, set the organization permission \"Projects\" to read and write on the page. If it is a user account, a fine-grained token cannot reach the project, and this applies: {without}"
        )),
    }
}

/// What to do, and what stops working, when no fine-grained token reaches the
/// board.
fn without_board(holds: Holds) -> &'static str {
    match holds {
        Holds::Status => "Set `status_source = \"issue\"` under `[github]` to keep status working.",
        Holds::Fields => "Ticket fields on that project do not work with this token.",
        Holds::StatusAndFields => {
            "Set `status_source = \"issue\"` under `[github]` to keep status working. Ticket fields on that project do not work with this token."
        }
    }
}

/// Whether GitHub documents the link's parameters for `host`: github.com and
/// its `ghe.com` tenants, not GitHub Enterprise Server.
fn fills_in_fields(host: &str) -> bool {
    same_host(host, GITHUB_COM) || host.to_ascii_lowercase().ends_with(".ghe.com")
}

fn url(host: &str, owner: &str, permissions: &[&Permission]) -> String {
    let name: String = format!("devkit {owner}").chars().take(NAME_LIMIT).collect();
    let description = format!("Lets devkit work on tickets and pull requests of {owner}");
    let fields = [
        ("name", name.as_str()),
        ("description", description.as_str()),
        ("target_name", owner),
        ("expires_in", EXPIRES_IN_DAYS),
    ];
    let query: Vec<String> = fields
        .into_iter()
        .chain(permissions.iter().map(|p| (p.name, p.access)))
        .map(|(field, value)| format!("{field}={}", encode(value)))
        .collect();
    format!(
        "https://{host}/settings/personal-access-tokens/new?{}",
        query.join("&")
    )
}

#[cfg(test)]
mod tests {
    use super::*;

    const REFERENCE: &str = include_str!(concat!(
        env!("CARGO_MANIFEST_DIR"),
        "/plugin/skills/using-devkit/references/diagnostics.md"
    ));

    fn board(owner: &str, owner_kind: Result<OwnerKind, String>) -> Board {
        Board {
            owner: owner.to_string(),
            number: 3,
            owner_kind,
            holds: Holds::Status,
        }
    }

    fn query_value<'a>(url: &'a str, field: &str) -> Option<&'a str> {
        url.split(['?', '&'])
            .filter_map(|kv| kv.split_once('='))
            .find(|(key, _)| *key == field)
            .map(|(_, value)| value)
    }

    #[test]
    fn the_link_fills_in_every_field() {
        let page = TokenPage::new("github.com", "acme", None);
        assert_eq!(
            page.url,
            "https://github.com/settings/personal-access-tokens/new?name=devkit%20acme&description=Lets%20devkit%20work%20on%20tickets%20and%20pull%20requests%20of%20acme&target_name=acme&expires_in=90&issues=write&pull_requests=write&contents=read&statuses=read"
        );
    }

    #[test]
    fn a_long_owner_keeps_the_name_inside_the_limit() {
        let owner = "a".repeat(39);
        let page = TokenPage::new("github.com", &owner, None);
        let name = query_value(&page.url, "name").unwrap().replace("%20", " ");
        assert_eq!(name.chars().count(), 40);
        assert_eq!(query_value(&page.url, "target_name"), Some(owner.as_str()));
    }

    #[test]
    fn an_organizations_board_adds_the_projects_permission() {
        let board = board("Acme", Ok(OwnerKind::Organization));
        let page = TokenPage::new("github.com", "acme", Some(&board));
        assert!(page.url.ends_with("&organization_projects=write"));
        assert!(!page.to_string().contains('⚠'));
    }

    #[test]
    fn a_users_board_is_warned_about_before_the_link() {
        let board = board("acme", Ok(OwnerKind::User));
        let page = TokenPage::new("github.com", "acme", Some(&board));
        assert!(!page.url.contains("organization_projects"));
        let text = page.to_string();
        let note_at = text
            .find("status_source = \"issue\"")
            .expect("note names the setting");
        let link_at = text.find("https://").expect("text holds the link");
        assert!(note_at < link_at);
    }

    #[test]
    fn a_users_board_holding_status_and_fields_warns_about_both() {
        let board = Board {
            holds: Holds::StatusAndFields,
            ..board("acme", Ok(OwnerKind::User))
        };
        let text = TokenPage::new("github.com", "acme", Some(&board)).to_string();
        assert!(text.contains("status_source = \"issue\""));
        assert!(text.contains("Ticket fields on that project do not work"));
    }

    #[test]
    fn a_users_board_holding_only_fields_does_not_mention_status_source() {
        let board = Board {
            holds: Holds::Fields,
            ..board("acme", Ok(OwnerKind::User))
        };
        let text = TokenPage::new("github.com", "acme", Some(&board)).to_string();
        assert!(!text.contains("status_source"));
        assert!(text.contains("Ticket fields on that project do not work"));
    }

    #[test]
    fn another_owners_board_needs_its_own_token() {
        let board = board("planning", Ok(OwnerKind::Organization));
        let page = TokenPage::new("github.com", "acme", Some(&board));
        assert!(!page.url.contains("organization_projects"));
        assert!(
            page.to_string()
                .contains("devkit auth github --new --owner planning")
        );
        assert!(page.to_string().contains("private issues of another owner"));
    }

    #[test]
    fn an_unknown_board_owner_is_said_with_the_reason() {
        let board = board("acme", Err("GitHub has no account acme".into()));
        let page = TokenPage::new("github.com", "acme", Some(&board));
        assert!(!page.url.contains("organization_projects"));
        let text = page.to_string();
        assert!(text.contains("GitHub has no account acme"));
        assert!(text.contains("status_source = \"issue\""));
    }

    #[test]
    fn an_enterprise_server_page_is_on_its_own_host() {
        let page = TokenPage::new("ghe.acme.test", "acme", None);
        assert!(
            page.url
                .starts_with("https://ghe.acme.test/settings/personal-access-tokens/new?")
        );
        assert!(page.to_string().contains("does not document"));

        let tenant = TokenPage::new("acme.ghe.com", "acme", None);
        assert!(!tenant.to_string().contains("does not document"));
    }

    #[test]
    fn the_reference_lists_each_permission_with_its_reason() {
        for p in &PERMISSIONS {
            let row = format!("| `{}` | {} | {} |", p.name, p.access, p.reason);
            assert!(REFERENCE.contains(&row), "reference lacks row: {row}");
        }
    }
}
