//! Discover topology infrequently. Only the application's and agents' trees get
//! resource counters. A skipped pass supplies neither liveness nor CPU evidence.
use super::*;
use std::time::{Duration, Instant};
use sysinfo::{Pid, ProcessRefreshKind, ProcessesToUpdate, System};

#[derive(Clone, Debug, Eq, Hash, Ord, PartialEq, PartialOrd)]
pub(super) struct AgentRoot {
    pub session: String,
    pub pid: Option<u32>,
    pub generation: Option<u64>,
    /// The original PTY child still owned this PID at the start of the pass.
    pub managed: bool,
}

/// Each AppState has one sampler. The display cache stays readable even if the
/// collector is still in an OS call after the status pass stopped waiting.
#[derive(Default)]
pub(crate) struct ProcessSampler {
    pub(super) collector: Arc<tokio::sync::Mutex<Collector>>,
    app: Mutex<Option<AppTelemetry>>,
}

impl ProcessSampler {
    pub(super) fn app_metrics(&self) -> AppTelemetry {
        self.app
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .clone()
            .unwrap_or(AppTelemetry {
                cpu_usage: 0.0,
                memory_mb: 0.0,
            })
    }

    pub(super) fn update_app(&self, snapshot: &SystemProcessSnapshot, agents: &[AgentRoot]) {
        let excluded = agents
            .iter()
            .filter(|root| !snapshot.retired.contains(&root.session))
            .filter_map(|root| root.pid);
        #[cfg(windows)]
        let excluded = excluded.chain(snapshot.session_roots.values().flatten().copied());
        let excluded: Vec<_> = excluded.collect();
        let app = collect_app_process_pids(std::process::id(), &excluded, &snapshot.children_map);
        let mut raw_cpu = 0.0;
        let mut bytes = 0_u64;
        for pid in app {
            if let Some(sample) = snapshot.processes.get(&pid) {
                raw_cpu += sample.cpu_usage.unwrap_or_default();
                bytes = bytes.saturating_add(sample.memory);
            }
        }
        *self.app.lock().unwrap_or_else(|e| e.into_inner()) = Some(AppTelemetry {
            cpu_usage: normalize_cpu_usage(raw_cpu, snapshot.logical_cpu_count),
            memory_mb: bytes_to_mib(bytes),
        });
    }
}

struct Inventory {
    key: Vec<AgentRoot>,
    refreshed: Instant,
    children: Arc<HashMap<u32, Vec<u32>>>,
    starts: HashMap<u32, u64>,
    tracked: Vec<Pid>,
    retired: HashSet<String>,
}

impl Inventory {
    /// Unix can reparent children to a subreaper before the next walk. Keep
    /// the logical ownership edge only while the same descendant survives.
    fn retain_survivors(
        &self,
        agent: &AgentRoot,
        children: &mut HashMap<u32, Vec<u32>>,
        start: impl Fn(u32) -> Option<u64>,
    ) {
        let Some(pid) = agent.pid else { return };
        if self.retired.contains(&agent.session)
            || start(pid).is_some_and(|birth| {
                !agent.managed || birth == 0 || self.starts.get(&pid) != Some(&birth)
            })
        {
            return;
        }
        // The handle can change from running to exited without replacing
        // the runtime. The other three fields must still match.
        if self
            .key
            .binary_search_by(|old| {
                (&old.session, old.pid, old.generation).cmp(&(
                    &agent.session,
                    agent.pid,
                    agent.generation,
                ))
            })
            .is_err()
        {
            return;
        }
        let mut linked = collect_related_pids(Some(pid), &[], children);
        for id in collect_related_pids(Some(pid), &[], &self.children) {
            if linked.contains(&id) {
                continue;
            }
            if self
                .starts
                .get(&id)
                .is_some_and(|&birth| birth != 0 && start(id) == Some(birth))
            {
                children.entry(pid).or_default().push(id);
                collect_descendant_pids(id, children, &mut linked);
            }
        }
    }
}

#[cfg(windows)]
struct Markers {
    sessions: Vec<String>,
    refreshed: Instant,
    roots: HashMap<String, Vec<u32>>,
}

#[derive(Default)]
pub(super) struct Collector {
    inventory: Option<Inventory>,
    #[cfg(windows)]
    markers: Option<Markers>,
    #[cfg(not(windows))]
    system: System,
    logical_cpus: usize,
    // Bind a runtime to its first observed incarnation, including across TTLs.
    roots: HashMap<AgentRoot, u64>,
    baselines: HashMap<u32, Counter>,
}

