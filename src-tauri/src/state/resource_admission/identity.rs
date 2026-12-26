use std::path::Path;

use sha2::{Digest, Sha256};
use wardian_core::resource_admission::{AdmissionError, AdmissionRequest, Lane};

/// The exact existing dispatch identity, independent of the provider session
/// or temporary worker created when a reservation becomes available.
pub(crate) enum StartIdentity<'a> {
    Direct {
        interaction_id: &'a str,
        target_id: &'a str,
    },
    Workflow {
        blueprint_id: &'a str,
        run_id: &'a str,
        node: &'a str,
        loop_iteration: Option<u32>,
        phase: WorkflowPhase,
    },
}

#[derive(Debug, Clone, Copy)]
pub(crate) enum WorkflowPhase {
    Prompt,
    DecisionRepair,
}

impl StartIdentity<'_> {
    pub(crate) fn key(&self) -> String {
        match self {
            Self::Direct {
                interaction_id,
                target_id,
            } => format!(
                "direct:{}",
                digest(&[interaction_id.as_bytes(), target_id.as_bytes()])
            ),
            Self::Workflow {
                blueprint_id,
                run_id,
                node,
                loop_iteration,
                phase,
            } => {
                let iteration = loop_iteration.map(u32::to_be_bytes);
                format!(
                    "workflow:{}",
                    digest(&[
                        blueprint_id.as_bytes(),
                        run_id.as_bytes(),
                        node.as_bytes(),
                        iteration.as_ref().map_or(&[], |bytes| bytes.as_slice()),
                        match phase {
                            WorkflowPhase::Prompt => b"prompt",
                            WorkflowPhase::DecisionRepair => b"decision_repair",
                        },
                    ])
                )
            }
        }
    }

    /// Bind a request to an already authorized dispatch principal and the
    /// canonical project root. Use the managed worktree's source root when the
    /// registered binding has one. The ledger receives only an input digest.
    pub(crate) fn request(
        &self,
        agent_principal: Option<&str>,
        project_root: &Path,
        provider: &str,
        input: &[u8],
    ) -> Result<AdmissionRequest, AdmissionError> {
        let canonical_project = project_root.canonicalize()?;
        Ok(AdmissionRequest {
            key: self.key(),
            owner: agent_principal.map_or_else(|| "local_owner".into(), |id| format!("agent:{id}")),
            project: digest(&[canonical_project.as_os_str().as_encoded_bytes()]),
            provider: provider.to_ascii_lowercase(),
            input_digest: digest(&[input]),
            lane: match self {
                Self::Direct { .. } if agent_principal.is_none() => Lane::Interactive,
                _ => Lane::Background,
            },
        })
    }
}

fn digest(parts: &[&[u8]]) -> String {
    let mut hash = Sha256::new();
    for part in parts {
        hash.update((part.len() as u64).to_be_bytes());
        hash.update(part);
    }
    format!("{:x}", hash.finalize())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn workflow_identity_survives_worker_changes_and_separates_decision_phases() {
        let project = tempfile::tempdir().unwrap();
        let request = |blueprint_id, phase, loop_iteration| {
            StartIdentity::Workflow {
                blueprint_id,
                run_id: "run-1",
                node: "task",
                loop_iteration,
                phase,
            }
            .request(Some("agent-1"), project.path(), "CoDeX", b"synthetic")
            .unwrap()
        };
        let original = request("blueprint-a", WorkflowPhase::Prompt, Some(0));
        let repair = request("blueprint-a", WorkflowPhase::DecisionRepair, Some(0));
        let next = request("blueprint-a", WorkflowPhase::Prompt, Some(1));
        assert_eq!(
            original,
            request("blueprint-a", WorkflowPhase::Prompt, Some(0))
        );
        assert_ne!(
            original.key,
            request("blueprint-b", WorkflowPhase::Prompt, Some(0)).key
        );
        assert_ne!(
            original.key,
            request("blueprint-a", WorkflowPhase::Prompt, None).key
        );
        assert_ne!(original.key, repair.key);
        assert_ne!(original.key, next.key);
        assert_eq!(original.owner, repair.owner);
        assert_eq!(original.project, next.project);
        assert_eq!(original.provider, "codex");
        assert_eq!(original.lane, Lane::Background);
    }
}
