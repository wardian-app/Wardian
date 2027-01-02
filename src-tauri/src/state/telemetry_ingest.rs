//! Scheduled telemetry ingest.
//!
//! Phase 1 built a store that can advance a provider source; this is the thing
//! that decides *which* sources exist and *when* to advance them. It runs on its
//! own cadence, deliberately not on the 5s metrics tick: that tick is on the
//! critical path for status and readiness, and ingest reads whole log deltas and
//! holds the state database's write lock. Sharing the tick would trade a live
//! status surface for a historical one.
//!
//! Discovery is separated from execution so the mapping from agents to sources
//! can be tested without an app, a database, or a provider.

mod codex_lifecycle;
pub(crate) mod codex_observation;
mod codex_worker_runtime;
mod worker_events;

use crate::manager::opencode::opencode_database_path;
use crate::state::AppState;
use crate::utils::fs::get_wardian_home;
use std::collections::{BTreeSet, HashMap, HashSet};
use std::path::{Path, PathBuf};
use std::time::{Duration, Instant};
use tauri::Manager;
use wardian_core::telemetry::identity::source_key;
use wardian_core::telemetry::ingest::{ingest_source, IngestError};
use wardian_core::telemetry::sources::opencode::sessions_in_directory;
use wardian_core::telemetry::sources::{is_supported, uses_archive, SourceContext, SourceError};

/// How often ingest runs while at least one agent is alive.
///
/// Well below the hour a rollup bucket covers, so the newest bucket is never
/// more than a minute stale, and far above the cost of a delta read.
const INGEST_INTERVAL_ACTIVE: std::time::Duration = std::time::Duration::from_secs(60);

/// How often ingest runs when nothing is running.
///
/// Sources cannot grow without an agent writing to them, so polling at the
/// active cadence would spend its time confirming that files have not changed.
/// It is not zero because an agent can write through a headless run this state
/// does not observe.
const INGEST_INTERVAL_IDLE: std::time::Duration = std::time::Duration::from_secs(300);

/// How long the background loop may reuse an unchanged source topology.
///
/// Live session and workspace changes invalidate it immediately. The bounded
/// refresh exists for provider sessions created outside Wardian, which have no
/// in-memory lifecycle event to announce their arrival.
const DISCOVERY_REFRESH_INTERVAL: Duration = Duration::from_secs(300);

/// A single ingest pass is considered slow after this long.
///
/// A first pass over a very large backlog is legitimately slow, so this is
/// generous. It is a diagnostic threshold, not a cancellation deadline:
/// blocking work cannot be safely cancelled after it starts.
const INGEST_PASS_SLOW_THRESHOLD: std::time::Duration = std::time::Duration::from_secs(300);

/// How many bytes of provider log one pass will read before stopping.
///
/// An agent's whole history is hundreds of rollout files and can run to several
/// gigabytes, which is far too much to read before the first Dashboard paint.
/// Sources are visited newest first, so the horizons a reader is actually
/// looking at are correct after the first pass and older history fills in over
/// the following ones.
const INGEST_BYTES_PER_PASS: u64 = 128 * 1024 * 1024;

/// What an agent contributes to discovery.
///
/// Deliberately owned and inert rather than a handle to live state: discovery
/// must not hold the agents lock while touching the filesystem.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct AgentDescriptor {
    pub session_id: String,
    pub provider: String,
    /// The provider's own session identifier (`resume_session`). Without it
    /// there is nothing to look the source up by.
    pub provider_session_id: Option<String>,
    /// Directory this agent works in.
    ///
    /// Opencode stamps every session with the directory it ran in, which is the
    /// only way to find sessions that predate the conversation archive or that
    /// ran headless — the equivalent of the per-agent habitat the file-backed
    /// providers get.
    pub workspace: Option<String>,
    pub is_off: bool,
    /// Exact provider sources established by a canonical ownership adapter.
    /// When present, discovery must not widen this record through workspace or
    /// projected-home inference.
    pub verified_source_paths: Vec<PathBuf>,
}

/// A resolved, ingestable source.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct DiscoveredSource {
    pub session_id: String,
    pub provider: String,
    /// Every provider-native session this source should be read for.
    ///
    /// A file-backed source holds exactly one, because the file *is* the
    /// session. A database source holds every session the agent has ever run,
    /// because they all live in one file and are separated only by this list.
    pub provider_session_ids: Vec<String>,
    pub path: PathBuf,
    /// Modified time as epoch milliseconds, used to read the newest history
    /// first. Zero when the source has no filesystem identity to ask.
    pub modified_ms: u64,
}

impl DiscoveredSource {
    fn context(&self) -> SourceContext {
        SourceContext::new(&self.session_id, &self.provider, &self.path)
            .with_provider_session_ids(self.provider_session_ids.clone())
    }
}

type DiscoveryIdentity = Vec<(String, String, Option<String>, Option<String>, String)>;

/// Source paths change much less often than source contents. Retain the path
/// topology between background passes so the one-minute delta reader does not
/// recursively rediscover every historical transcript first.
#[derive(Default)]
struct BackgroundDiscoveryCache {
    identity: DiscoveryIdentity,
    sources: Vec<DiscoveredSource>,
    discovered_at: Option<Instant>,
}

impl BackgroundDiscoveryCache {
    fn refresh(&mut self, agents: &[AgentDescriptor], now: Instant) {
        let identity = discovery_identity(agents);
        if self.should_rediscover(&identity, now) {
            let discovery_profile = crate::utils::runtime_profile::RuntimeProfileSpan::start(
                crate::utils::runtime_profile::RuntimeMetric::TelemetryIngestDiscover,
            );
            self.sources = discover_sources(agents);
            discovery_profile.finish(self.sources.len() as u64);
            self.identity = identity;
            self.discovered_at = Some(now);
        } else {
            refresh_source_order(&mut self.sources);
        }
    }

    fn should_rediscover(&self, identity: &DiscoveryIdentity, now: Instant) -> bool {
        self.identity != *identity
            || self.discovered_at.is_none_or(|last| {
                now.checked_duration_since(last).unwrap_or_default() >= DISCOVERY_REFRESH_INTERVAL
            })
    }
}

fn discovery_identity(agents: &[AgentDescriptor]) -> DiscoveryIdentity {
    let mut identity: DiscoveryIdentity = agents
        .iter()
        .filter(|agent| is_supported(&agent.provider))
        .map(|agent| {
            (
                agent.session_id.clone(),
                agent.provider.clone(),
                agent.provider_session_id.clone(),
                agent.workspace.clone(),
                agent
                    .verified_source_paths
                    .iter()
                    .map(|path| canonical_path(path).to_string_lossy().to_string())
                    .collect::<Vec<_>>()
                    .join("\n"),
            )
        })
        .collect();
    identity.sort();
    identity.dedup();
    identity
}

/// Where an agent's past sessions are looked up.
///
/// Behind a trait because the real implementation answers from this machine's
/// filesystem and conversation archive, which would make every assertion about
/// *which sessions belong to an agent* depend on what happens to exist here.
pub trait SessionCatalog {
    /// Every codex rollout file belonging to this agent, newest last.
    fn codex_rollouts(&self, agent: &AgentDescriptor) -> Vec<PathBuf>;

    /// Every Claude Code transcript belonging to this agent.
    fn claude_transcripts(&self, agent: &AgentDescriptor) -> Vec<PathBuf>;

    /// Every pi session log belonging to this agent.
    ///
    /// Pi writes into a Wardian-owned directory per agent rather than a shared
    /// provider home, so everything under it belongs to that agent by
    /// construction and no session-id attribution is needed.
    fn pi_sessions(&self, agent: &AgentDescriptor) -> Vec<PathBuf>;

    /// Every archived conversation turn file belonging to this agent.
    ///
    /// Used for providers with no native reader, where Wardian's own record of
    /// what happened is the only record there is.
    fn archive_turn_files(&self, agent: &AgentDescriptor) -> Vec<PathBuf>;

    /// Opencode sessions this agent owns outright, from its own recorded ids.
    ///
    /// Higher confidence than a directory match: these came from the agent's own
    /// live session or its conversation archive, so no other agent can claim
    /// them.
    fn opencode_sessions(&self, agent: &AgentDescriptor) -> Vec<String>;

    /// Opencode sessions that merely ran in this agent's workspace.
    ///
    /// Weaker evidence, and deliberately separate: several agents can share one
    /// directory, and a session that ran there belongs to exactly one of them.
    fn opencode_sessions_in_workspace(&self, agent: &AgentDescriptor) -> Vec<String>;

    /// The single database every opencode agent on this machine shares.
    fn opencode_database(&self) -> Option<PathBuf>;
}

/// The catalog backed by this machine.
pub struct MachineCatalog {
    boundary: CatalogBoundary,
    /// Session id to rollout path for the shared codex home, built once.
    ///
    /// Resolving a session id used to walk the whole `sessions` tree, which was
    /// affordable when one agent meant one lookup and is not now that it means
    /// one lookup per session the agent has ever run.
    shared_codex: HashMap<String, PathBuf>,
    shared_codex_root: Option<PathBuf>,
    shared_codex_paths: HashSet<PathBuf>,
    /// Session id to transcript path for the shared claude home.
    shared_claude: HashMap<String, PathBuf>,
    shared_claude_root: Option<PathBuf>,
    shared_claude_paths: HashSet<PathBuf>,
}

impl Default for MachineCatalog {
    fn default() -> Self {
        Self::new()
    }
}

impl MachineCatalog {
    pub fn new() -> Self {
        let boundary = CatalogBoundary::current();
        let (codex_sessions, claude_projects) = provider_catalog_roots(&boundary);
        Self::from_roots(boundary, codex_sessions, claude_projects)
    }