#[derive(Clone, Copy)]
struct Counter {
    born: u64,
    cpu: Duration,
    at: Instant,
}

impl Counter {
    /// Raw percent of one logical processor. Normalize once after summing the tree.
    fn usage(self, previous: Option<Self>) -> Option<f32> {
        let old = previous?;
        let interval = self.at.checked_duration_since(old.at)?;
        if self.born != old.born || interval < sysinfo::MINIMUM_CPU_UPDATE_INTERVAL {
            return None;
        }
        Some((100.0 * self.cpu.checked_sub(old.cpu)?.as_secs_f64() / interval.as_secs_f64()) as f32)
    }
}

#[cfg(not(windows))]
fn counter(process: &sysinfo::Process) -> Option<Counter> {
    Some(Counter {
        born: process.start_time(),
        cpu: Duration::from_millis(process.accumulated_cpu_time()),
        at: Instant::now(),
    })
}

/// sysinfo's Windows CPU flag calls GetSystemTimes once per PID. Read only
/// the tracked process's own cumulative times and use a monotonic interval.
#[cfg(windows)]
fn counter(process: &sysinfo::Process) -> Option<Counter> {
    use std::os::windows::io::{AsRawHandle, FromRawHandle, OwnedHandle};
    use winapi::shared::minwindef::FILETIME;
    use winapi::um::processthreadsapi::{GetProcessTimes, OpenProcess};
    use winapi::um::winnt::PROCESS_QUERY_LIMITED_INFORMATION;
    // SAFETY: no inherited handle. A successful OpenProcess gives us unique ownership.
    let raw = unsafe { OpenProcess(PROCESS_QUERY_LIMITED_INFORMATION, 0, process.pid().as_u32()) };
    if raw.is_null() {
        return None;
    }
    let handle = unsafe { OwnedHandle::from_raw_handle(raw.cast()) };
    let zero = FILETIME {
        dwLowDateTime: 0,
        dwHighDateTime: 0,
    };
    let [mut created, mut exited, mut kernel, mut user] = [zero; 4];
    // SAFETY: the owned handle remains open and each output is a distinct FILETIME.
    if unsafe {
        GetProcessTimes(
            handle.as_raw_handle().cast(),
            &mut created,
            &mut exited,
            &mut kernel,
            &mut user,
        )
    } == 0
    {
        return None;
    }
    let ticks = |t: FILETIME| (u64::from(t.dwHighDateTime) << 32) | u64::from(t.dwLowDateTime);
    let born = ticks(created);
    if ticks(exited) != 0
        || (born / 10_000_000).checked_sub(11_644_473_600)? != process.start_time()
    {
        return None;
    }
    Some(Counter {
        born,
        cpu: Duration::from_nanos(ticks(kernel).checked_add(ticks(user))?.checked_mul(100)?),
        at: Instant::now(),
    })
}

/// sysinfo stops on *any* Process32NextW failure. Capture an independent
/// snapshot before discovery and check exhaustion before changing ownership.
#[cfg(windows)]
fn process_walk() -> Option<impl FnMut() -> Result<(u32, u32), u32>> {
    use std::os::windows::io::{AsRawHandle, FromRawHandle, OwnedHandle};
    use winapi::um::errhandlingapi::GetLastError;
    use winapi::um::handleapi::INVALID_HANDLE_VALUE;
    use winapi::um::tlhelp32::{
        CreateToolhelp32Snapshot, Process32FirstW, Process32NextW, PROCESSENTRY32W,
        TH32CS_SNAPPROCESS,
    };

    // SAFETY: the process snapshot takes no pointers. On success the handle
    // is uniquely owned and closed even if either walk fails.
    let raw = unsafe { CreateToolhelp32Snapshot(TH32CS_SNAPPROCESS, 0) };
    if raw == INVALID_HANDLE_VALUE {
        return None;
    }
    let snapshot = unsafe { OwnedHandle::from_raw_handle(raw.cast()) };
    // SAFETY: PROCESSENTRY32W is plain integer data. Initialize its size
    // before the first call and keep the buffer and snapshot alive throughout.
    let mut entry: PROCESSENTRY32W = unsafe { std::mem::zeroed() };
    entry.dwSize = std::mem::size_of::<PROCESSENTRY32W>() as u32;
    let mut read: unsafe extern "system" fn(_, _) -> _ = Process32FirstW;
    Some(move || {
        let ok = unsafe { read(snapshot.as_raw_handle().cast(), &mut entry) };
        if ok == 0 {
            // Read immediately, before any other Windows call.
            return Err(unsafe { GetLastError() });
        }
        read = Process32NextW;
        Ok((entry.th32ProcessID, entry.th32ParentProcessID))
    })
}

