//! `thymbra secret set | list | rm` (ADR-008): the user's secrets.
//!
//! Secrets belong to the user, not to a workspace, so these commands need
//! none. A value is never printed, and never taken from the command line,
//! where other programs could see it: `set` asks for it without echo in a
//! terminal, else reads it from stdin.

use std::io::{IsTerminal, Read};

use anyhow::bail;
use jiff::Timestamp;
use thymbra_core::secrets::{Place, SecretStore};

/// Reads the value: hidden in a terminal, else all of stdin without its
/// last line break (`echo $TOKEN | thymbra secret set tok`).
fn read_value(name: &str) -> anyhow::Result<String> {
    if std::io::stdin().is_terminal() {
        return Ok(rpassword::prompt_password(format!("Value of `{name}`: "))?);
    }
    let mut value = String::new();
    std::io::stdin().read_to_string(&mut value)?;
    let value = value
        .strip_suffix('\n')
        .map(|v| v.strip_suffix('\r').unwrap_or(v))
        .unwrap_or(&value);
    Ok(value.to_string())
}

pub fn set(name: &str) -> anyhow::Result<()> {
    let store = SecretStore::open()?;
    let value = read_value(name)?;
    if value.is_empty() {
        bail!("no value given; nothing was changed");
    }
    let stored = store.set(name, &value, Timestamp::now())?;
    let verb = if stored.replaced { "Replaced" } else { "Set" };
    match stored.place {
        Place::Keychain => println!("{verb} `{name}` in the OS keychain."),
        Place::File => {
            println!("{verb} `{name}` in {}.", store.path().display());
            eprintln!(
                "warning: `{name}` is not in the OS keychain ({}). The file is readable only \
                 by you, but any program that runs as you can read it.",
                stored.not_in_keychain.unwrap_or_default()
            );
        }
    }
    Ok(())
}

pub fn list() -> anyhow::Result<String> {
    let list = SecretStore::open()?.list()?;
    if list.is_empty() {
        return Ok("No secrets; set one with `thymbra secret set <name>`\n".into());
    }
    let rows: Vec<Vec<String>> = list
        .into_iter()
        .map(|s| {
            let place = match s.place {
                Place::Keychain => "keychain",
                Place::File => "file (not in the keychain)",
            };
            vec![s.name, place.into(), crate::render::time(s.set_at)]
        })
        .collect();
    Ok(crate::render::table(&["NAME", "STORED IN", "SET"], &rows))
}

pub fn remove(name: &str) -> anyhow::Result<()> {
    SecretStore::open()?.remove(name)?;
    println!("Removed `{name}`.");
    Ok(())
}