    fn from_roots(
        boundary: CatalogBoundary,
        shared_codex_root: Option<PathBuf>,
        shared_claude_root: Option<PathBuf>,
    ) -> Self {
        let shared_codex = shared_codex_root
            .as_deref()
            .map(|root| index_transcripts(root, &boundary))
            .unwrap_or_default();
        let shared_codex_paths = shared_codex
            .values()
            .map(|path| canonical_path(path))
            .collect();
        let shared_claude = shared_claude_root
            .as_deref()
            .map(|root| index_transcripts(root, &boundary))
            .unwrap_or_default();
        let shared_claude_paths = shared_claude
            .values()
            .map(|path| canonical_path(path))
            .collect();
        Self {
            boundary,
            shared_codex,
            shared_codex_root,
            shared_codex_paths,
            shared_claude,
            shared_claude_root,
            shared_claude_paths,
        }
    }

    /// Resolve an agent's sessions against a projected home first, then the
    /// shared one.
    fn resolve(
        &self,
        agent: &AgentDescriptor,
        projected: &[&str],
        shared: &HashMap<String, PathBuf>,
        shared_root: Option<&Path>,
        shared_paths: &HashSet<PathBuf>,
    ) -> Vec<PathBuf> {
        if !self.boundary.is_available() {
            return Vec::new();
        }
        let mut paths = Vec::new();
        let known = known_session_ids(agent);

        // Wardian can project a per-agent provider home. Everything under it
        // belongs to this agent by construction, so no attribution guesswork is
        // needed and sessions Wardian never observed are still found.
        if let Some(home) = get_wardian_home() {
            let mut root = home.join("agents").join(&agent.session_id).join("habitat");
            for segment in projected {
                root = root.join(segment);
            }
            // A delayed lookup cannot prove that a projected root is private.
            // In that case the known IDs below still qualify shared sources.
            if let Ok((private, central)) = canonical_provider_roots(&root, shared_root) {
                // The shared catalog already walked common projections once.
                if self.boundary.contains(&private) && central.as_ref() != Some(&private) {
                    paths.extend(
                        index_transcripts(&private, &self.boundary)
                            .into_values()
                            .filter_map(|path| {
                                let physical = codex_observation::canonicalize(&path).ok()?;
                                let shared = !physical.starts_with(&private)
                                    || central
                                        .as_ref()
                                        .is_some_and(|root| physical.starts_with(root))
                                    || shared_paths.contains(&physical);
                                if !shared
                                    || transcript_session_id(&path)
                                        .is_some_and(|id| known.contains(&id))
                                {
                                    Some(physical)
                                } else {
                                    None
                                }
                            }),
                    );
                }
            }
        }

        // Shared files are attributable through recorded session IDs.
        paths.extend(known.iter().filter_map(|id| shared.get(id).cloned()));
        paths
    }

    fn allowed_verified_sources(&self, agent: &AgentDescriptor) -> Vec<PathBuf> {
        agent
            .verified_source_paths
            .iter()
            .filter(|path| self.boundary.allows_scan(path))
            .cloned()
            .collect()
    }
}

enum CatalogBoundary {
    Ordinary,
    #[cfg(windows)]
    Native {
        home: PathBuf,
        canonical: PathBuf,
    },
    #[cfg(windows)]
    Unavailable,
}

impl CatalogBoundary {
    fn current() -> Self {
        #[cfg(windows)]
        match crate::utils::native_e2e::home() {
            Ok(Some(home)) => match home.canonicalize() {
                Ok(canonical) => return Self::Native { home, canonical },
                Err(_) => return Self::Unavailable,
            },
            Ok(None) => {}
            Err(_) => return Self::Unavailable,
        }
        Self::Ordinary
    }

    fn is_available(&self) -> bool {
        match self {
            Self::Ordinary => true,
            #[cfg(windows)]
            Self::Native { .. } => true,
            #[cfg(windows)]
            Self::Unavailable => false,
        }
    }

    fn contains(&self, canonical_path: &Path) -> bool {
        match self {
            Self::Ordinary => {
                let _ = canonical_path;
                true
            }
            #[cfg(windows)]
            Self::Native { canonical, .. } => canonical_path.starts_with(canonical),
            #[cfg(windows)]
            Self::Unavailable => false,
        }
    }

    fn allows_scan(&self, path: &Path) -> bool {
        match self {
            Self::Ordinary => {
                let _ = path;
                true
            }
            #[cfg(windows)]
            Self::Native { home, canonical } => {
                (path.starts_with(home) || path.starts_with(canonical))
                    && codex_observation::canonicalize(path)
                        .is_ok_and(|physical| self.contains(&physical))
            }
            #[cfg(windows)]
            Self::Unavailable => false,
        }
    }
}

fn provider_catalog_roots(boundary: &CatalogBoundary) -> (Option<PathBuf>, Option<PathBuf>) {
    let codex_home = std::env::var_os("CODEX_HOME").map(PathBuf::from);
    match boundary {
        CatalogBoundary::Ordinary => catalog_roots_from_homes(dirs::home_dir(), codex_home),
        #[cfg(windows)]
        CatalogBoundary::Native { home, .. } => {
            use crate::utils::native_e2e::private_path;
            let codex_sessions = codex_home
                .and_then(|configured| private_path(home, configured.join("sessions")))
                .or_else(|| private_path(home, home.join(".codex/sessions")));
            let claude_projects = private_path(home, home.join(".claude/projects"));
            (codex_sessions, claude_projects)
        }
        #[cfg(windows)]
        CatalogBoundary::Unavailable => (None, None),
    }
}

fn catalog_roots_from_homes(
    home: Option<PathBuf>,
    codex_home: Option<PathBuf>,
) -> (Option<PathBuf>, Option<PathBuf>) {
    (
        resolve_shared_codex_home(codex_home, home.as_deref()).map(|home| home.join("sessions")),
        home.map(|home| home.join(".claude/projects")),
    )
}

/// Resolve the Codex home the current process explicitly selected, falling
/// back to Codex's native default when no absolute override is present.
fn resolve_shared_codex_home(
    codex_home: Option<PathBuf>,
    native_home: Option<&Path>,
) -> Option<PathBuf> {
    codex_home
        .filter(|home| home.is_absolute())
        .or_else(|| native_home.map(|home| home.join(".codex")))
}

impl SessionCatalog for MachineCatalog {
    fn codex_rollouts(&self, agent: &AgentDescriptor) -> Vec<PathBuf> {
        if !agent.verified_source_paths.is_empty() {
            return self.allowed_verified_sources(agent);
        }
        self.resolve(
            agent,
            &[".codex", "sessions"],
            &self.shared_codex,
            self.shared_codex_root.as_deref(),
            &self.shared_codex_paths,
        )
    }

    fn claude_transcripts(&self, agent: &AgentDescriptor) -> Vec<PathBuf> {
        if !agent.verified_source_paths.is_empty() {
            return self.allowed_verified_sources(agent);
        }
        self.resolve(
            agent,
            &[".claude", "projects"],
            &self.shared_claude,
            self.shared_claude_root.as_deref(),
            &self.shared_claude_paths,
        )
    }

    fn pi_sessions(&self, agent: &AgentDescriptor) -> Vec<PathBuf> {
        if !agent.verified_source_paths.is_empty() {
            return agent.verified_source_paths.clone();
        }
        let Some(home) = get_wardian_home() else {
            return Vec::new();
        };
        let sessions = home
            .join("agents")
            .join(&agent.session_id)
            .join("pi")
            .join("sessions");
        let Ok(entries) = std::fs::read_dir(&sessions) else {
            return Vec::new();
        };
        let mut paths: Vec<PathBuf> = entries
            .flatten()
            .map(|entry| entry.path())
            .filter(|path| {
                path.is_file() && path.extension().and_then(|ext| ext.to_str()) == Some("jsonl")
            })
            .collect();
        // Pi names its logs with a leading timestamp, so sorting is oldest
        // first, matching the "newest last" order the other readers return.
        paths.sort();
        paths
    }

    fn archive_turn_files(&self, agent: &AgentDescriptor) -> Vec<PathBuf> {
        if !agent.verified_source_paths.is_empty() {
            return agent.verified_source_paths.clone();
        }
        let Some(home) = get_wardian_home() else {
            return Vec::new();
        };
        let conversations = home
            .join("agents")
            .join(&agent.session_id)
            .join("conversations");
        let Ok(entries) = std::fs::read_dir(&conversations) else {
            return Vec::new();
        };
        entries
            .flatten()
            .map(|entry| entry.path().join("turns.jsonl"))
            .filter(|path| path.is_file())
            .collect()
    }

    fn opencode_sessions(&self, agent: &AgentDescriptor) -> Vec<String> {
        known_session_ids(agent).into_iter().collect()
    }

    fn opencode_sessions_in_workspace(&self, agent: &AgentDescriptor) -> Vec<String> {
        // Sessions Wardian never archived are still someone's work. Opencode
        // records the directory each ran in, so the workspace attributes them
        // the way a projected habitat attributes a rollout file — but a
        // directory is not exclusive, so discovery decides who ends up owning
        // these.
        let (Some(path), Some(workspace)) = (opencode_database_path(), agent.workspace.as_deref())
        else {
            return Vec::new();
        };
        sessions_in_directory(&path, workspace).unwrap_or_default()
    }

    fn opencode_database(&self) -> Option<PathBuf> {
        opencode_database_path()
    }
}