/// Require a complete native walk and coverage of every owned PID and edge.
/// Include the prior tracked set independently of current ancestry to protect
/// reparented survivors. Unrelated processes can exit between snapshots.
#[cfg(windows)]
fn verify_walk(
    system: &System,
    previous: Option<&Inventory>,
    key: &[AgentRoot],
    markers: &Markers,
    mut next: impl FnMut() -> Result<(u32, u32), u32>,
    definitely_gone: impl Fn(u32) -> bool,
) -> Option<()> {
    use winapi::shared::winerror::ERROR_NO_MORE_FILES;
    let app = std::process::id();
    let mut saw_app = false;
    let mut children = HashMap::<u32, Vec<u32>>::new();
    let mut gaps = BTreeSet::new();
    loop {
        match next() {
            Ok((pid, parent)) => {
                saw_app |= pid == app;
                if parent != 0 {
                    children.entry(parent).or_default().push(pid);
                }
                let row = system.process(Pid::from_u32(pid));
                if row.is_none_or(|p| p.parent().map_or(0, |id| id.as_u32()) != parent) {
                    gaps.insert(pid);
                }
            }
            Err(ERROR_NO_MORE_FILES) if saw_app => break,
            Err(_) => return None,
        }
    }
    if gaps.is_empty() {
        return Some(());
    }
    let mut owned = BTreeSet::new();
    let prior = previous
        .into_iter()
        .flat_map(|old| &old.tracked)
        .map(|p| p.as_u32());
    for pid in std::iter::once(app)
        .chain(key.iter().filter_map(|root| root.pid))
        .chain(prior)
        .chain(markers.roots.values().flatten().copied())
    {
        collect_descendant_pids(pid, &children, &mut owned);
    }
    // An omitted live or unreadable process could be a previously unseen
    // detached session marker. Only forgive positively exited, unrelated PIDs.
    (owned.is_disjoint(&gaps) && gaps.into_iter().all(definitely_gone)).then_some(())
}

impl Collector {
    /// An absent row (or an unreadable start time) cannot establish a binding.
    /// Keep known identities over observation gaps, scoped to the same runtime.
    fn bind_roots(
        &mut self,
        key: &[AgentRoot],
        start: impl Fn(u32) -> Option<u64>,
    ) -> HashSet<String> {
        let mut bindings = HashMap::new();
        let mut retired = HashSet::new();
        for agent in key {
            let Some(pid) = agent.pid else { continue };
            let observed = start(pid);
            let current = observed.filter(|time| *time != 0);
            if observed.is_some() && !agent.managed {
                retired.insert(agent.session.clone());
                continue;
            }
            if let Some(born) = self.roots.get(agent).copied().or(current) {
                bindings.insert(agent.clone(), born);
                if current.is_some_and(|observed| observed != born) {
                    retired.insert(agent.session.clone());
                }
            }
        }
        self.roots = bindings;
        retired
    }

    pub(super) fn refresh(
        &mut self,
        sessions: &[String],
        agents: &[AgentRoot],
    ) -> Option<SystemProcessSnapshot> {
        self.refresh_with(sessions, agents, Self::discover)
    }

    fn refresh_with(
        &mut self,
        sessions: &[String],
        agents: &[AgentRoot],
        mut rebuild: impl FnMut(&mut Self, Vec<AgentRoot>, &[String], bool) -> Option<()>,
    ) -> Option<SystemProcessSnapshot> {
        let started = Instant::now();
        let mut key = agents.to_vec();
        key.sort_unstable();
        let due = self.inventory.as_ref().is_none_or(|old| {
            old.key != key || old.refreshed.elapsed() >= PROCESS_INVENTORY_REFRESH_TTL
        });
        #[cfg(windows)]
        let discover = self.markers.as_ref().is_none_or(|old| {
            old.sessions != sessions || old.refreshed.elapsed() >= SESSION_ROOT_DISCOVERY_TTL
        });
        #[cfg(not(windows))]
        let discover = false;
        let fresh = due || discover;
        if fresh {
            rebuild(self, key.clone(), sessions, discover)?;
        }
        let (mut sample, mut next) = self.sample()?;
        // A root may have spawned a child after the cached walk and then
        // exited. Confirm all empty trees together, under the original permit
        // and deadline. Only commit counters from the final scoped read.
        if sample.qualify(self.inventory.as_ref()?, fresh) {
            rebuild(self, key, sessions, false)?;
            (sample, next) = self.sample()?;
            sample.qualify(self.inventory.as_ref()?, true);
        }
        self.baselines = next;
        sample.sys_refresh = started.elapsed();
        Some(sample)
    }

