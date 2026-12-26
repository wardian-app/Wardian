//! Owner-pinned ordinary automation eligible for controller launch.

use crate::automation::{self, Blueprint};
use crate::controllers::AutomationGrant;
use crate::paths::is_safe_path_component;
use sha2::{Digest, Sha256};
use std::fs::OpenOptions;
use std::io::Read;
use std::path::Path;

const MAX_WORKFLOW_BYTES: usize = 1024 * 1024;

pub struct RegisteredPlan {
    pub blueprint: Blueprint,
    pub role: String,
}

/// Read one owner-library workflow and validate the same bytes that will drive
/// the engine. The route accepts one manual trigger and one static task.
pub fn load(grant: &AutomationGrant) -> Result<RegisteredPlan, String> {
    let library =
        crate::paths::library_automations_dir().ok_or("Automation library unavailable")?;
    load_in(&library, grant)
}

fn load_in(library: &Path, grant: &AutomationGrant) -> Result<RegisteredPlan, String> {
    if !is_safe_path_component(&grant.workflow_id) {
        return Err("Invalid automation workflow ID".into());
    }
    let root = library
        .canonicalize()
        .map_err(|_| "Automation library unavailable")?;
    let path = root
        .join(format!("{}.md", grant.workflow_id))
        .canonicalize()
        .ok()
        .filter(|path| path.starts_with(&root) && path.is_file())
        .ok_or("Owner workflow unavailable")?;
    let bytes = read_workflow(&path)?;
    parse(&bytes, grant)
}

fn read_workflow(path: &Path) -> Result<Vec<u8>, String> {
    let mut options = OpenOptions::new();
    options.read(true);
    #[cfg(unix)]
    {
        use std::os::unix::fs::OpenOptionsExt;
        options.custom_flags(libc::O_NONBLOCK);
    }
    let file = options
        .open(path)
        .map_err(|_| "Owner workflow unavailable")?;
    if !file.metadata().is_ok_and(|metadata| metadata.is_file()) {
        return Err("Owner workflow unavailable".into());
    }
    let mut bytes = Vec::new();
    file.take((MAX_WORKFLOW_BYTES + 1) as u64)
        .read_to_end(&mut bytes)
        .map_err(|_| "Owner workflow unavailable")?;
    if bytes.len() > MAX_WORKFLOW_BYTES {
        return Err("Owner workflow exceeds the size limit".into());
    }
    Ok(bytes)
}

fn parse(bytes: &[u8], grant: &AutomationGrant) -> Result<RegisteredPlan, String> {
    if format!("{:x}", Sha256::digest(bytes)) != grant.workflow_version {
        return Err("Owner workflow version changed".into());
    }
    let text = std::str::from_utf8(bytes).map_err(|_| "Owner workflow must be UTF-8")?;
    let blueprint = automation::parse_str(text).map_err(|_| "Invalid owner workflow")?;
    if blueprint.id != grant.workflow_id || !automation::validate(&blueprint).is_valid() {
        return Err("Invalid owner workflow".into());
    }
    let task = blueprint
        .find_node(&grant.node_id)
        .filter(|node| node.r#type == "task");
    let trigger = blueprint
        .nodes
        .iter()
        .find(|node| node.r#type == "manual_trigger");
    let (Some(task), Some(trigger), [edge]) = (task, trigger, blueprint.edges.as_slice()) else {
        return Err("Controller automation requires one manual trigger and one task".into());
    };
    if blueprint.nodes.len() != 2
        || task.parent.is_some()
        || trigger.parent.is_some()
        || edge.from != trigger.id
        || edge.to != task.id
    {
        return Err("Controller automation requires one manual trigger and one task".into());
    }
    let role = task
        .fields
        .get("agent")
        .and_then(|value| value.as_str())
        .and_then(|value| value.strip_prefix("role:"))
        .filter(|role| is_safe_path_component(role))
        .ok_or("Controller task requires a static registered role")?;
    if !task
        .fields
        .get("prompt")
        .and_then(|value| value.as_str())
        .is_some_and(|prompt| !prompt.contains("{{"))
    {
        return Err("Controller task requires an immutable prompt".into());
    }
    Ok(RegisteredPlan {
        role: role.to_owned(),
        blueprint,
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn exact_version_and_static_graph_are_required() {
        let bytes = b"---\nschema: 2\nid: fixed\nname: Fixture\nnodes:\n  - id: begin\n    type: manual_trigger\n  - id: work\n    type: task\n    fields:\n      agent: role:worker\n      prompt: Check synthetic data\nedges:\n  - from: begin\n    to: work\n---\n";
        let mut grant = AutomationGrant {
            workflow_id: "fixed".into(),
            workflow_version: format!("{:x}", Sha256::digest(bytes)),
            node_id: "work".into(),
            workspace: std::env::current_dir().unwrap(),
            registration: crate::agent_roster_proof::ExpectedCurrent {
                authority: uuid::Uuid::new_v4().to_string(),
                revision: 1,
                agent_id: uuid::Uuid::new_v4().to_string(),
                incarnation: 1,
            },
            active_lifecycle: None,
        };
        assert_eq!(parse(bytes, &grant).unwrap().role, "worker");
        let changed = std::str::from_utf8(bytes)
            .unwrap()
            .replace("Check synthetic data", "'{{begin.text}}'");
        assert!(parse(changed.as_bytes(), &grant).is_err());
        grant.workflow_version = format!("{:x}", Sha256::digest(changed.as_bytes()));
        assert!(parse(changed.as_bytes(), &grant).is_err());
        let with_shell = std::str::from_utf8(bytes)
            .unwrap()
            .replace("edges:", "  - id: other\n    type: shell\nedges:");
        grant.workflow_version = format!("{:x}", Sha256::digest(with_shell.as_bytes()));
        assert!(parse(with_shell.as_bytes(), &grant).is_err());
    }
}
