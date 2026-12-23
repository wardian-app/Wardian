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
            let current = start(pid).filter(|time| *time != 0);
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
        if due || discover {
            self.discover(key, sessions, discover)?;
        }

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
        self.baselines = next;
        Some(SystemProcessSnapshot {
            logical_cpu_count: self.logical_cpus,
            children_map: inventory.children.clone(),
            retired: inventory.retired.clone(),
            processes: Arc::new(samples),
            sys_refresh: started.elapsed(),
            #[cfg(windows)]
            session_roots: self.markers.as_ref()?.roots.clone(),
        })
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
        system.refresh_processes_specifics(ProcessesToUpdate::All, true, kind);
        let app = std::process::id();
        system.process(Pid::from_u32(app))?;
        if self.logical_cpus == 0 {
            system.refresh_cpu_list(sysinfo::CpuRefreshKind::nothing());
            self.logical_cpus = system.cpus().len().max(1);
        }
        #[cfg(windows)]
        if discover {
            self.markers = Some(Markers {
                sessions: sessions.to_vec(),
                refreshed: Instant::now(),
                roots: discover_markers(&system, sessions),
            });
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
        }];
        for start in [None, Some(0), Some(42), None, Some(42)] {
            assert!(collector.bind_roots(&root, |_| start).is_empty());
        }
        assert!(collector.bind_roots(&root, |_| Some(43)).contains("agent"));
        root[0].generation = Some(2);
        assert!(collector.bind_roots(&root, |_| Some(43)).is_empty());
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
