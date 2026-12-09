//! The operator's commands: what whoever runs the server does from its machine, such as making
//! the first administrator. Each runs a command of the site, on the database directly, as
//! [`Caller::OPERATOR`] or as an account the operator names, and prints its answer as JSON.
//!
//! - `youcraft invite <email> [creator|admin]`: invite an address (as a creator by default).
//! - `youcraft admin <email>`: make an address an administrator.
//! - `youcraft block <account>` and `youcraft unblock <account>`, by the account's identifier,
//!   which `admin.accounts` lists.
//! - `youcraft run <command id> [<input JSON>]`: any command, as the operator.
//! - `youcraft as <account> <command id> [<input JSON>]`: any command, as that account would run
//!   it, with its role and the first channel it manages; `token.create` so gives a program the
//!   account's rights over HTTP, uploads included, until the account revokes the token.

use std::str::FromStr;

use serde_json::{Value, json};
use youcraft_api::commands::{admin, invite};
use youcraft_api::{AccountId, Command};

use crate::dispatch;
use crate::site::{Caller, Credential, Site, ViewerKey};

/// How to call them.
pub const USAGE: &str = "youcraft invite <email> [creator|admin] | youcraft admin <email> | \
                         youcraft block <account> | youcraft unblock <account> | \
                         youcraft run <command> [<json>] | \
                         youcraft as <account> <command> [<json>]";

/// What the operator asks: a command of the site and its input, run as the operator itself or
/// as an account.
#[derive(Debug, PartialEq)]
pub struct Operation {
    /// The account it runs as; `None` for the operator.
    pub account: Option<AccountId>,
    /// The command.
    pub id: &'static str,
    /// Its input.
    pub input: Value,
}

/// The operation `arguments` (after the subcommand's name `name`) ask for.
pub fn parse(name: &str, arguments: &[String]) -> Result<Operation, String> {
    let first = arguments.first().map(String::as_str);
    let second = arguments.get(1).map(String::as_str);
    let usage = || format!("usage: {USAGE}");
    let operator = |(id, input)| Operation {
        account: None,
        id,
        input,
    };
    match (name, first, second) {
        ("invite", Some(email), role) => Ok(operator((
            invite::Create::ID,
            json!({"email": email, "role": role.unwrap_or("creator")}),
        ))),
        ("admin", Some(email), None) => Ok(operator((
            invite::Create::ID,
            json!({"email": email, "role": "admin"}),
        ))),
        ("block" | "unblock", Some(account), None) => Ok(operator((
            admin::Block::ID,
            json!({"account": account, "blocked": name == "block"}),
        ))),
        ("run", Some(id), input) if arguments.len() <= 2 => command(id, input).map(operator),
        ("as", Some(account), Some(id)) if arguments.len() <= 3 => {
            let account =
                AccountId::from_str(account).map_err(|_| format!("{account}: not an account"))?;
            let (id, input) = command(id, arguments.get(2).map(String::as_str))?;
            Ok(Operation {
                account: Some(account),
                id,
                input,
            })
        }
        _ => Err(usage()),
    }
}

/// The command named `id`, with `input` as its JSON input (`{}` if none).
fn command(id: &str, input: Option<&str>) -> Result<(&'static str, Value), String> {
    let id = youcraft_api::command::descriptors()
        .into_iter()
        .find(|descriptor| descriptor.id == id)
        .map(|descriptor| descriptor.id)
        .ok_or_else(|| format!("{id}: no such command"))?;
    let input = serde_json::from_str(input.unwrap_or("{}")).map_err(|e| format!("input: {e}"))?;
    Ok((leak(id), input))
}

fn leak(text: String) -> &'static str {
    Box::leak(text.into_boxed_str())
}