    fn sample(&mut self) -> Option<(SystemProcessSnapshot, HashMap<u32, Counter>)> {
        let inventory = self.inventory.as_ref()?;
        // On Windows sysinfo retains the old process handle for a reused PID.
        // Reopen the scoped set on every sample. CPU baselines live separately.
        #[cfg(windows)]
        let system = &mut System::new();
        #[cfg(not(windows))]
        let system = &mut self.system;
        let numeric = ProcessRefreshKind::nothing().with_memory();
        #[cfg(not(windows))]
        let numeric = numeric.with_cpu();
        system.refresh_processes_specifics(
            ProcessesToUpdate::Some(&inventory.tracked),
            true,
            numeric,
        );
        // The sampler itself must be in every successful walk. Failure to read
        // the process table must never turn the whole roster Off.
        system.process(Pid::from_u32(std::process::id()))?;
        let mut samples = HashMap::new();
        let mut next = HashMap::new();
        for pid in &inventory.tracked {
            let Some(process) = system.process(*pid) else {
                continue;
            };
            let id = pid.as_u32();
            if inventory.starts.get(&id) != Some(&process.start_time()) {
                continue;
            }
            let usage = counter(process).and_then(|now| {
                let old = self.baselines.get(&id).copied();
                if let Some(prev) = old {
                    if prev.born == now.born
                        && now.at.duration_since(prev.at) < sysinfo::MINIMUM_CPU_UPDATE_INTERVAL
                    {
                        next.insert(id, prev);
                        return None;
                    }
                }
                let usage = now.usage(old);
                next.insert(id, now);
                usage
            });
            samples.insert(
                id,
                ProcessSample {
                    cpu_usage: usage,
                    memory: process.memory(),
                    run_time: process.run_time(),
                },
            );
        }
        let snapshot = SystemProcessSnapshot {
            logical_cpu_count: self.logical_cpus,
            children_map: inventory.children.clone(),
            retired: inventory.retired.clone(),
            processes: Arc::new(samples),
            sys_refresh: Duration::ZERO,
            #[cfg(windows)]
            session_roots: self.markers.as_ref()?.roots.clone(),
            uncertain: HashSet::new(),
        };
        Some((snapshot, next))
    }

