//! `yana-rt isolation ...`: how a person (or the app) reads and changes
//! whether commands in this folder run confined.

use super::*;
use crate::capability::command::AGENT_CHILD_ENV;

fn project_root() -> Result<PathBuf> {
    std::env::current_dir().context("cannot resolve project root")
}

/// Defence in depth: changing the setting is for a person, not for a command
/// the agent started.
fn refuse_inside_agent_command(marker_set: bool) -> Result<()> {
    if marker_set {
        bail!("this was started by an agent's command; a person must change isolation themselves");
    }
    Ok(())
}

fn report(root: &Path) -> serde_json::Value {
    let problem = backend_check().err().map(|error| error.to_string());
    serde_json::json!({
        "enabled": is_enabled(root),
        "available": problem.is_none(),
        "problem": problem,
    })
}

pub(crate) fn cmd_isolation_status(json: bool) -> Result<()> {
    let value = report(&project_root()?);
    if json {
        println!("{}", serde_json::to_string_pretty(&value)?);
        return Ok(());
    }
    let enabled = value["enabled"].as_bool().unwrap_or(false);
    println!("command isolation is {} for this folder", if enabled { "on" } else { "off" });
    if let Some(problem) = value["problem"].as_str() {
        println!("not available here: {problem}");
    }
    Ok(())
}

pub(crate) fn cmd_isolation_set(enabled: bool, decided_by: &str, json: bool) -> Result<()> {
    refuse_inside_agent_command(std::env::var_os(AGENT_CHILD_ENV).is_some())?;
    set_enabled(&project_root()?, enabled, decided_by)?;
    cmd_isolation_status(json)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn an_agent_command_cannot_change_the_setting() {
        assert!(refuse_inside_agent_command(true).is_err());
        assert!(refuse_inside_agent_command(false).is_ok());
    }
}
