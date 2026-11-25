//! The in-process scheduler (there is no WorkManager on the desktop). It decides when each pair runs:
//! - "sync now", a file change (after the watcher's quiet period), resume from sleep, network back;
//! - a periodic full check of every pair (the safety net behind the watcher);
//! - retries with exponential backoff after transient failures.
//!
//! One run per pair at a time (a trigger during a run means "run again afterwards"), at most `parallel` pairs at
//! once, and nothing while paused or (optionally) on a metered connection unless the user asked.

use std::collections::{HashMap, HashSet, VecDeque};
use std::sync::{Arc, Condvar, Mutex};
use std::thread::JoinHandle;
use std::time::{Duration, Instant, SystemTime};

use drivesync_core::SyncProgress;

use crate::runner::RunResult;

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum Trigger {
    /// The user asked: ignores pause-on-metered.
    User,
    /// The user confirmed a mass delete.
    ConfirmDeletes,
    FileChange,
    Periodic,
    Resume,
    /// The network came back after being down.
    NetworkBack,
    Retry,
    Startup,
}

impl Trigger {
    pub fn is_user(self) -> bool {
        matches!(self, Trigger::User | Trigger::ConfirmDeletes)
    }
}

/// What the scheduler needs from the outside world.
pub trait Host: Send + Sync {
    /// Enabled pair ids.
    fn pair_ids(&self) -> Vec<String>;
    fn run(
        &self,
        pair_id: &str,
        trigger: Trigger,
        progress: &(dyn Fn(SyncProgress) + Sync),
    ) -> RunResult;
    fn on_progress(&self, pair_id: &str, progress: Option<SyncProgress>);
    fn on_finished(&self, pair_id: &str, trigger: Trigger, result: &RunResult);
    /// Background runs are skipped while this is true (metered connection or low battery, with the setting on).
    fn background_blocked(&self) -> bool {
        false
    }
    /// A timed pause ran out (a catch-up on every pair has been requested).
    fn on_pause_ended(&self) {}
    fn interval(&self) -> Duration;
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct SchedulerConfig {
    pub parallel: usize,
    pub tick: Duration,
    pub first_retry: Duration,
    pub max_retry: Duration,
}

impl Default for SchedulerConfig {
    fn default() -> Self {
        SchedulerConfig {
            parallel: 2,
            tick: Duration::from_secs(1),
            first_retry: Duration::from_secs(60),
            max_retry: Duration::from_secs(30 * 60),
        }
    }
}

struct State {
    queue: VecDeque<(String, Trigger)>,
    running: HashSet<String>,
    again: HashMap<String, Trigger>,
    retry_at: HashMap<String, (Instant, u32)>,
    /// `Some(None)`: paused until resumed. Wall-clock time, so a pause "until 15:30" ends then even if the
    /// computer slept in between (the monotonic clock stops during suspend).
    paused_until: Option<Option<SystemTime>>,
    last_periodic: Instant,
    last_wall: SystemTime,
    last_mono: Instant,
    /// The computer is going to sleep: start nothing, not even user requests (they stay queued).
    held: bool,
    stop: bool,
}

pub struct Scheduler {
    host: Arc<dyn Host>,
    config: SchedulerConfig,
    state: Mutex<State>,
    wake: Condvar,
    threads: Mutex<Vec<JoinHandle<()>>>,
}

impl Scheduler {
    pub fn new(host: Arc<dyn Host>, config: SchedulerConfig) -> Arc<Scheduler> {
        Arc::new(Scheduler {
            host,
            config,
            state: Mutex::new(State {
                queue: VecDeque::new(),
                running: HashSet::new(),
                again: HashMap::new(),
                retry_at: HashMap::new(),
                paused_until: None,
                last_periodic: Instant::now(),
                last_wall: SystemTime::now(),
                last_mono: Instant::now(),
                held: false,
                stop: false,
            }),
            wake: Condvar::new(),
            threads: Mutex::default(),
        })
    }