    fn discover(&mut self, key: Vec<AgentRoot>, sessions: &[String], discover: bool) -> Option<()> {
        let mut system = System::new();
        let kind = ProcessRefreshKind::nothing();
        #[cfg(windows)]
        let kind = if discover && !sessions.is_empty() {
            kind.with_cmd(sysinfo::UpdateKind::OnlyIfNotSet)
                .with_environ(sysinfo::UpdateKind::OnlyIfNotSet)
        } else {
            kind
        };
        #[cfg(not(windows))]
        let _ = (sessions, discover);
        #[cfg(windows)]
        let walk = process_walk()?;
        system.refresh_processes_specifics(ProcessesToUpdate::All, true, kind);
        let app = std::process::id();
        system.process(Pid::from_u32(app))?;
        if self.logical_cpus == 0 {
            system.refresh_cpu_list(sysinfo::CpuRefreshKind::nothing());
            self.logical_cpus = system.cpus().len().max(1);
        }
        #[cfg(windows)]
        {
            let fresh = discover.then(|| Markers {
                sessions: sessions.to_vec(),
                refreshed: Instant::now(),
                roots: discover_markers(&system, sessions),
            });
            let markers = fresh.as_ref().or(self.markers.as_ref())?;
            verify_walk(
                &system,
                self.inventory.as_ref(),
                &key,
                markers,
                walk,
                crate::utils::process::process_is_definitely_gone,
            )?;
            if fresh.is_some() {
                self.markers = fresh;
            }
        }
        let mut children = HashMap::<u32, Vec<u32>>::new();
        let start = |pid| {
            system
                .process(Pid::from_u32(pid))
                .map(|process| process.start_time())
        };
        for (pid, process) in system.processes() {
            if let Some(parent) = process.parent() {
                // A surviving orphan can still name a parent PID which has since been reused.
                if start(parent.as_u32()).is_none_or(|born| born <= process.start_time()) {
                    children
                        .entry(parent.as_u32())
                        .or_default()
                        .push(pid.as_u32());
                }
            }
        }
        let retired = self.bind_roots(&key, start);
        if let Some(old) = &self.inventory {
            for agent in &key {
                if !retired.contains(&agent.session) {
                    old.retain_survivors(agent, &mut children, start);
                }
            }
        }
        let mut tracked = collect_related_pids(Some(app), &[], &children);
        for agent in &key {
            if !retired.contains(&agent.session) {
                tracked.extend(collect_related_pids(agent.pid, &[], &children));
            }
        }
        #[cfg(windows)]
        if let Some(markers) = &mut self.markers {
            for roots in markers.roots.values_mut() {
                if !discover {
                    roots.retain(|pid| {
                        self.inventory
                            .as_ref()
                            .is_some_and(|old| old.starts.get(pid).copied() == start(*pid))
                    });
                }
                tracked.extend(collect_related_pids(None, roots, &children));
            }
        }
        let starts = tracked
            .iter()
            .filter_map(|&pid| start(pid).map(|born| (pid, born)))
            .collect();
        self.inventory = Some(Inventory {
            key,
            refreshed: Instant::now(),
            children: Arc::new(children),
            retired,
            starts,
            tracked: tracked.into_iter().map(Pid::from_u32).collect(),
        });
        Some(())
    }
}

impl SystemProcessSnapshot {
    /// Return whether a warm read lost its last evidence of a tree. A fresh
    /// structural row missing from the numeric read is a race, not proof of exit.
    fn qualify(&mut self, inventory: &Inventory, fresh: bool) -> bool {
        for root in &inventory.key {
            let Some(pid) = root.pid else { continue };
            if self.retired.contains(&root.session) || inventory.starts.get(&pid) == Some(&0) {
                self.uncertain.insert(root.session.clone());
                continue;
            }
            let related = self.related(root.pid, &root.session);
            let alive = related.iter().any(|id| self.processes.contains_key(id));
            let missing = related
                .iter()
                .any(|id| inventory.starts.contains_key(id) && !self.processes.contains_key(id));
            if !alive && !fresh && (missing || root.managed) {
                return true;
            }
            // Don't repeat a previous negative from cache or force a new
            // discovery every tick for a tree already known to be empty.
            if missing || (!alive && (root.managed || !fresh)) {
                self.uncertain.insert(root.session.clone());
            }
        }
        false
    }
}