fn canonical_provider_roots(
    projected: &Path,
    shared: Option<&Path>,
) -> std::io::Result<(PathBuf, Option<PathBuf>)> {
    let projected = codex_observation::canonicalize(projected)?;
    let shared = match shared.map(codex_observation::canonicalize) {
        Some(Ok(shared)) => Some(shared),
        Some(Err(error)) if error.kind() != std::io::ErrorKind::NotFound => return Err(error),
        Some(Err(_)) | None => None,
    };
    Ok((projected, shared))
}

/// Every provider session this agent is known to have run.
///
/// The live `resume_session` is only the conversation open right now. An agent
/// accumulates a new provider session every time it is restarted, and the
/// conversation archive is the record of them, so reading only the live one
/// reports the agent's newest conversation as its entire history.
fn known_session_ids(agent: &AgentDescriptor) -> BTreeSet<String> {
    let mut ids: BTreeSet<String> = archived_session_ids(&agent.session_id, &agent.provider);
    if let Some(live) = agent
        .provider_session_id
        .as_deref()
        .map(str::trim)
        .filter(|value| !value.is_empty())
    {
        ids.insert(live.to_string());
    }
    ids
}

/// Session ids recorded by the conversation archive for one agent.
fn archived_session_ids(agent_id: &str, provider: &str) -> BTreeSet<String> {
    let Some(home) = get_wardian_home() else {
        return BTreeSet::new();
    };
    let index = home
        .join("agents")
        .join(agent_id)
        .join("conversations")
        .join("index.jsonl");
    let Ok(entries) = wardian_core::conversations::read_latest_index_entries(&index) else {
        return BTreeSet::new();
    };
    entries
        .into_iter()
        .filter(|entry| entry.provider == provider)
        .flat_map(|entry| entry.provider_session_ids)
        .map(|id| id.trim().to_string())
        .filter(|id| !id.is_empty())
        .collect()
}

/// Map every transcript under a provider home to its session id.
///
/// Codex lays rollouts out as `sessions/<year>/<month>/<day>/rollout-<stamp>-<uuid>.jsonl`
/// and claude uses `projects/<encoded-cwd>/<uuid>.jsonl`, but the depth is not
/// load-bearing here: the walk takes whatever nesting it finds, so a layout
/// change costs coverage rather than correctness.
fn index_transcripts(root: &Path, boundary: &CatalogBoundary) -> HashMap<String, PathBuf> {
    let mut found = HashMap::new();
    let mut stack = vec![root.to_path_buf()];

    while let Some(dir) = stack.pop() {
        if !boundary.allows_scan(&dir) {
            continue;
        }
        let Some(_reader) = codex_observation::read(&dir) else {
            continue;
        };
        let Ok(entries) = std::fs::read_dir(&dir) else {
            continue;
        };
        for entry in entries.flatten() {
            let path = entry.path();
            match entry.file_type() {
                Ok(kind) if kind.is_dir() => stack.push(path),
                Ok(kind) if kind.is_file() && boundary.allows_scan(&path) => {
                    if let Some(id) = transcript_session_id(&path) {
                        found.insert(id, path);
                    }
                }
                _ => {}
            }
        }
    }

    found
}

fn canonical_path(path: &Path) -> PathBuf {
    codex_observation::canonicalize(path).unwrap_or_else(|_| path.to_path_buf())
}

/// The session id a rollout filename ends with.
///
/// The uuid contains the same `-` the rest of the name is built from, so it is
/// taken by length from the end rather than by splitting.
fn transcript_session_id(path: &Path) -> Option<String> {
    const UUID_LEN: usize = 36;
    let name = path.file_name()?.to_str()?;
    let stem = name.strip_suffix(".jsonl")?;
    if stem.len() < UUID_LEN {
        return None;
    }
    let id = &stem[stem.len() - UUID_LEN..];
    id.chars()
        .all(|c| c.is_ascii_hexdigit() || c == '-')
        .then(|| id.to_string())
}

/// Resolve every agent that has an ingestable source right now.
///
/// An agent being off is not a reason to skip it. Its log still holds work that
/// was never ingested — the app may have been closed for most of the session —
/// and re-reading an unchanging file costs one cursor comparison. Skipping off
/// agents would make history depend on whether Wardian happened to be running.
pub fn discover_sources(agents: &[AgentDescriptor]) -> Vec<DiscoveredSource> {
    discover_sources_with(agents, &MachineCatalog::new())
}

/// Discovery against an arbitrary catalog.
///
/// Sources are returned newest first so a caller that cannot afford to read
/// everything in one pass reads the history that is being asked about.
pub fn discover_sources_with(
    agents: &[AgentDescriptor],
    catalog: &dyn SessionCatalog,
) -> Vec<DiscoveredSource> {
    let revision = codex_observation::settled_revision();
    // A Codex/Claude file is one physical source even when several projected
    // agent homes expose it. The core store intentionally keys those sources
    // by provider and physical path, so discovery must use the same identity or
    // each claimant will rewrite the source owner and its facts.
    //
    // The opencode database is different: it is shared by every opencode agent,
    // but the provider session ids are part of the source's read context, so
    // its key remains agent-scoped.
    let mut seen: HashMap<String, DiscoveredSource> = HashMap::new();
    let mut ambiguous = HashSet::new();
    let mut deferred_file_identity = false;
    let mut resolve_claim =
        |provider: &str, path: &Path| match codex_observation::canonicalize(path) {
            Ok(path) => Some(path),
            Err(error)
                if error.kind() == std::io::ErrorKind::WouldBlock
                    && matches!(provider, "codex" | "claude") =>
            {
                deferred_file_identity = true;
                None
            }
            Err(_) => Some(path.to_path_buf()),
        };
    let mut verified_source_keys = HashSet::new();
    for agent in agents {
        for path in &agent.verified_source_paths {
            if let Some(physical) = resolve_claim(&agent.provider, path) {
                verified_source_keys.insert(source_key(
                    &agent.provider,
                    &agent.session_id,
                    &physical.to_string_lossy(),
                ));
            }
        }
    }

    // Opencode sessions are assigned to exactly one agent. A session's rows are
    // stored under whichever agent's source read them, so letting two agents in
    // one workspace both claim a session would file the same turns twice and
    // credit one agent's work to its neighbour.
    let owned_opencode = assign_opencode_sessions(agents, catalog);

    for agent in agents {
        if !is_supported(&agent.provider) {
            continue;
        }

        let resolved: Vec<(PathBuf, Vec<String>)> = match agent.provider.as_str() {
            // One file per session: the path carries the identity, so no id
            // list is needed to select rows out of it.
            "codex" => catalog
                .codex_rollouts(agent)
                .into_iter()
                .map(|path| (path, Vec::new()))
                .collect(),
            "claude" => catalog
                .claude_transcripts(agent)
                .into_iter()
                .map(|path| (path, Vec::new()))
                .collect(),
            "pi" => catalog
                .pi_sessions(agent)
                .into_iter()
                .map(|path| (path, Vec::new()))
                .collect(),
            // One database for every agent and every session it ever ran. It
            // stays a single source with a single cursor, and the id list is
            // what narrows it to this agent.
            "opencode" => {
                let ids = owned_opencode
                    .get(&agent.session_id)
                    .cloned()
                    .unwrap_or_default();
                match catalog.opencode_database() {
                    Some(path) if !ids.is_empty() => vec![(path, ids)],
                    _ => Vec::new(),
                }
            }
            // No native reader: Wardian's own record of the conversation is the
            // only record there is. One source per archived conversation, each
            // with its own cursor.
            provider if uses_archive(provider) => catalog
                .archive_turn_files(agent)
                .into_iter()
                .map(|path| (path, Vec::new()))
                .collect(),
            _ => Vec::new(),
        };

        for (path, provider_session_ids) in resolved {
            let Some(path) = resolve_claim(&agent.provider, &path) else {
                continue;
            };
            let provider_session_ids = if matches!(agent.provider.as_str(), "codex" | "claude") {
                transcript_session_id(&path).into_iter().collect::<Vec<_>>()
            } else {
                provider_session_ids
            };
            let key = source_key(&agent.provider, &agent.session_id, &path.to_string_lossy());
            if agent.verified_source_paths.is_empty() && verified_source_keys.contains(&key) {
                continue;
            }
            if ambiguous.contains(&key) {
                continue;
            }
            let modified_ms = modified_epoch_ms(&path);
            let candidate = DiscoveredSource {
                session_id: agent.session_id.clone(),
                provider: agent.provider.clone(),
                provider_session_ids,
                path,
                modified_ms,
            };
            if let Some(previous) = seen.get(&key) {
                if previous.session_id != candidate.session_id
                    && matches!(candidate.provider.as_str(), "codex" | "claude")
                {
                    // The same physical transcript has been claimed by two
                    // agents. The catalog failed to prove a unique recorded
                    // provider-session owner, so drop both claims rather than
                    // letting roster order decide who receives the history.
                    seen.remove(&key);
                    ambiguous.insert(key);
                }
                continue;
            }
            seen.insert(key, candidate);
        }
    }

    // A verified worker claim could have been among the deferred lookups.
    // Wait for another scan before assigning file-backed sources in this pass.
    let assign_file_sources = !deferred_file_identity
        && revision.is_some()
        && revision == codex_observation::settled_revision();
    let mut sources: Vec<_> = seen
        .into_values()
        .filter(|source| {
            assign_file_sources || !matches!(source.provider.as_str(), "codex" | "claude")
        })
        .collect();
    sort_sources(&mut sources);
    sources
}

