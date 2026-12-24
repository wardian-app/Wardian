pub(crate) mod admission;
pub(crate) mod claude_mod;
pub mod codex_composer;
pub(crate) mod codex_menu;
pub mod codex_shared;
pub mod headless_process;
pub mod live_surface;
pub mod native_broker;
pub mod native_session;
pub mod opencode_http;
pub mod pi_bridge;
pub(crate) mod registered_process;

#[cfg(test)]
pub use headless_process::run_headless_process_prompt;
pub use headless_process::{HeadlessProcessPromptRequest, HeadlessProcessPromptResult};
pub use live_surface::{
    submit_live_surface_prompt, LiveSurfacePromptRequest, LiveSurfacePromptResult,
};