#[cfg(windows)]
fn discover_markers(system: &System, sessions: &[String]) -> HashMap<String, Vec<u32>> {
    if sessions.is_empty() {
        return HashMap::new();
    }
    let markers = system
        .processes()
        .iter()
        .map(|(pid, process)| ProcessMarkerSnapshot {
            pid: pid.as_u32(),
            process_name: process.name().to_string_lossy().into_owned(),
            command_line: process
                .cmd()
                .iter()
                .map(|part| part.to_string_lossy())
                .collect::<Vec<_>>()
                .join(" "),
            environ: process
                .environ()
                .iter()
                .map(|entry| entry.to_string_lossy().into_owned())
                .collect(),
        })
        .collect::<Vec<_>>();
    discover_session_roots_from_process_markers(sessions, &markers)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn missing_first_observation_recovers_without_adopting_a_reused_pid() {
        let mut collector = Collector::default();
        let mut root = [AgentRoot {
            session: "agent".into(),
            pid: Some(7),
            generation: Some(1),
            managed: true,
        }];
        assert!(collector.bind_roots(&root, |_| None).is_empty());
        // The original child exited before we ever observed a start time.
        // A later PID hit alone cannot become the new baseline.
        root[0].managed = false;
        assert!(collector.bind_roots(&root, |_| Some(42)).contains("agent"));
        assert!(collector.roots.is_empty());
        root[0].managed = true;
        for start in [None, Some(0), Some(42), None, Some(42)] {
            assert!(collector.bind_roots(&root, |_| start).is_empty());
        }
        assert!(collector.bind_roots(&root, |_| Some(43)).contains("agent"));
        root[0].generation = Some(2);
        assert!(collector.bind_roots(&root, |_| Some(43)).is_empty());
    }

    #[derive(Clone, Copy)]
    enum Walk {
        #[cfg(windows)]
        Interrupted,
        #[cfg(windows)]
        MissingChild,
        #[cfg(windows)]
        Reparented,
        #[cfg(windows)]
        WrongParent,
        #[cfg(windows)]
        DetachedMarker,
        Complete,
    }

    #[tokio::test]
    async fn warm_empty_trees_share_one_check_before_persisting_off() {
        #[cfg(windows)]
        {
            check_warm_status(Walk::Interrupted).await;
            check_warm_status(Walk::MissingChild).await;
            check_warm_status(Walk::Reparented).await;
            check_warm_status(Walk::WrongParent).await;
            check_warm_status(Walk::DetachedMarker).await;
        }
        check_warm_status(Walk::Complete).await;
    }

    async fn check_warm_status(walk: Walk) {
        let complete = matches!(walk, Walk::Complete);
        let _home = crate::control::test_support::TestWardianHome::in_memory_async().await;
        let state = AppState::new();
        let late = u32::MAX;
        let empty = late - 1;
        for (session_id, pid) in [("late", late), ("empty", empty)] {
            wardian_core::db::upsert_agent(&wardian_core::db::AgentUpsert {
                session_id,
                session_name: session_id,
                description: "",
                agent_class: "Coder",
                provider: "mock",
                workspace: None,
                project: None,
                is_off: false,
                created_at: None,
            })
            .unwrap();
            let agent = super::super::tests::test_active_agent(
                session_id,
                "mock",
                "Processing...",
                Some(pid),
            );
            wardian_core::db::update_agent_status(session_id, "Processing...", Some(pid)).unwrap();
            state.agents.lock().await.insert(session_id.into(), agent);
        }
        let (metrics, follow_up) =
            collect_agent_metrics_with_sampler(&state, move |sampler, sessions, mut roots| {
                let mut collector = sampler.collector.try_lock().unwrap();
                roots
                    .iter_mut()
                    .find(|root| root.pid == Some(late))
                    .unwrap()
                    .managed = true;
                roots.sort_unstable();
                // Only the test process has a real resource row. The second
                // structural view reveals it as a surviving child of "late".
                let app = Pid::from_u32(std::process::id());
                let mut system = System::new();
                system.refresh_processes_specifics(
                    ProcessesToUpdate::Some(&[app]),
                    true,
                    ProcessRefreshKind::nothing(),
                );
                let birth = system.process(app).unwrap().start_time();
                collector.logical_cpus = 1;
                collector.inventory = Some(Inventory {
                    key: roots.clone(),
                    refreshed: Instant::now(),
                    children: Arc::default(),
                    starts: HashMap::from([(app.as_u32(), birth), (late, 1), (empty, 1)]),
                    tracked: vec![app, Pid::from_u32(late), Pid::from_u32(empty)],
                    retired: HashSet::new(),
                });
                #[cfg(windows)]
                {
                    collector.markers = Some(Markers {
                        sessions: sessions.clone(),
                        refreshed: Instant::now(),
                        roots: HashMap::new(),
                    });
                }
                #[cfg(windows)]
                if matches!(walk, Walk::Reparented) {
                    let old = collector.inventory.as_mut().unwrap();
                    old.children = Arc::new(HashMap::from([(empty, vec![empty - 1])]));
                    old.tracked.push(Pid::from_u32(empty - 1));
                    old.starts.insert(empty - 1, 1);
                }
                #[cfg(windows)]
                let discover = matches!(walk, Walk::DetachedMarker);
                #[cfg(not(windows))]
                let discover = false;
                #[cfg(windows)]
                if discover {
                    collector.markers.as_mut().unwrap().refreshed -= SESSION_ROOT_DISCOVERY_TTL;
                }
                let mut walks = 0;
                let sample =
                    collector.refresh_with(&sessions, &roots, |collector, _, _, markers| {
                        assert_eq!(markers, discover);
                        walks += 1;
                        #[cfg(windows)]
                        {
                            use winapi::shared::winerror::{ERROR_BAD_LENGTH, ERROR_NO_MORE_FILES};
                            let parent = system.process(app)?.parent().map_or(0, |p| p.as_u32());
                            // Both views include the app. The walk can still fail
                            // before a child, or sysinfo can omit that child.
                            let mut rows = [
                                Ok((
                                    app.as_u32(),
                                    parent ^ u32::from(matches!(walk, Walk::WrongParent)),
                                )),
                                match walk {
                                    Walk::Interrupted => Err(ERROR_BAD_LENGTH),
                                    Walk::MissingChild => Ok((empty - 1, empty)),
                                    Walk::WrongParent => Err(ERROR_NO_MORE_FILES),
                                    // Only an exited PID outside the owned trees is benign.
                                    Walk::Complete | Walk::Reparented | Walk::DetachedMarker => {
                                        Ok((empty - 1, 1))
                                    }
                                },
                                Err(ERROR_NO_MORE_FILES),
                            ]
                            .into_iter();
                            verify_walk(
                                &system,
                                collector.inventory.as_ref(),
                                &roots,
                                collector.markers.as_ref()?,
                                || rows.next().unwrap(),
                                |_| !matches!(walk, Walk::DetachedMarker),
                            )?;
                        }
                        let inventory = collector.inventory.as_mut()?;
                        inventory.starts.retain(|&pid, _| pid == app.as_u32());
                        inventory.children = Arc::new(HashMap::from([(late, vec![app.as_u32()])]));
                        Some(())
                    });
                assert_eq!(walks, 1);
                if complete {
                    assert!(sample.as_ref().unwrap().uncertain.is_empty());
                } else {
                    assert!(sample.is_none());
                    assert_eq!(collector.inventory.as_ref().unwrap().starts[&empty], 1);
                }
                sample
            })
            .await;
        for agent in state.agents.lock().await.values_mut() {
            agent.process_id = None;
        }
        assert!(follow_up.deferred.is_empty());
        for (session, status, pid) in [
            ("late", "Processing...", Some(i64::from(late))),
            if complete {
                ("empty", "Off", None)
            } else {
                ("empty", "Processing...", Some(i64::from(empty)))
            },
        ] {
            assert_eq!(
                metrics
                    .iter()
                    .find(|row| row.session_id == session)
                    .unwrap()
                    .current_status,
                status
            );
            let persisted = wardian_core::db::get_db_conn(|conn| {
                Ok(conn.query_row(
                    "SELECT last_status, last_pid FROM agents WHERE session_id = ?1",
                    [session],
                    |row| Ok((row.get::<_, String>(0)?, row.get::<_, Option<i64>>(1)?)),
                )?)
            })
            .unwrap();
            assert_eq!(persisted, (status.to_owned(), pid));
        }
    }

    #[test]
    fn unix_reparenting_keeps_only_the_same_runtimes_surviving_descendants() {
        let mut root = AgentRoot {
            session: "owner".into(),
            pid: Some(7),
            generation: Some(1),
            managed: true,
        };
        let old = Inventory {
            key: vec![root.clone()],
            refreshed: Instant::now(),
            children: Arc::new(HashMap::from([(7, vec![8]), (8, vec![9, 10])])),
            starts: HashMap::from([(7, 40), (8, 41), (9, 42), (10, 43)]),
            tracked: vec![],
            retired: HashSet::new(),
        };
        // The intermediate exits first. A subreaper adopts 9, but 10 is reused.
        let start = |pid| match pid {
            9 => Some(42),
            10 => Some(50),
            _ => None,
        };
        let mut children = HashMap::from([(1, vec![9, 10])]);
        old.retain_survivors(&root, &mut children, |pid| {
            if pid == 7 {
                Some(40)
            } else {
                start(pid)
            }
        });
        assert_eq!(children[&7], vec![9]);
        let old = Inventory {
            children: Arc::new(children),
            starts: HashMap::from([(7, 40), (9, 42)]),
            ..old
        };
        // A second rebuild after the root exits must still include 9.
        root.managed = false;
        let mut children = HashMap::from([(1, vec![9, 10])]);
        old.retain_survivors(&root, &mut children, start);
        assert_eq!(children[&7], vec![9]);
        let mut snapshot = SystemProcessSnapshot {
            children_map: Arc::new(children.clone()),
            retired: HashSet::new(),
            uncertain: HashSet::new(),
            processes: Arc::new(HashMap::from([(
                9,
                ProcessSample {
                    cpu_usage: None,
                    memory: 1,
                    run_time: 1,
                },
            )])),
            logical_cpu_count: 1,
            sys_refresh: Duration::ZERO,
            #[cfg(windows)]
            session_roots: HashMap::new(),
        };
        let rebuilt = Inventory {
            key: vec![root.clone()],
            children: snapshot.children_map.clone(),
            starts: HashMap::from([(9, 42)]),
            ..old
        };
        assert!(!snapshot.qualify(&rebuilt, true));
        assert!(!snapshot.uncertain.contains(&root.session));
        assert!(snapshot.related(root.pid, &root.session).contains(&9));
        assert_eq!(
            collect_app_process_pids(1, &[7], &children),
            BTreeSet::from([1, 10])
        );
        root.generation = Some(2);
        children.remove(&7);
        rebuilt.retain_survivors(&root, &mut children, start);
        assert!(!children.contains_key(&7));
    }

    #[test]
    fn cpu_warms_by_identity_and_requires_a_valid_interval() {
        let old = Counter {
            born: 1,
            cpu: Duration::from_millis(600),
            at: Instant::now(),
        };
        let now = Counter {
            cpu: Duration::from_millis(2100),
            at: old.at + Duration::from_secs(1),
            ..old
        };
        assert_eq!(old.usage(None), None);
        assert_eq!(old.usage(Some(old)), None);
        assert_eq!(Counter { born: 2, ..now }.usage(Some(old)), None);
        assert_eq!(
            Counter {
                cpu: Duration::ZERO,
                ..now
            }
            .usage(Some(old)),
            None
        );
        assert_eq!(normalize_cpu_usage(now.usage(Some(old)).unwrap(), 4), 37.5);
    }

    #[test]
    fn empty_startup_scopes_resources_to_the_app_and_reuses_topology() {
        let started = Instant::now();
        let state = AppState::default();
        let startup = started.elapsed();
        let sampler = &state.system_metrics;
        let mut collector = sampler.collector.try_lock().unwrap();
        assert!(collector.inventory.is_none());
        assert_eq!(collector.logical_cpus, 0);
        assert_eq!(sampler.app_metrics().memory_mb, 0.0);
        assert!(sampling::sample_processes(sampler.clone(), vec![], vec![]).is_none());

        // No session metadata. Read only structural rows plus the test process tree.
        let app = std::process::id();
        let cold = collector.refresh(&[], &[]).unwrap();
        let tracked = collect_related_pids(Some(app), &[], &cold.children_map);
        assert!(cold.processes.keys().all(|pid| tracked.contains(pid)));
        assert_eq!(cold.processes[&app].cpu_usage, None);
        assert!(cold.logical_cpu_count > 0);
        sampler.update_app(&cold, &[]);
        assert!(sampler.app_metrics().memory_mb > 0.0);
        // Advance the baseline, without sleeping or asserting relative wall time.
        for counter in collector.baselines.values_mut() {
            counter.at -= Duration::from_secs(1);
        }
        let warm = collector.refresh(&[], &[]).unwrap();
        assert!(Arc::ptr_eq(&cold.children_map, &warm.children_map));
        assert!(warm.processes[&app].cpu_usage.is_some());
        eprintln!(
            "startup={startup:?} cold={:?} tracked={:?} measured={} logical_cpus={}",
            cold.sys_refresh,
            warm.sys_refresh,
            warm.processes.len(),
            warm.logical_cpu_count
        );
    }

    #[cfg(windows)]
    #[test]
    fn changing_agent_process_id_does_not_force_marker_discovery() {
        let mut collector = Collector::default();
        let app = std::process::id();
        let sessions = vec![String::from("restored")];
        let first = collector.refresh(&[], &[]).unwrap();
        let markers = collector.markers.as_mut().unwrap();
        markers.sessions = sessions.clone();
        markers.roots.insert(sessions[0].clone(), vec![app]);
        let original = markers.refreshed;
        let root = AgentRoot {
            session: sessions[0].clone(),
            pid: Some(app),
            generation: Some(1),
            managed: true,
        };
        let second = collector
            .refresh(&sessions, std::slice::from_ref(&root))
            .unwrap();
        assert!(!Arc::ptr_eq(&first.children_map, &second.children_map));
        let new_root = AgentRoot {
            pid: Some(u32::MAX),
            ..root
        };
        let changed = collector.refresh(&sessions, &[new_root]).unwrap();
        assert_eq!(collector.markers.as_ref().unwrap().refreshed, original);
        assert_eq!(changed.session_roots[&sessions[0]], vec![app]);
        assert!(changed.processes.contains_key(&app));
    }
}