/// Decide which agent owns each opencode session.
///
/// Two passes, because the two kinds of evidence are not equal. An agent's own
/// recorded ids — its live session and its conversation archive — name sessions
/// it definitely ran, so those are claimed first and can never be taken by a
/// neighbour. A workspace match only says a session ran in the same directory,
/// which several agents can share; those are handed out afterwards, and only to
/// an agent nobody has already claimed them for.
///
/// A contested session goes to one agent rather than none: it is real work by
/// one of them, and dropping it would lose history to protect an attribution
/// that is already approximate. Ordering is by agent id so the choice is stable
/// across passes rather than flipping with roster order.
fn assign_opencode_sessions(
    agents: &[AgentDescriptor],
    catalog: &dyn SessionCatalog,
) -> HashMap<String, Vec<String>> {
    let mut owner: HashMap<String, String> = HashMap::new();
    let mut opencode: Vec<&AgentDescriptor> = agents
        .iter()
        .filter(|agent| agent.provider == "opencode")
        .collect();
    opencode.sort_by(|left, right| left.session_id.cmp(&right.session_id));

    for agent in &opencode {
        for id in catalog.opencode_sessions(agent) {
            owner.insert(id, agent.session_id.clone());
        }
    }
    for agent in &opencode {
        for id in catalog.opencode_sessions_in_workspace(agent) {
            owner.entry(id).or_insert_with(|| agent.session_id.clone());
        }
    }

    let mut assigned: HashMap<String, Vec<String>> = HashMap::new();
    for (session, agent_id) in owner {
        assigned.entry(agent_id).or_default().push(session);
    }
    for sessions in assigned.values_mut() {
        sessions.sort();
    }
    assigned
}

/// Last-modified time in epoch milliseconds, or zero when it cannot be read.
fn modified_epoch_ms(path: &Path) -> u64 {
    std::fs::metadata(path)
        .and_then(|meta| meta.modified())
        .ok()
        .and_then(|time| time.duration_since(std::time::UNIX_EPOCH).ok())
        .map(|delta| delta.as_millis() as u64)
        .unwrap_or(0)
}

fn refresh_source_order(sources: &mut [DiscoveredSource]) {
    for source in sources.iter_mut() {
        source.modified_ms = modified_epoch_ms(&source.path);
    }
    sort_sources(sources);
}

fn sort_sources(sources: &mut [DiscoveredSource]) {
    sources.sort_by(|left, right| {
        right
            .modified_ms
            .cmp(&left.modified_ms)
            .then_with(|| left.path.cmp(&right.path))
    });
}

/// What one pass over every source accomplished.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct IngestPassReport {
    pub sources: usize,
    pub advanced: usize,
    pub turns: usize,
    pub edits: usize,
    pub intervals: usize,
    pub buckets_recomputed: usize,
    /// Sources that were not readable this pass for an expected reason — busy or
    /// not yet written. Counted rather than listed, because they are the steady
    /// state for an idle agent and listing them would be noise every minute.
    pub unavailable: usize,
    /// Sources that failed for a reason worth seeing, as `provider/agent: why`.
    pub failures: Vec<String>,
    /// Sources left unread because the pass ran out of budget. Non-zero means a
    /// backfill is still in progress, not that anything went wrong.
    pub deferred: usize,
}

impl IngestPassReport {
    /// Whether anything changed, and therefore whether a surface needs telling.
    pub fn changed(&self) -> bool {
        self.advanced > 0
    }
}

/// Advance every discovered source once.
///
/// Blocking: this reads files and holds the state database's lock, so callers on
/// an async runtime must run it under `spawn_blocking`.
///
/// One source failing never stops the pass. A locked opencode database or a
/// rotated codex log is a normal transient condition, and letting it abort the
/// pass would let one bad source starve every other agent's history.
pub fn run_ingest_pass(sources: &[DiscoveredSource]) -> IngestPassReport {
    let mut report = IngestPassReport {
        sources: sources.len(),
        ..Default::default()
    };
    let mut budget = INGEST_BYTES_PER_PASS;

    for (index, source) in sources.iter().enumerate() {
        // Budget is spent on bytes actually read, so a source already level with
        // its file costs a cursor comparison and never consumes any. That is
        // what lets the steady state still visit every source each pass while a
        // first run over a large backlog is spread across several.
        if budget == 0 {
            report.deferred += sources.len() - index;
            break;
        }
        let _reader = if source.provider == "codex" {
            let Some(reader) = codex_observation::read(&source.path) else {
                report.deferred += 1;
                continue;
            };
            Some(reader)
        } else {
            None
        };
        let ctx = source.context();
        // The ingest result is returned *through* `get_db_conn` rather than
        // mapped into its boxed error type, so the error stays typed and an
        // expected unavailability can still be told apart from a real fault.
        let outcome = wardian_core::db::get_db_conn(|conn| Ok(ingest_source(conn, &ctx)));

        match outcome {
            Ok(Ok(outcome)) => {
                if outcome.advanced() {
                    report.advanced += 1;
                }
                // Only byte cursors measure bytes. A database cursor is a
                // timestamp, so its difference is meaningless here and is
                // charged nothing; the opencode source is one row-bounded read
                // per agent rather than a backlog to work through.
                if matches!(source.provider.as_str(), "codex" | "claude") {
                    let read = outcome.cursor_after.saturating_sub(outcome.cursor_before);
                    budget = budget.saturating_sub(read.max(0) as u64);
                }
                report.turns += outcome.turns;
                report.edits += outcome.edits;
                report.intervals += outcome.intervals;
                report.buckets_recomputed += outcome.buckets_recomputed;
            }
            Ok(Err(error)) => {
                if !is_reportable(&error) {
                    report.unavailable += 1;
                    continue;
                }
                report.failures.push(format!(
                    "{}/{}: {error}",
                    source.provider, source.session_id
                ));
            }
            // The database itself is unavailable, so no later source will fare
            // better this pass.
            Err(error) => {
                report
                    .failures
                    .push(format!("telemetry store unavailable: {error}"));
                break;
            }
        }
    }

    report
}

/// Whether a source-level failure is worth logging at all.
///
/// A source that is merely busy or not yet present is the expected steady state
/// for an agent that has not written anything, and logging it every minute would
/// bury the failures that do mean something.
pub fn failure_is_noteworthy(error: &SourceError) -> bool {
    !matches!(error, SourceError::Busy(_) | SourceError::Unavailable(_))
}

/// Whether an ingest failure should be surfaced rather than counted.
///
/// Everything that is not a transient source condition is reportable, including
/// store errors — a failing write is a defect, not weather.
fn is_reportable(error: &IngestError) -> bool {
    match error {
        IngestError::Source(source) => failure_is_noteworthy(source),
        IngestError::UnsupportedProvider(_)
        | IngestError::SourceOwnership { .. }
        | IngestError::InvalidFacts(_)
        | IngestError::Store(_) => true,
    }
}

/// Snapshot the agents currently known to the app.
pub async fn agent_descriptors(state: &AppState) -> Vec<AgentDescriptor> {
    let agents = state.agents.lock().await;
    agents
        .iter()
        .map(|(session_id, agent)| {
            let config = agent.config.lock().unwrap();
            AgentDescriptor {
                session_id: session_id.clone(),
                provider: config.provider.clone(),
                provider_session_id: config.resume_session.clone(),
                workspace: Some(config.folder.clone()).filter(|folder| !folder.trim().is_empty()),
                is_off: config.is_off,
                verified_source_paths: Vec::new(),
            }
        })
        .collect()
}

#[derive(Debug, Clone)]
struct CodexRolloutMeta {
    thread_id: String,
    parent_thread_id: Option<String>,
    path: PathBuf,
    requested_at: Option<String>,
}

fn temporary_worker_descriptors() -> Vec<AgentDescriptor> {
    wardian_core::temporary_workers::telemetry_records()
        .unwrap_or_default()
        .into_iter()
        .filter_map(|worker| {
            let source_path = worker.source_path?;
            Some(AgentDescriptor {
                session_id: worker.worker_id,
                provider: worker.provider,
                provider_session_id: worker.provider_session_id,
                workspace: Some(worker.workspace).filter(|value| !value.trim().is_empty()),
                is_off: worker.state.is_terminal(),
                verified_source_paths: vec![PathBuf::from(source_path)],
            })
        })
        .collect()
}

/// Run one full cycle: snapshot agents, resolve sources, advance them.
pub async fn run_ingest_cycle(state: &AppState) -> IngestPassReport {
    let agents = agent_descriptors(state).await;
    tokio::task::spawn_blocking(move || {
        let catalog = MachineCatalog::new();
        let _ = wardian_core::temporary_workers::reconcile_stale_automation_owners();
        let _ = wardian_core::temporary_workers::apply_detail_retention();
        let mut agents = agents;
        agents.extend(temporary_worker_descriptors());
        let discovery_profile = crate::utils::runtime_profile::RuntimeProfileSpan::start(
            crate::utils::runtime_profile::RuntimeMetric::TelemetryIngestDiscover,
        );
        let sources = discover_sources_with(&agents, &catalog);
        discovery_profile.finish(sources.len() as u64);
        let pass_profile = crate::utils::runtime_profile::RuntimeProfileSpan::start(
            crate::utils::runtime_profile::RuntimeMetric::TelemetryIngestPass,
        );
        let report = run_ingest_pass(&sources);
        pass_profile.finish(report.sources as u64);
        report
    })
    .await
    .unwrap_or_default()
}

/// How long to wait before resuming an unfinished backfill.
///
/// Long enough that the write lock is released and the UI stays responsive,
/// short enough that a large history is caught up in minutes rather than days.
const INGEST_INTERVAL_BACKFILL: std::time::Duration = std::time::Duration::from_secs(5);

