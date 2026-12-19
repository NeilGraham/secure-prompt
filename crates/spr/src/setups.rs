//! Named ways to start a tool, such as pi with codemode. Some come with spr; the user's own are
//! in setups.json in spr's settings folder.

use crate::{config, tools::Tool};
use anyhow::{Context, Result, ensure};
use serde::Deserialize;
use std::collections::BTreeMap;

#[derive(Clone, Debug, PartialEq, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Setup {
    pub name: String,
    /// What it is good for, for the menu.
    #[serde(default)]
    pub about: String,
    /// Given to the tool when it starts.
    pub args: Vec<String>,
}

/// What a tool is started with unless something else is chosen.
pub const STANDARD: &str = "standard";

pub fn built_in(tool: Tool) -> Vec<Setup> {
    let setup = |name: &str, about: &str, args: &[&str]| Setup {
        name: name.into(),
        about: about.into(),
        args: args.iter().map(|a| a.to_string()).collect(),
    };
    let mut all = vec![setup(STANDARD, "", &[])];
    if tool == Tool::Pi {
        let about = "The model can also write scripts that call many tools at once and return only what matters, \
                     which saves context in long tasks.";
        all.push(setup("codemode", about, &["--tools", "+codemode"]));
    }
    all
}

/// The setups of a tool, the standard one first.
pub fn of(tool: Tool) -> Result<Vec<Setup>> {
    let path = config::dir().join("setups.json");
    let mut all = built_in(tool);
    if path.exists() {
        let text = std::fs::read(&path).with_context(|| path.display().to_string())?;
        all.extend(own(&text, tool).with_context(|| path.display().to_string())?);
    }
    Ok(all)
}

fn own(text: &[u8], tool: Tool) -> Result<Vec<Setup>> {
    let mut by_tool: BTreeMap<String, Vec<Setup>> = serde_json::from_slice(text)?;
    for (name, setups) in &by_tool {
        name.parse::<Tool>()?;
        for s in setups {
            let plain = s.name.chars().all(|c| c.is_alphanumeric() || " -_+.".contains(c));
            let fits = !s.name.trim().is_empty() && !s.name.starts_with('-') && s.name.chars().count() <= 24;
            ensure!(plain && fits, "a setup needs a short, plain name, not {:?}", s.name);
            ensure!(s.name != STANDARD && s.name != "codemode", "{:?} is a setup of spr's own", s.name);
        }
    }
    Ok(by_tool.remove(tool.name()).unwrap_or_default())
}

/// The arguments of a setup; nothing is the standard one.
pub fn args(tool: Tool, name: &str) -> Result<Vec<String>> {
    if name.is_empty() || name == STANDARD {
        return Ok(vec![]);
    }
    let all = of(tool)?;
    let names = all.iter().map(|s| s.name.as_str()).collect::<Vec<_>>().join(", ");
    let found = all.iter().find(|s| s.name == name);
    Ok(found.with_context(|| format!("{} has no setup {name:?} (there is: {names})", tool.title()))?.args.clone())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_users_own() {
        let text = include_bytes!("../../../examples/setups.json");
        assert_eq!(own(text, Tool::Pi).unwrap()[0].args, ["--tools", "read,grep,find,ls"]);
        assert!(own(text, Tool::Claude).unwrap().is_empty());
        for bad in [
            r#"{"vim": []}"#,
            r#"{"pi": [{"name": "--x", "args": []}]}"#,
            r#"{"pi": [{"name": "codemode", "args": []}]}"#,
        ] {
            assert!(own(bad.as_bytes(), Tool::Pi).is_err(), "{bad}");
        }
    }

    #[test]
    fn codemode_is_one_of_pis() {
        assert_eq!(args(Tool::Pi, "codemode").unwrap(), ["--tools", "+codemode"]);
        assert!(args(Tool::Pi, "").unwrap().is_empty() && args(Tool::Claude, STANDARD).unwrap().is_empty());
        assert!(args(Tool::Claude, "codemode").is_err());
    }
}
