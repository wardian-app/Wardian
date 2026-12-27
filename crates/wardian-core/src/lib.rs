pub mod agent_lifecycle_intent;
pub mod agent_messaging;
pub mod agent_replacement;
pub mod agent_roster_proof;
pub mod agent_spawn;
pub mod archive_vacancy;
pub mod artifacts;
mod atomic_file;
pub mod automation;
mod automation_approval_lock;
pub mod automation_execution_lock;
pub use automation_approval_lock::{acquire_run_driver_guard, RunDriverGuard};
pub mod automation_migration;
pub mod browser;
pub mod causality;
pub mod chat_presentation;
pub mod classes;
pub mod claude_mod;
pub mod control;
pub mod controllers;
pub mod conversation_event_sources;
pub mod conversation_lease;
pub mod conversations;
pub mod db;
pub mod durability;
pub mod engine;
pub mod files;
pub mod identity;
pub mod library;
pub mod limits;
pub mod listeners;
pub mod memory;
pub mod models;
pub mod native_transport;
pub mod paths;
pub mod provider_instructions;
pub mod queue;
pub mod registry_reconciliation;
pub mod resource_admission;
pub mod schedule;
pub mod session_close;
pub mod telemetry;
pub mod temporary_workers;
pub mod topology;
pub mod workbench;

#[cfg(test)]
mod tests {
    use once_cell::sync::Lazy;
    use std::sync::{Mutex, MutexGuard};

    static ENV_LOCK: Lazy<Mutex<()>> = Lazy::new(|| Mutex::new(()));

    pub fn env_lock() -> MutexGuard<'static, ()> {
        ENV_LOCK
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner())
    }
}