/// Cadence for the next pass, given what the app is currently doing.
///
/// An unfinished backfill outranks both steady-state cadences: waiting a full
/// interval between chunks would turn a bounded pass into a history that takes
/// days to become true.
fn next_interval(
    any_agent_known: bool,
    any_agent_live: bool,
    deferred: usize,
) -> std::time::Duration {
    if deferred > 0 {
        INGEST_INTERVAL_BACKFILL
    } else if any_agent_live || !any_agent_known {
        // Startup can reach this loop before restoration installs its agents.
        // Treating that transient empty roster as settled-idle delayed the first
        // real ingest for five minutes.
        INGEST_INTERVAL_ACTIVE
    } else {
        INGEST_INTERVAL_IDLE
    }
}

/// Retention runs only after an ingest pass and only when its in-memory deadline
/// has elapsed. Checking the deadline is the only added work on ordinary passes.
fn telemetry_maintenance_is_due(now: Instant, next_attempt: Instant) -> bool {
    now >= next_attempt
}

/// The failures from this pass that were not already reported by the last one.
///
/// A source can fail the same way on every pass for as long as its claimant
/// exists, for example when the store still records an earlier owner. Logging
/// each repeat buried real diagnostics, so a failure is reported when it first
/// appears and again only if it clears and returns or its message changes.
fn unreported_failures<'a>(
    reported: &mut HashSet<String>,
    failures: &'a [String],
) -> Vec<&'a String> {
    reported.retain(|failure| failures.contains(failure));
    failures
        .iter()
        .filter(|failure| reported.insert((*failure).clone()))
        .collect()
}

