//! `thymbra-plugin.toml`: what the core needs to start an external plugin, an
//! MCP server on stdio (ADR-005, `docs/spec/workspace.md`, *Plugin folder*).
//!
//! The manifest is read again each time a step starts, so an edited file
//! counts at once; nothing is cached.

use std::path::{Path, PathBuf};

use indexmap::IndexMap;
use serde::Deserialize;

use crate::procedure::{BUILTIN_PLUGINS, is_procedure_id};
use crate::workspace::PLUGIN_MANIFEST;

/// A plugin folder's manifest, checked.
#[derive(Debug, Clone, PartialEq, Eq, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Manifest {
    pub id: String,
    pub version: String,
    /// The program and its arguments; starts the MCP server on stdio.
    pub command: Vec<String>,
    /// Added to the environment the core runs with.
    #[serde(default)]
    pub env: IndexMap<String, String>,
    /// Secret names the server needs. Each one must be in the step's
    /// `secrets`; it reaches the server as the variable `secret_env` names.
    #[serde(default)]
    pub secrets: Vec<String>,
    #[serde(default)]
    pub secret_env: IndexMap<String, String>,
    /// How the step's capabilities become launch arguments.
    #[serde(default)]
    pub capabilities: CapabilityArgs,
}

/// Launch arguments added once per capability value: `read_args` for each
/// path in `read`, with `{path}` replaced by the path; `write_args` the same
/// for `write`; `hosts_args` for each host in `hosts`, with `{host}`. A
/// capability without its list is not passed to the server, so the server
/// cannot be held to it (ADR-005).
#[derive(Debug, Clone, Default, PartialEq, Eq, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct CapabilityArgs {
    #[serde(default)]
    pub read_args: Vec<String>,
    #[serde(default)]
    pub write_args: Vec<String>,
    #[serde(default)]
    pub hosts_args: Vec<String>,
}

/// A plugin folder: where it is and what its manifest says.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Plugin {
    pub dir: PathBuf,
    pub manifest: Manifest,
}

/// Reads `plugins/<id>/thymbra-plugin.toml`. `id` is the folder name. The
/// error names the file.
pub fn load(plugins_dir: &Path, id: &str) -> Result<Plugin, String> {
    let dir = plugins_dir.join(id);
    let file = dir.join(PLUGIN_MANIFEST);
    let shown = format!("plugins/{id}/{PLUGIN_MANIFEST}");
    let src = std::fs::read_to_string(&file).map_err(|e| format!("{shown}: {e}"))?;
    let manifest = parse(&src, id).map_err(|e| format!("{shown}: {e}"))?;
    Ok(Plugin { dir, manifest })
}

/// The `id` a manifest declares, if it can be read; for installing a
/// folder whose name may differ.
pub fn declared_id(src: &str) -> Option<String> {
    let table: toml::Table = toml::from_str(src).ok()?;
    table.get("id")?.as_str().map(str::to_string)
}

/// Parses and checks a manifest for the plugin folder `folder`.
pub fn parse(src: &str, folder: &str) -> Result<Manifest, String> {
    // One line, e.g. "line 3: missing field `version`".
    let m: Manifest = toml::from_str(src).map_err(|e| match e.span() {
        Some(span) => format!(
            "line {}: {}",
            src[..span.start].matches('\n').count() + 1,
            e.message()
        ),
        None => e.message().to_string(),
    })?;
    if m.id != folder {
        return Err(format!(
            "`id` is `{}`, but the folder is `{folder}`; they must be the same",
            m.id
        ));
    }
    if !is_procedure_id(&m.id) {
        return Err(format!(
            "invalid `id` `{}`: use lowercase letters, digits and `-`, starting with a letter or digit, at most 64 characters",
            m.id
        ));
    }
    if BUILTIN_PLUGINS.contains(&m.id.as_str()) {
        return Err(format!(
            "`{}` is a built-in plugin; choose another id",
            m.id
        ));
    }
    if m.version.trim().is_empty() {
        return Err("`version` is empty".into());
    }
    if m.command.first().is_none_or(|p| p.trim().is_empty()) {
        return Err("`command` needs at least the program to start".into());
    }
    for s in &m.secrets {
        if !m.secret_env.contains_key(s) {
            return Err(format!(
                "secret `{s}` has no variable in `secret_env`; add `{s} = \"NAME\"`"
            ));
        }
    }
    for s in m.secret_env.keys() {
        if !m.secrets.contains(s) {
            return Err(format!(
                "`secret_env` names `{s}`, which is not in `secrets`"
            ));
        }
    }
    let placeholder = |list: &[String], name: &str, p: &str| {
        if !list.is_empty() && !list.iter().any(|a| a.contains(p)) {
            return Err(format!("`capabilities.{name}` must contain `{p}`"));
        }
        Ok(())
    };
    placeholder(&m.capabilities.read_args, "read_args", "{path}")?;
    placeholder(&m.capabilities.write_args, "write_args", "{path}")?;
    placeholder(&m.capabilities.hosts_args, "hosts_args", "{host}")?;
    Ok(m)
}

#[cfg(test)]
mod tests {
    use super::*;

    const WEATHER: &str = r#"
id = "weather"
version = "0.1.0"
command = ["node", "index.js"]
env = { UNITS = "metric" }
secrets = ["weather_api_key"]
secret_env = { weather_api_key = "WEATHER_API_KEY" }

[capabilities]
read_args = ["{path}"]
"#;

    #[test]
    fn the_spec_example_reads() {
        let m = parse(WEATHER, "weather").unwrap();
        assert_eq!(m.command, ["node", "index.js"]);
        assert_eq!(m.env["UNITS"], "metric");
        assert_eq!(m.secret_env["weather_api_key"], "WEATHER_API_KEY");
        assert_eq!(m.capabilities.read_args, ["{path}"]);
        assert!(m.capabilities.write_args.is_empty());
    }

    #[test]
    fn mistakes_are_named() {
        let cases = [
            (
                WEATHER.replace("weather\"\nversion", "other\"\nversion"),
                "folder is `weather`",
            ),
            (
                WEATHER.replace("\"node\", \"index.js\"", ""),
                "`command` needs",
            ),
            (
                WEATHER.replace("version = \"0.1.0\"", "version = \" \""),
                "`version` is empty",
            ),
            (
                WEATHER.replace("secret_env = { weather_api_key = \"WEATHER_API_KEY\" }", ""),
                "no variable in `secret_env`",
            ),
            (
                WEATHER.replace("[\"{path}\"]", "[\"--root\"]"),
                "must contain `{path}`",
            ),
            (format!("{WEATHER}\ncolour = 1\n"), "unknown field"),
        ];
        for (src, want) in cases {
            let e = parse(&src, "weather").unwrap_err();
            assert!(e.contains(want), "{want}: {e}");
        }
        let shell = WEATHER.replace("\"weather\"", "\"shell\"");
        assert!(parse(&shell, "shell").unwrap_err().contains("built-in"));
    }

    #[test]
    fn load_names_the_file() {
        let dir = tempfile::tempdir().unwrap();
        let e = load(dir.path(), "weather").unwrap_err();
        assert!(
            e.starts_with("plugins/weather/thymbra-plugin.toml: "),
            "{e}"
        );
        std::fs::create_dir(dir.path().join("weather")).unwrap();
        std::fs::write(dir.path().join("weather").join(PLUGIN_MANIFEST), WEATHER).unwrap();
        let p = load(dir.path(), "weather").unwrap();
        assert_eq!(p.dir, dir.path().join("weather"));
        assert_eq!(p.manifest.version, "0.1.0");
    }
}