    /// Starts the worker threads and the timer thread.
    pub fn start(self: &Arc<Self>) {
        let mut threads = self.threads.lock().unwrap();
        for i in 0..self.config.parallel.max(1) {
            let me = self.clone();
            threads.push(
                std::thread::Builder::new()
                    .name(format!("sync-worker-{i}"))
                    .spawn(move || me.worker())
                    .expect("thread"),
            );
        }
        let me = self.clone();
        threads.push(
            std::thread::Builder::new()
                .name("sync-timer".into())
                .spawn(move || me.timer())
                .expect("thread"),
        );
    }

    /// Stops accepting work and waits for running syncs to end (cancel them first to make that quick).
    pub fn shutdown(&self) {
        self.state.lock().unwrap().stop = true;
        self.wake.notify_all();
        for t in self.threads.lock().unwrap().drain(..) {
            let _ = t.join();
        }
    }

    pub fn request(&self, pair_id: &str, trigger: Trigger) {
        let mut s = self.state.lock().unwrap();
        if trigger.is_user() {
            s.retry_at.remove(pair_id);
        }
        if s.running.contains(pair_id) {
            // Single-flight: run once more after the current run, keeping the strongest reason.
            let keep = match s.again.get(pair_id) {
                Some(t) if t.is_user() => *t,
                _ => trigger,
            };
            s.again.insert(pair_id.to_string(), keep);
        } else if let Some(existing) = s.queue.iter_mut().find(|(p, _)| p == pair_id) {
            if trigger.is_user() && !existing.1.is_user() || trigger == Trigger::ConfirmDeletes {
                existing.1 = trigger;
            }
        } else {
            s.queue.push_back((pair_id.to_string(), trigger));
        }
        drop(s);
        self.wake.notify_all();
    }

    pub fn request_all(&self, trigger: Trigger) {
        for id in self.host.pair_ids() {
            self.request(&id, trigger);
        }
    }

    /// Pauses background syncing, until `until` or until [`Scheduler::resume`].
    pub fn pause(&self, until: Option<SystemTime>) {
        self.state.lock().unwrap().paused_until = Some(until);
    }

    pub fn resume(&self) {
        self.state.lock().unwrap().paused_until = None;
        self.request_all(Trigger::Resume);
    }

    pub fn is_paused(&self) -> bool {
        match self.state.lock().unwrap().paused_until {
            Some(None) => true,
            Some(Some(t)) => t > SystemTime::now(),
            None => false,
        }
    }

    /// When a timed pause ends; `None` when not paused or paused until resumed.
    pub fn paused_until(&self) -> Option<SystemTime> {
        self.state
            .lock()
            .unwrap()
            .paused_until
            .flatten()
            .filter(|t| *t > SystemTime::now())
    }

    /// When the next full check of every pair is due (the periodic safety net behind the watcher).
    pub fn next_periodic(&self) -> SystemTime {
        let last = self.state.lock().unwrap().last_periodic;
        let left = (last + self.host.interval()).saturating_duration_since(Instant::now());
        SystemTime::now() + left
    }

    /// Starts no new run until [`Scheduler::release`]; runs already going are left to the caller to cancel.
    pub fn hold(&self) {
        self.state.lock().unwrap().held = true;
    }

    pub fn release(&self) {
        self.state.lock().unwrap().held = false;
        self.wake.notify_all();
    }

    pub fn is_held(&self) -> bool {
        self.state.lock().unwrap().held
    }

    pub fn is_running(&self, pair_id: &str) -> bool {
        self.state.lock().unwrap().running.contains(pair_id)
    }

    pub fn running(&self) -> Vec<String> {
        self.state.lock().unwrap().running.iter().cloned().collect()
    }

    pub fn queued(&self) -> Vec<String> {
        self.state
            .lock()
            .unwrap()
            .queue
            .iter()
            .map(|(p, _)| p.clone())
            .collect()
    }