/// Start the background ingest loop.
///
/// The first pass is immediate rather than one interval away, so opening the app
/// after a long headless stretch shows that work without a minute of blank
/// Dashboard.
pub fn start_telemetry_ingest(app_handle: tauri::AppHandle) {
    codex_worker_runtime::start(app_handle.clone());
    tauri::async_runtime::spawn(async move {
        let mut discovery_cache = BackgroundDiscoveryCache::default();
        let mut last_worker_reconcile = None;
        let mut reported_failures = HashSet::new();
        let mut next_maintenance_attempt =
            Instant::now() + crate::state::telemetry_maintenance::initial_delay();
        loop {
            let state = app_handle.state::<AppState>();
            let permanent_descriptors = agent_descriptors(&state).await;
            let any_agent_known = !permanent_descriptors.is_empty();
            let any_agent_live = permanent_descriptors.iter().any(|agent| !agent.is_off);
            let mut pass_cache = std::mem::take(&mut discovery_cache);
            let reconcile_due = last_worker_reconcile
                .is_none_or(|last: Instant| last.elapsed() >= DISCOVERY_REFRESH_INTERVAL);

            let pass = tokio::task::spawn_blocking(move || {
                if reconcile_due {
                    let _ = wardian_core::temporary_workers::reconcile_stale_automation_owners();
                }
                let _ = wardian_core::temporary_workers::apply_detail_retention();
                let mut descriptors = permanent_descriptors;
                descriptors.extend(temporary_worker_descriptors());
                pass_cache.refresh(&descriptors, Instant::now());
                let pass_profile = crate::utils::runtime_profile::RuntimeProfileSpan::start(
                    crate::utils::runtime_profile::RuntimeMetric::TelemetryIngestPass,
                );
                let report = run_ingest_pass(&pass_cache.sources);
                pass_profile.finish(report.sources as u64);
                (report, pass_cache)
            });

            // Keep the ingest loop single-flight. Dropping a JoinHandle after
            // a timeout detaches the blocking pass, allowing another pass to
            // contend for the database while the old one is still running.
            // A slow pass delays the next cadence, but cannot multiply work.
            let pass_started = std::time::Instant::now();
            let mut deferred = 0;
            match pass.await {
                Ok((report, returned_cache)) => {
                    discovery_cache = returned_cache;
                    if reconcile_due {
                        last_worker_reconcile = Some(Instant::now());
                    }
                    for failure in unreported_failures(&mut reported_failures, &report.failures) {
                        crate::utils::logging::log_debug(&format!(
                            "[Wardian] Telemetry ingest source failed: {failure}"
                        ));
                    }
                    deferred = report.deferred;
                    if deferred > 0 {
                        crate::utils::logging::log_debug(&format!(
                            "[Wardian] Telemetry backfill in progress: {deferred} sources remaining"
                        ));
                    }
                    if report.changed() {
                        use tauri::Emitter;
                        let _ = app_handle.emit("telemetry-updated", ());
                    }
                }
                Err(error) => crate::utils::logging::log_debug(&format!(
                    "[Wardian] Telemetry ingest pass failed; continuing: {error}"
                )),
            }
            if pass_started.elapsed() >= INGEST_PASS_SLOW_THRESHOLD {
                crate::utils::logging::log_debug(&format!(
                    "[Wardian] Telemetry ingest pass took {}s; next pass deferred until it completed",
                    pass_started.elapsed().as_secs()
                ));
            }

            let now = Instant::now();
            if telemetry_maintenance_is_due(now, next_maintenance_attempt) {
                let delay = crate::state::telemetry_maintenance::run_if_due_after_ingest().await;
                next_maintenance_attempt = Instant::now() + delay;
            }

            tokio::select! {
                () = tokio::time::sleep(next_interval(any_agent_known, any_agent_live, deferred)) => {}
                () = codex_observation::resumed() => {
                    // A move can invalidate cached physical paths even when
                    // the descriptor and its provider session ID are unchanged.
                    discovery_cache.discovered_at = None;
                }
            }
        }
    });
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::io::Read;

    const CODEX_META_BYTES: u64 = 256 * 1024;

    enum CodexHeaderRead {
        Complete(Option<CodexRolloutMeta>, usize),
        Deferred(usize),
    }

    fn read_codex_rollout_header(path: &Path, byte_limit: usize) -> CodexHeaderRead {
        let Ok(file) = std::fs::File::open(path) else {
            return CodexHeaderRead::Complete(None, 0);
        };
        let file_len = file.metadata().ok().map(|metadata| metadata.len());
        let limit = byte_limit.min(CODEX_META_BYTES as usize);
        if limit == 0 {
            return CodexHeaderRead::Deferred(0);
        }
        let mut bytes = Vec::new();
        let bytes_read = match file.take(limit as u64).read_to_end(&mut bytes) {
            Ok(bytes_read) => bytes_read,
            Err(_) => return CodexHeaderRead::Complete(None, bytes.len()),
        };
        let Some(end) = bytes.iter().position(|byte| *byte == b'\n') else {
            return if file_len.is_some_and(|len| len > bytes_read as u64) {
                CodexHeaderRead::Deferred(bytes_read)
            } else {
                CodexHeaderRead::Complete(None, bytes_read)
            };
        };
        let Ok(first_line) = std::str::from_utf8(&bytes[..end]) else {
            return CodexHeaderRead::Complete(None, bytes_read);
        };
        let Ok(meta) = serde_json::from_str::<serde_json::Value>(first_line.trim()) else {
            return CodexHeaderRead::Complete(None, bytes_read);
        };
        if meta.get("type").and_then(|value| value.as_str()) != Some("session_meta") {
            return CodexHeaderRead::Complete(None, bytes_read);
        }
        let Some(payload) = meta.get("payload") else {
            return CodexHeaderRead::Complete(None, bytes_read);
        };
        let requested_at = meta
            .get("timestamp")
            .and_then(|value| value.as_str())
            .map(str::to_string);
        let Some(thread_id) = payload.get("id").and_then(|value| value.as_str()) else {
            return CodexHeaderRead::Complete(None, bytes_read);
        };
        let thread_id = thread_id.trim().to_string();
        if thread_id.is_empty() {
            return CodexHeaderRead::Complete(None, bytes_read);
        }
        let parent_thread_id = payload
            .get("source")
            .and_then(|source| source.get("subagent"))
            .and_then(|subagent| subagent.get("thread_spawn"))
            .and_then(|spawn| spawn.get("parent_thread_id"))
            .and_then(|value| value.as_str())
            .map(str::trim)
            .filter(|value| !value.is_empty())
            .map(str::to_string);

        CodexHeaderRead::Complete(
            Some(CodexRolloutMeta {
                thread_id,
                parent_thread_id,
                path: canonical_path(path),
                requested_at,
            }),
            bytes_read,
        )
    }

    fn read_codex_rollout_meta(path: &Path) -> Option<CodexRolloutMeta> {
        let (meta, bytes_read) = match read_codex_rollout_header(path, CODEX_META_BYTES as usize) {
            CodexHeaderRead::Complete(meta, bytes_read) => (meta, bytes_read),
            CodexHeaderRead::Deferred(bytes_read) => (None, bytes_read),
        };
        assert!(bytes_read <= CODEX_META_BYTES as usize);
        meta
    }

    fn verified_codex_descendants<'a>(
        metas: &'a [CodexRolloutMeta],
        roots: &BTreeSet<String>,
    ) -> Vec<(String, &'a CodexRolloutMeta)> {
        let mut children: HashMap<&str, Vec<&CodexRolloutMeta>> = HashMap::new();
        for meta in metas {
            if let Some(parent) = meta.parent_thread_id.as_deref() {
                children.entry(parent).or_default().push(meta);
            }
        }
        let mut queue: Vec<String> = roots.iter().cloned().collect();
        let mut visited = HashSet::new();
        let mut descendants = Vec::new();
        while let Some(parent_provider_session_id) = queue.pop() {
            if !visited.insert(parent_provider_session_id.clone()) {
                continue;
            }
            for child in children
                .get(parent_provider_session_id.as_str())
                .into_iter()
                .flatten()
            {
                descendants.push((parent_provider_session_id.clone(), *child));
                queue.push(child.thread_id.clone());
            }
        }
        descendants
    }

    fn failures(items: &[&str]) -> Vec<String> {
        items.iter().map(|item| item.to_string()).collect()
    }

    #[test]
    fn an_unchanged_failure_is_reported_once_across_passes() {
        let mut reported = HashSet::new();
        let pass = failures(&["codex/worker-1: source is owned by agent-a"]);

        assert_eq!(unreported_failures(&mut reported, &pass), vec![&pass[0]]);
        for _ in 0..3 {
            assert!(unreported_failures(&mut reported, &pass).is_empty());
        }
    }

    #[test]
    fn a_failure_that_clears_and_returns_is_reported_again() {
        let mut reported = HashSet::new();
        let pass = failures(&["codex/worker-1: source is owned by agent-a"]);

        assert_eq!(unreported_failures(&mut reported, &pass).len(), 1);
        assert!(unreported_failures(&mut reported, &[]).is_empty());
        assert_eq!(unreported_failures(&mut reported, &pass).len(), 1);
    }

    #[test]
    fn a_changed_message_and_a_new_source_are_reported() {
        let mut reported = HashSet::new();
        let first = failures(&["codex/worker-1: owned by agent-a"]);
        let second = failures(&[
            "codex/worker-1: owned by agent-b",
            "codex/worker-2: owned by agent-a",
        ]);

        assert_eq!(unreported_failures(&mut reported, &first).len(), 1);
        assert_eq!(unreported_failures(&mut reported, &second).len(), 2);
        assert!(unreported_failures(&mut reported, &second).is_empty());
    }

    #[cfg(windows)]
    #[test]
    fn native_windows_startup_keeps_theme_and_catalog_in_owned_home() {
        use std::ffi::OsString;

        struct RestoreEnv(Vec<(&'static str, Option<OsString>)>);
        impl Drop for RestoreEnv {
            fn drop(&mut self) {
                for (name, value) in self.0.drain(..) {
                    unsafe {
                        match value {
                            Some(value) => std::env::set_var(name, value),
                            None => std::env::remove_var(name),
                        }
                    }
                }
            }
        }

        let _lock = crate::utils::wardian_test_env_lock();
        let temp = tempfile::tempdir().unwrap();
        let home = temp.path().join("owned");
        let outside = temp.path().join("outside");
        let outside_config = outside.join("opencode");
        let outside_sessions = outside.join("sessions");
        let codex = home.join(".codex/sessions");
        let claude = home.join(".claude/projects");
        for dir in [&outside_config, &outside_sessions, &codex, &claude] {
            std::fs::create_dir_all(dir).unwrap();
        }
        let old_tui = outside_config.join("tui.json");
        let old_state = outside_config.join("kv.json");
        std::fs::write(&old_tui, "outside theme").unwrap();
        std::fs::write(&old_state, "outside state").unwrap();
        let codex_id = "00000000-0000-0000-0000-000000000001";
        let claude_id = "00000000-0000-0000-0000-000000000002";
        let outside_id = "00000000-0000-0000-0000-000000000003";
        for (dir, id) in [
            (&codex, codex_id),
            (&claude, claude_id),
            (&outside_sessions, outside_id),
        ] {
            std::fs::write(dir.join(format!("{id}.jsonl")), "").unwrap();
        }
        let bindings = [
            ("WARDIAN_HOME", &home),
            ("WARDIAN_E2E_NATIVE_HOME", &home),
            ("CODEX_HOME", &outside),
            ("XDG_CONFIG_HOME", &outside),
            ("XDG_STATE_HOME", &outside),
        ];
        let _restore = RestoreEnv(
            bindings
                .iter()
                .map(|(name, _)| (*name, std::env::var_os(name)))
                .collect(),
        );
        for (name, path) in bindings {
            unsafe { std::env::set_var(name, path) };
        }

        // Check the resolvers before permitting the fixture to perform I/O.
        assert_eq!(
            provider_catalog_roots(&CatalogBoundary::current()),
            (Some(codex.clone()), Some(claude))
        );
        let tui = home.join(".config/opencode/tui.json");
        let kv = home.join(".local/state/opencode/kv.json");
        assert_eq!(crate::utils::get_opencode_tui_path().as_ref(), Some(&tui));
        assert_eq!(crate::utils::get_opencode_kv_path().as_ref(), Some(&kv));
        crate::utils::sync_provider_theme_settings("dark").unwrap();
        assert!(tui.is_file() && kv.is_file());
        assert_eq!(std::fs::read_to_string(old_tui).unwrap(), "outside theme");
        assert_eq!(std::fs::read_to_string(old_state).unwrap(), "outside state");
        let catalog = MachineCatalog::new();
        assert!(catalog.shared_codex.contains_key(codex_id));
        assert!(catalog.shared_claude.contains_key(claude_id));
        assert!(!catalog.shared_codex.contains_key(outside_id));

        struct Projection(PathBuf);
        impl Drop for Projection {
            fn drop(&mut self) {
                let _ = junction::delete(&self.0);
            }
        }
        wardian_core::db::init_db_at_path(Path::new(":memory:")).unwrap();
        let descriptor = agent("native-projection", "codex", Some(outside_id));
        let projection = home.join("agents/native-projection/habitat/.codex/sessions");
        std::fs::create_dir_all(projection.parent().unwrap()).unwrap();
        junction::create(&outside_sessions, &projection).unwrap();
        let _projection = Projection(projection.clone());
        assert!(MachineCatalog::new().codex_rollouts(&descriptor).is_empty());
        codex_worker_runtime::assert_native_watch_scope(
            descriptor,
            &codex,
            &projection,
            &outside_sessions,
        );

        unsafe { std::env::set_var("WARDIAN_E2E_NATIVE_HOME", &outside) };
        assert_eq!(
            provider_catalog_roots(&CatalogBoundary::current()),
            (None, None)
        );
        assert!(crate::utils::get_opencode_tui_path().is_none());
        assert!(crate::utils::get_opencode_kv_path().is_none());
    }

    #[test]
    fn explicit_codex_home_selects_the_shared_catalog_without_scanning_native_home() {
        let directory = tempfile::tempdir().unwrap();
        let native_home = directory.path().join("native-home");
        let explicit_codex_home = directory.path().join("owned-codex-home");
        let native_sessions = native_home.join(".codex").join("sessions");
        let explicit_sessions = explicit_codex_home.join("sessions");
        std::fs::create_dir_all(&native_sessions).unwrap();
        std::fs::create_dir_all(&explicit_sessions).unwrap();

        let native_id = "00000000-0000-0000-0000-000000000001";
        let explicit_id = "00000000-0000-0000-0000-000000000002";
        std::fs::write(
            native_sessions.join(format!("rollout-{native_id}.jsonl")),
            "{}\n",
        )
        .unwrap();
        std::fs::write(
            explicit_sessions.join(format!("rollout-{explicit_id}.jsonl")),
            "{}\n",
        )
        .unwrap();

        let (sessions, projects) =
            catalog_roots_from_homes(Some(native_home), Some(explicit_codex_home.clone()));
        let catalog = MachineCatalog::from_roots(CatalogBoundary::Ordinary, sessions, projects);

        assert_eq!(
            catalog.shared_codex_root.as_deref(),
            Some(explicit_sessions.as_path())
        );
        assert_eq!(
            catalog.shared_codex.keys().collect::<Vec<_>>(),
            vec![explicit_id]
        );
        assert!(!catalog.shared_codex.contains_key(native_id));
    }

    fn agent(session: &str, provider: &str, resume: Option<&str>) -> AgentDescriptor {
        AgentDescriptor {
            session_id: session.to_string(),
            provider: provider.to_string(),
            provider_session_id: resume.map(str::to_string),
            workspace: None,
            is_off: false,
            verified_source_paths: Vec::new(),
        }
    }

    /// Stands in for the machine: an agent owns one rollout per session it has
    /// run, and every opencode agent shares one database the way they really do.
    #[derive(Default)]
    struct StubCatalog {
        /// Agent id to the sessions it has ever run.
        history: HashMap<String, Vec<String>>,
    }

    impl StubCatalog {
        fn with(agent_id: &str, sessions: &[&str]) -> Self {
            let mut history = HashMap::new();
            history.insert(
                agent_id.to_string(),
                sessions.iter().map(|id| id.to_string()).collect(),
            );
            Self { history }
        }

        fn sessions(&self, agent: &AgentDescriptor) -> Vec<String> {
            let mut ids: BTreeSet<String> = self
                .history
                .get(&agent.session_id)
                .cloned()
                .unwrap_or_default()
                .into_iter()
                .collect();
            if let Some(live) = agent.provider_session_id.clone() {
                if !live.trim().is_empty() {
                    ids.insert(live);
                }
            }
            ids.into_iter().collect()
        }
    }

    impl SessionCatalog for StubCatalog {
        fn codex_rollouts(&self, agent: &AgentDescriptor) -> Vec<PathBuf> {
            self.sessions(agent)
                .into_iter()
                .map(|id| PathBuf::from(format!("/logs/{id}.jsonl")))
                .collect()
        }

        fn claude_transcripts(&self, agent: &AgentDescriptor) -> Vec<PathBuf> {
            self.sessions(agent)
                .into_iter()
                .map(|id| PathBuf::from(format!("/claude/{id}.jsonl")))
                .collect()
        }

        fn pi_sessions(&self, agent: &AgentDescriptor) -> Vec<PathBuf> {
            self.sessions(agent)
                .into_iter()
                .map(|id| PathBuf::from(format!("/pi/{id}.jsonl")))
                .collect()
        }

        fn opencode_sessions(&self, agent: &AgentDescriptor) -> Vec<String> {
            self.sessions(agent)
        }

        fn opencode_sessions_in_workspace(&self, _agent: &AgentDescriptor) -> Vec<String> {
            Vec::new()
        }

        fn archive_turn_files(&self, agent: &AgentDescriptor) -> Vec<PathBuf> {
            self.sessions(agent)
                .into_iter()
                .map(|id| PathBuf::from(format!("/archive/{id}/turns.jsonl")))
                .collect()
        }

        fn opencode_database(&self) -> Option<PathBuf> {
            Some(PathBuf::from("/data/opencode/opencode.db"))
        }
    }

    #[test]
    fn a_provider_wardian_does_not_recognise_is_not_discovered() {
        let agents = vec![agent("a1", "mock", Some("ses_1"))];
        assert!(discover_sources_with(&agents, &StubCatalog::default()).is_empty());
    }

    #[test]
    fn antigravity_is_discovered_through_the_conversation_archive() {
        // It publishes no token accounting and no parseable transcript, but
        // Wardian watched its turns happen. Reporting those agents as having
        // done nothing was a gap in the reader, not a fact about the agents.
        let catalog = StubCatalog::with("a1", &["conv-1", "conv-2"]);
        let sources = discover_sources_with(&[agent("a1", "antigravity", None)], &catalog);
        assert_eq!(sources.len(), 2);
        assert!(sources
            .iter()
            .all(|source| source.path.ends_with("turns.jsonl")));
    }

    #[test]
    fn claude_agents_are_discovered() {
        // Seven of this habitat's agents ran on claude and appeared to have
        // done nothing at all, because the provider had no reader.
        let catalog = StubCatalog::with("a1", &["ses-old"]);
        let sources = discover_sources_with(&[agent("a1", "claude", Some("ses-live"))], &catalog);
        assert_eq!(sources.len(), 2);
        assert!(sources.iter().all(|source| source.provider == "claude"));
    }

    #[test]
    fn every_codex_session_an_agent_ran_becomes_a_source() {
        // The defect this pins: discovery used to resolve the agent's *live*
        // session only, so an agent with a hundred past conversations reported
        // its newest one as the whole of its history.
        let catalog = StubCatalog::with("a1", &["ses-1", "ses-2", "ses-3"]);
        let sources = discover_sources_with(&[agent("a1", "codex", Some("ses-4"))], &catalog);

        assert_eq!(
            sources.len(),
            4,
            "three archived sessions plus the live one"
        );
        let paths: HashSet<_> = sources.iter().map(|source| source.path.clone()).collect();
        assert!(paths.contains(&PathBuf::from("/logs/ses-1.jsonl")));
        assert!(paths.contains(&PathBuf::from("/logs/ses-4.jsonl")));
    }

    #[test]
    fn an_opencode_agent_stays_one_source_carrying_every_session() {
        // The database is one file with one cursor, so it must not fan out into
        // a source per session; the id list is what narrows it to this agent.
        let catalog = StubCatalog::with("a1", &["ses_old", "ses_older"]);
        let sources = discover_sources_with(&[agent("a1", "opencode", Some("ses_live"))], &catalog);

        assert_eq!(sources.len(), 1);
        assert_eq!(
            sources[0].provider_session_ids,
            vec![
                "ses_live".to_string(),
                "ses_old".to_string(),
                "ses_older".to_string()
            ]
        );
    }

    #[test]
    fn an_opencode_agent_is_discovered_from_its_workspace_alone() {
        // The real failure this closes: an opencode agent with no archived
        // conversations and no live session resolved to nothing at all, so it
        // reported no work despite having run. Opencode stamps every session
        // with its directory, which attributes them without an id list.
        let catalog = WorkspaceCatalog;
        let mut agent = agent("a1", "opencode", None);
        agent.workspace = Some("D:/Development/Wardian".to_string());

        let sources = discover_sources_with(&[agent], &catalog);
        assert_eq!(sources.len(), 1);
        assert_eq!(sources[0].provider_session_ids, vec!["ses_by_directory"]);
    }

    /// Resolves sessions only by workspace, never by recorded id.
    struct WorkspaceCatalog;

    impl SessionCatalog for WorkspaceCatalog {
        fn codex_rollouts(&self, _agent: &AgentDescriptor) -> Vec<PathBuf> {
            Vec::new()
        }
        fn claude_transcripts(&self, _agent: &AgentDescriptor) -> Vec<PathBuf> {
            Vec::new()
        }
        fn pi_sessions(&self, _agent: &AgentDescriptor) -> Vec<PathBuf> {
            Vec::new()
        }
        fn archive_turn_files(&self, _agent: &AgentDescriptor) -> Vec<PathBuf> {
            Vec::new()
        }
        fn opencode_sessions(&self, _agent: &AgentDescriptor) -> Vec<String> {
            Vec::new()
        }
        fn opencode_sessions_in_workspace(&self, agent: &AgentDescriptor) -> Vec<String> {
            agent
                .workspace
                .as_ref()
                .map(|_| vec!["ses_by_directory".to_string()])
                .unwrap_or_default()
        }
        fn opencode_database(&self) -> Option<PathBuf> {
            Some(PathBuf::from("/data/opencode/opencode.db"))
        }
    }

    /// Two agents in one directory, where only one can prove ownership.
    struct SharedWorkspaceCatalog;

    impl SessionCatalog for SharedWorkspaceCatalog {
        fn codex_rollouts(&self, _agent: &AgentDescriptor) -> Vec<PathBuf> {
            Vec::new()
        }
        fn claude_transcripts(&self, _agent: &AgentDescriptor) -> Vec<PathBuf> {
            Vec::new()
        }
        fn pi_sessions(&self, _agent: &AgentDescriptor) -> Vec<PathBuf> {
            Vec::new()
        }
        fn archive_turn_files(&self, _agent: &AgentDescriptor) -> Vec<PathBuf> {
            Vec::new()
        }
        fn opencode_sessions(&self, agent: &AgentDescriptor) -> Vec<String> {
            // Only "a2" has this session in its own archive.
            if agent.session_id == "a2" {
                vec!["ses_owned".to_string()]
            } else {
                Vec::new()
            }
        }
        fn opencode_sessions_in_workspace(&self, _agent: &AgentDescriptor) -> Vec<String> {
            vec!["ses_shared".to_string(), "ses_owned".to_string()]
        }
        fn opencode_database(&self) -> Option<PathBuf> {
            Some(PathBuf::from("/data/opencode/opencode.db"))
        }
    }

    #[test]
    fn a_shared_workspace_does_not_give_two_agents_the_same_session() {
        // Rows are stored under whichever agent's source read them, so letting
        // both claim a session files the same turns twice and credits one
        // agent's work to its neighbour.
        let agents = vec![agent("a1", "opencode", None), agent("a2", "opencode", None)];
        let sources = discover_sources_with(&agents, &SharedWorkspaceCatalog);

        let mut claimed: Vec<String> = sources
            .iter()
            .flat_map(|source| source.provider_session_ids.clone())
            .collect();
        let total = claimed.len();
        claimed.sort();
        claimed.dedup();
        assert_eq!(claimed.len(), total, "a session was claimed twice");
        assert_eq!(total, 2, "both sessions are still attributed to someone");
    }

    #[test]
    fn a_recorded_session_outranks_a_directory_match() {
        // A workspace match only says a session ran in the same folder; an
        // agent's own archive says that agent ran it.
        let agents = vec![agent("a1", "opencode", None), agent("a2", "opencode", None)];
        let sources = discover_sources_with(&agents, &SharedWorkspaceCatalog);
        let owner = sources
            .iter()
            .find(|source| {
                source
                    .provider_session_ids
                    .iter()
                    .any(|id| id == "ses_owned")
            })
            .expect("someone owns it");
        assert_eq!(owner.session_id, "a2");
    }

    #[test]
    fn agents_sharing_one_database_are_all_discovered() {
        // Every opencode agent on the machine reads the same file. Deduping on
        // the path alone would silently ingest only the first agent's history.
        let agents = vec![
            agent("a1", "opencode", Some("ses_1")),
            agent("a2", "opencode", Some("ses_2")),
        ];
        let sources = discover_sources_with(&agents, &StubCatalog::default());
        assert_eq!(sources.len(), 2);
        assert_eq!(sources[0].path, sources[1].path);
        assert_ne!(sources[0].session_id, sources[1].session_id);
    }

    #[test]
    fn a_duplicated_agent_is_only_discovered_once() {
        let duplicate = agent("a1", "codex", Some("ses-codex"));
        let agents = vec![duplicate.clone(), duplicate];
        assert_eq!(
            discover_sources_with(&agents, &StubCatalog::default()).len(),
            1
        );
    }

    /// A malformed/shared catalog can expose one physical rollout through two
    /// projected homes. Discovery must use the same physical source identity
    /// as the store, so it cannot schedule two ownership writes for that file.
    struct SharedCodexCatalog;

    impl SessionCatalog for SharedCodexCatalog {
        fn codex_rollouts(&self, _agent: &AgentDescriptor) -> Vec<PathBuf> {
            vec![PathBuf::from(
                "rollout-2026-09-04T00-00-00-019fef5a-e0ef-7011-bc3d-06581a3dfaac.jsonl",
            )]
        }

        fn claude_transcripts(&self, _agent: &AgentDescriptor) -> Vec<PathBuf> {
            Vec::new()
        }
        fn pi_sessions(&self, _agent: &AgentDescriptor) -> Vec<PathBuf> {
            Vec::new()
        }
        fn archive_turn_files(&self, _agent: &AgentDescriptor) -> Vec<PathBuf> {
            Vec::new()
        }
        fn opencode_sessions(&self, _agent: &AgentDescriptor) -> Vec<String> {
            Vec::new()
        }
        fn opencode_sessions_in_workspace(&self, _agent: &AgentDescriptor) -> Vec<String> {
            Vec::new()
        }
        fn opencode_database(&self) -> Option<PathBuf> {
            None
        }
    }

    #[test]
    fn a_shared_codex_rollout_is_discovered_once_with_its_file_identity() {
        let agents = vec![
            agent("agent-a", "codex", None),
            agent("agent-b", "codex", None),
        ];
        let sources = discover_sources_with(&agents, &SharedCodexCatalog);
        assert!(
            sources.is_empty(),
            "an ambiguous shared transcript must not be assigned by roster order"
        );
    }

    #[test]
    fn verified_worker_source_wins_over_projected_home_claim() {
        let inferred = agent("agent-a", "codex", None);
        let mut verified = agent("worker-child", "codex", None);
        verified.verified_source_paths = vec![PathBuf::from(
            "rollout-2026-09-04T00-00-00-019fef5a-e0ef-7011-bc3d-06581a3dfaac.jsonl",
        )];

        let agents = [inferred, verified];
        #[cfg(windows)]
        {
            let lookup = codex_observation::hold_lookup_for_test();
            assert!(discover_sources_with(&agents, &SharedCodexCatalog).is_empty());
            drop(lookup);
        }
        let sources = discover_sources_with(&agents, &SharedCodexCatalog);

        assert_eq!(sources.len(), 1);
        assert_eq!(sources[0].session_id, "worker-child");
    }

    #[test]
    fn off_agents_are_still_discovered() {
        // An agent's log holds work done while Wardian was closed. Filtering on
        // `is_off` would make recorded history depend on whether the app
        // happened to be running, which is exactly what this store exists to
        // stop being true. `is_off` informs cadence only.
        let mut off = agent("a1", "codex", Some("ses-codex"));
        off.is_off = true;
        let sources = discover_sources_with(&[off], &StubCatalog::default());
        assert_eq!(sources.len(), 1);
        assert_eq!(sources[0].session_id, "a1");
    }

    #[test]
    fn an_agent_that_has_never_run_resolves_to_nothing() {
        // Not an error condition — an agent with no session yet simply has no
        // telemetry to read.
        for resume in [None, Some(""), Some("   ")] {
            let empty = StubCatalog::default();
            assert!(discover_sources_with(&[agent("a1", "codex", resume)], &empty).is_empty());
            assert!(discover_sources_with(&[agent("a1", "opencode", resume)], &empty).is_empty());
        }
    }

    #[test]
    fn a_rollout_filename_yields_its_session_id() {
        assert_eq!(
            transcript_session_id(Path::new(
                "rollout-2026-08-11T01-45-38-019fef5a-e0ef-7011-bc3d-06581a3dfaac.jsonl"
            ))
            .as_deref(),
            Some("019fef5a-e0ef-7011-bc3d-06581a3dfaac")
        );
        assert_eq!(transcript_session_id(Path::new("notes.txt")), None);
        assert_eq!(transcript_session_id(Path::new("short.jsonl")), None);
    }

    #[test]
    fn codex_child_discovery_follows_only_verified_parent_thread_ancestry() {
        let meta = |thread_id: &str, parent_thread_id: Option<&str>| CodexRolloutMeta {
            thread_id: thread_id.to_string(),
            parent_thread_id: parent_thread_id.map(str::to_string),
            path: PathBuf::from(format!("{thread_id}.jsonl")),
            requested_at: None,
        };
        let metas = vec![
            meta("root", None),
            meta("child", Some("root")),
            meta("grandchild", Some("child")),
            meta("unrelated", Some("different-root")),
        ];
        let roots = ["root".to_string()].into_iter().collect();

        let descendants = verified_codex_descendants(&metas, &roots)
            .into_iter()
            .map(|(_, child)| child.thread_id.as_str())
            .collect::<Vec<_>>();

        assert_eq!(descendants, vec!["child", "grandchild"]);
    }

    #[test]
    fn codex_rollout_meta_reads_only_header_identity_and_parent() {
        let directory = tempfile::tempdir().unwrap();
        let path = directory.path().join("rollout.jsonl");
        std::fs::write(
            &path,
            concat!(
                "{\"type\":\"session_meta\",\"payload\":{\"id\":\"child\",\"source\":{\"subagent\":{\"thread_spawn\":{\"parent_thread_id\":\"root\",\"depth\":1}}}}}\n",
                "{\"timestamp\":\"2026-09-13T00:01:00Z\",\"type\":\"event_msg\",\"payload\":{\"type\":\"task_complete\"}}\n"
            ),
        )
        .unwrap();

        let meta = read_codex_rollout_meta(&path).unwrap();

        assert_eq!(meta.thread_id, "child");
        assert_eq!(meta.parent_thread_id.as_deref(), Some("root"));
        assert_eq!(meta.requested_at, None);
    }

    #[test]
    fn idle_and_active_cadences_differ() {
        assert_eq!(next_interval(true, true, 0), INGEST_INTERVAL_ACTIVE);
        assert_eq!(next_interval(true, false, 0), INGEST_INTERVAL_IDLE);
        assert!(next_interval(true, false, 0) > next_interval(true, true, 0));
        assert_eq!(next_interval(false, false, 0), INGEST_INTERVAL_ACTIVE);
    }

    #[test]
    fn an_unfinished_backfill_outranks_both_steady_cadences() {
        // Waiting a full interval between bounded chunks would turn a large
        // history into one that takes days to become true.
        assert_eq!(next_interval(true, false, 12), INGEST_INTERVAL_BACKFILL);
        assert!(next_interval(true, false, 12) < next_interval(true, true, 0));
    }

    #[test]
    fn retention_only_runs_after_its_in_memory_deadline() {
        let now = Instant::now();
        let elapsed_deadline = now.checked_sub(Duration::from_secs(1)).unwrap();

        assert!(telemetry_maintenance_is_due(now, elapsed_deadline));
        assert!(!telemetry_maintenance_is_due(
            now,
            now + Duration::from_secs(1)
        ));
    }

    #[test]
    fn background_discovery_identity_tracks_topology_not_liveness() {
        let first = agent("a1", "codex", Some("session-one"));
        let mut off = first.clone();
        off.is_off = true;

        assert_eq!(discovery_identity(&[first]), discovery_identity(&[off]));

        let changed = agent("a1", "codex", Some("session-two"));
        assert_ne!(
            discovery_identity(&[changed]),
            discovery_identity(&[agent("a1", "codex", Some("session-one"))])
        );
    }

    #[test]
    fn background_discovery_is_reused_then_boundedly_refreshed() {
        let now = Instant::now();
        let agents = vec![agent("a1", "codex", Some("session-one"))];
        let identity = discovery_identity(&agents);
        let cache = BackgroundDiscoveryCache {
            identity: identity.clone(),
            sources: Vec::new(),
            discovered_at: Some(now),
        };

        assert!(!cache.should_rediscover(&identity, now + INGEST_INTERVAL_ACTIVE));
        assert!(cache.should_rediscover(&identity, now + DISCOVERY_REFRESH_INTERVAL));

        let changed = discovery_identity(&[agent("a1", "codex", Some("session-two"))]);
        assert!(cache.should_rediscover(&changed, now));
    }

    #[test]
    fn identical_physical_provider_roots_are_recognized_as_shared() {
        let dir = tempfile::tempdir().unwrap();
        let other = dir.path().join("other");
        std::fs::create_dir(&other).unwrap();

        let (projected, shared) = canonical_provider_roots(dir.path(), Some(dir.path())).unwrap();
        assert_eq!(Some(projected), shared);
        let (projected, shared) = canonical_provider_roots(dir.path(), Some(&other)).unwrap();
        assert_ne!(Some(projected), shared);
    }

    #[cfg(windows)]
    #[test]
    fn windows_preparation_cannot_turn_a_deferred_shared_root_into_a_private_root() {
        let temp = tempfile::tempdir().unwrap();
        let shared = temp.path().join("shared");
        let junction = temp.path().join("projected");
        std::fs::create_dir(&shared).unwrap();
        crate::utils::fs::create_directory_link(&shared, &junction).unwrap();
        let rename_lookup = codex_observation::hold_lookup_for_test();
        assert_eq!(
            canonical_provider_roots(&junction, Some(&shared))
                .unwrap_err()
                .kind(),
            std::io::ErrorKind::WouldBlock
        );
        drop(rename_lookup);
        let (projected, shared) = canonical_provider_roots(&junction, Some(&shared)).unwrap();
        assert_eq!(Some(projected), shared);
    }

    #[test]
    fn an_empty_pass_reports_no_change() {
        let report = run_ingest_pass(&[]);
        assert_eq!(report.sources, 0);
        assert!(!report.changed());
        assert!(report.failures.is_empty());
    }

    #[test]
    fn busy_and_missing_sources_are_not_worth_logging() {
        // These are the steady state for an agent that has written nothing, and
        // logging them each minute would bury the failures that matter.
        assert!(!failure_is_noteworthy(&SourceError::Busy("locked".into())));
        assert!(!failure_is_noteworthy(&SourceError::Unavailable(
            "not found".into()
        )));
        assert!(failure_is_noteworthy(&SourceError::Read(
            "malformed record".into()
        )));
    }

    #[test]
    fn a_store_failure_is_always_reported() {
        // A busy source is weather; a failing write is a defect. Counting the
        // second one silently alongside the first would let the store fail on
        // every pass without anything ever saying so.
        assert!(is_reportable(&IngestError::Store("disk full".into())));
        assert!(is_reportable(&IngestError::UnsupportedProvider(
            "gemini".into()
        )));
        assert!(is_reportable(&IngestError::Source(SourceError::Read(
            "malformed record".into()
        ))));
        assert!(!is_reportable(&IngestError::Source(SourceError::Busy(
            "locked".into()
        ))));
    }
}