/// The answer to `operation`, run on `site`.
pub async fn answer(site: &Site, operation: Operation) -> Result<Value, String> {
    let Operation { account, id, input } = operation;
    let caller = match account {
        None => Caller::OPERATOR,
        Some(account) => {
            let standing = site
                .db(move |store| store.standing(account))
                .await
                .map_err(|error| format!("{account}: {error}"))?
                .ok_or_else(|| format!("{account}: no such account"))?;
            let floor = site.config().signed_in_role;
            Caller::of(&standing, floor, Credential::Operator, ViewerKey::NOBODY)
        }
    };
    dispatch::run(site, caller, id, input)
        .await
        .map_err(|error| format!("{id}: {error}"))
}

/// Run `operation` on `site`, and print its answer.
pub async fn run(site: &Site, operation: Operation) -> Result<(), String> {
    let answer = answer(site, operation).await?;
    crate::print(&format!("{answer:#}"))
}

#[cfg(test)]
mod tests {
    use super::*;
    use youcraft_api::{ChannelId, Grant};
    use youcraft_store::accounts::NewAccount;

    use crate::http::tests::site_where;

    fn arguments(text: &[&str]) -> Vec<String> {
        text.iter().map(|word| (*word).to_owned()).collect()
    }

    #[test]
    fn operator_commands_are_site_commands() {
        let admin = parse("admin", &arguments(&["a@example.com"])).unwrap();
        assert_eq!(
            (admin.account, admin.id, admin.input),
            (
                None,
                "invite.create",
                json!({"email": "a@example.com", "role": "admin"})
            )
        );
        let unblock = parse("unblock", &arguments(&["AAAAAAAAAAE"])).unwrap();
        assert_eq!(
            (unblock.id, unblock.input),
            (
                "admin.block",
                json!({"account": "AAAAAAAAAAE", "blocked": false})
            )
        );
        assert_eq!(
            parse("run", &arguments(&["feed.home"])).unwrap().id,
            "feed.home"
        );
        assert!(parse("run", &arguments(&["no.such"])).is_err());
        assert!(parse("block", &arguments(&[])).is_err());
        let ada = parse("as", &arguments(&["AAAAAAAAAAE", "account.me"])).unwrap();
        assert_eq!(
            ada.account.map(|a| a.to_string()),
            Some("AAAAAAAAAAE".to_owned())
        );
        assert!(parse("as", &arguments(&["not an id", "account.me"])).is_err());
        assert!(parse("as", &arguments(&["AAAAAAAAAAE"])).is_err());
    }

    #[tokio::test]
    async fn a_command_run_as_an_account_is_that_accounts_own() {
        let (site, _) = site_where(Grant::Viewer);
        let ada = AccountId::from_bits(1);
        site.store()
            .create_account(&NewAccount {
                id: ada,
                channel: ChannelId::from_bits(2),
                google_subject: "g1",
                email: "ada@example.com",
                name: "Ada",
                handle: "ada",
                role: Grant::Creator,
                now: 0,
            })
            .unwrap();
        let as_ada = |id: &'static str, input: Value| Operation {
            account: Some(ada),
            id,
            input,
        };
        let made = answer(&site, as_ada("channel.create", json!({"name": "Notes"})))
            .await
            .unwrap();
        let me = answer(&site, as_ada("account.me", json!({})))
            .await
            .unwrap();
        assert_eq!(me["account"], json!(ada.to_string()));
        let owned: Vec<&Value> = me["channels"]
            .as_array()
            .unwrap()
            .iter()
            .filter(|membership| membership["role"] == "owner")
            .map(|membership| &membership["channel"]["id"])
            .collect();
        assert!(owned.contains(&&made["id"]));
        // The operator, as itself, is nobody signed in.
        let operator = Operation {
            account: None,
            id: "account.me",
            input: json!({}),
        };
        assert_eq!(answer(&site, operator).await.unwrap(), Value::Null);
        let nobody = Operation {
            account: Some(AccountId::from_bits(99)),
            id: "account.me",
            input: json!({}),
        };
        assert!(answer(&site, nobody).await.is_err());
    }
}