    fn next_job(&self) -> Option<(String, Trigger)> {
        let mut s = self.state.lock().unwrap();
        loop {
            if s.stop {
                return None;
            }
            if s.held {
                s = self
                    .wake
                    .wait_timeout(s, Duration::from_millis(500))
                    .unwrap()
                    .0;
                continue;
            }
            let paused = match s.paused_until {
                Some(None) => true,
                Some(Some(t)) => t > SystemTime::now(),
                None => false,
            };
            let blocked = self.host.background_blocked();
            let pick = s.queue.iter().position(|(p, t)| {
                !s.running.contains(p) && (t.is_user() || (!paused && !blocked))
            });
            if let Some(i) = pick {
                let job = s.queue.remove(i).expect("index");
                s.running.insert(job.0.clone());
                return Some(job);
            }
            s = self
                .wake
                .wait_timeout(s, Duration::from_millis(500))
                .unwrap()
                .0;
        }
    }

    fn worker(&self) {
        while let Some((pair_id, trigger)) = self.next_job() {
            let host = self.host.clone();
            let id = pair_id.clone();
            let progress = move |p: SyncProgress| host.on_progress(&id, Some(p));
            let result = self.host.run(&pair_id, trigger, &progress);
            self.host.on_progress(&pair_id, None);
            let mut s = self.state.lock().unwrap();
            s.running.remove(&pair_id);
            match &result {
                RunResult::Retry(_) => {
                    let attempt = s.retry_at.get(&pair_id).map(|(_, a)| a + 1).unwrap_or(0);
                    let delay = self
                        .config
                        .first_retry
                        .saturating_mul(1 << attempt.min(10))
                        .min(self.config.max_retry);
                    s.retry_at
                        .insert(pair_id.clone(), (Instant::now() + delay, attempt));
                }
                _ => {
                    s.retry_at.remove(&pair_id);
                }
            }
            if let Some(next) = s.again.remove(&pair_id)
                && result != RunResult::Cancelled
            {
                s.queue.push_back((pair_id.clone(), next));
            }
            drop(s);
            self.host.on_finished(&pair_id, trigger, &result);
            self.wake.notify_all();
        }
    }

    fn timer(&self) {
        loop {
            {
                let s = self.state.lock().unwrap();
                if s.stop {
                    return;
                }
                let _ = self.wake.wait_timeout(s, self.config.tick).unwrap();
            }
            let mut due: Vec<(String, Trigger)> = vec![];
            let mut pause_ended = false;
            {
                let mut s = self.state.lock().unwrap();
                if s.stop {
                    return;
                }
                if let Some(Some(t)) = s.paused_until
                    && t <= SystemTime::now()
                {
                    s.paused_until = None;
                    pause_ended = true;
                    due.extend(
                        self.host
                            .pair_ids()
                            .into_iter()
                            .map(|p| (p, Trigger::Resume)),
                    );
                }
                let now = Instant::now();
                // Resume from sleep: the wall clock jumped ahead of the monotonic clock (which stops in suspend
                // on Linux). Catch up on every pair.
                let wall = SystemTime::now()
                    .duration_since(s.last_wall)
                    .unwrap_or_default();
                let mono = now.duration_since(s.last_mono);
                if wall > mono + Duration::from_secs(120) {
                    s.last_periodic = now;
                    due.extend(
                        self.host
                            .pair_ids()
                            .into_iter()
                            .map(|p| (p, Trigger::Resume)),
                    );
                }
                s.last_wall = SystemTime::now();
                s.last_mono = now;
                if now.duration_since(s.last_periodic) >= self.host.interval() {
                    s.last_periodic = now;
                    due.extend(
                        self.host
                            .pair_ids()
                            .into_iter()
                            .map(|p| (p, Trigger::Periodic)),
                    );
                }
                let retries: Vec<String> = s
                    .retry_at
                    .iter()
                    .filter(|(_, (at, _))| *at <= now)
                    .map(|(p, _)| p.clone())
                    .collect();
                for p in retries {
                    if let Some(entry) = s.retry_at.get_mut(&p) {
                        entry.0 = now + Duration::from_secs(365 * 24 * 3600); // re-armed by the run's result
                    }
                    due.push((p, Trigger::Retry));
                }
            }
            for (p, t) in due {
                self.request(&p, t);
            }
            if pause_ended {
                self.host.on_pause_ended();
            }
        }
    }
}
