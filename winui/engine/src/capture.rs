use anyhow::{Result, anyhow};
use chrono::{TimeDelta, Timelike, Utc};
use rusty_hours_engine::ledger::{Activity, EndReason, Entry, Project, Session, Time, elapsed};
use serde_json::{Value, json};
use std::{
    path::{Path, PathBuf},
    sync::{Arc, Mutex, mpsc},
    thread::{self, JoinHandle},
    time::{Duration, Instant},
};
use windows_sys::Win32::{
    Foundation::CloseHandle,
    System::{
        SystemInformation::GetTickCount64,
        Threading::{OpenProcess, PROCESS_QUERY_LIMITED_INFORMATION, QueryFullProcessImageNameW},
    },
    UI::{
        Input::KeyboardAndMouse::{GetLastInputInfo, LASTINPUTINFO},
        WindowsAndMessaging::{GetForegroundWindow, GetWindowThreadProcessId},
    },
};

pub const JOURNAL: &str = "capture.json";

enum Focus {
    Selected(String),
    Other,
    Idle,
    Unavailable,
}

fn foreground(allowed: &[String]) -> Focus {
    let mut pid = 0;
    let mut path = vec![0_u16; 32768];
    let mut length = path.len() as u32;
    unsafe {
        let window = GetForegroundWindow();
        if window.is_null() || GetWindowThreadProcessId(window, &mut pid) == 0 || pid == 0 {
            return Focus::Unavailable;
        }
        let handle = OpenProcess(PROCESS_QUERY_LIMITED_INFORMATION, 0, pid);
        if handle.is_null() {
            return Focus::Unavailable;
        }
        let result = QueryFullProcessImageNameW(handle, 0, path.as_mut_ptr(), &mut length);
        CloseHandle(handle);
        if result == 0 {
            return Focus::Unavailable;
        }
    }
    let name = String::from_utf16_lossy(&path[..length as usize]);
    let base = name.rsplit('\\').next().unwrap_or("").to_lowercase();
    if allowed.contains(&base) {
        Focus::Selected(base)
    } else {
        Focus::Other
    }
}

fn sample(project: &Project, cutoff: u32) -> (Focus, u32) {
    let mut input = LASTINPUTINFO {
        cbSize: size_of::<LASTINPUTINFO>() as u32,
        dwTime: 0,
    };
    let idle = unsafe {
        if GetLastInputInfo(&mut input) == 0 {
            return (Focus::Unavailable, 0);
        }
        (GetTickCount64() as u32).wrapping_sub(input.dwTime) / 1000
    };
    (
        if idle >= cutoff {
            Focus::Idle
        } else {
            foreground(&project.apps)
        },
        idle,
    )
}

struct Interval {
    app: String,
    start: Time,
    last: Time,
    quiet: u32,
}

struct Tracker {
    session: Session,
    project_id: u64,
    project: Project,
    active: Option<Interval>,
    seconds: u64,
    excluded: u64,
}

impl Tracker {
    fn draft(&self, active: &Interval, reason: EndReason, excluded: u32) -> Option<Entry> {
        let end = active.last - TimeDelta::seconds(excluded.into());
        (end > active.start).then(|| Entry {
            project: self.project_id,
            start: active.start,
            end,
            note: String::new(),
            rate: self.project.rate,
            billable: self.project.billable,
            reviewed: false,
            invoice: None,
            activity: Some(Activity {
                app: active.app.clone(),
                reason,
                excluded,
                quiet_tail: if reason == EndReason::Idle {
                    0
                } else {
                    active.quiet
                },
            }),
        })
    }

    fn close(&mut self, reason: EndReason, excluded: u32) {
        self.excluded += u64::from(excluded);
        if let Some(active) = self.active.take()
            && let Some(entry) = self.draft(&active, reason, excluded)
        {
            self.seconds += entry.seconds();
            self.session.entries.push(entry);
        }
    }

    fn observe(&mut self, now: Time, focus: Focus, idle: u32, gap: bool) -> Value {
        if gap
            || self.active.as_ref().is_some_and(|a| {
                !(0..=4).contains(&(now - a.last).num_seconds())
                    || now - a.start > TimeDelta::days(1)
            })
        {
            self.close(EndReason::Gap, 0);
        }
        let state = match focus {
            Focus::Selected(app) => {
                if self.active.as_ref().is_some_and(|a| a.app != app) {
                    self.close(EndReason::Switch, 0);
                }
                let active = self.active.get_or_insert(Interval {
                    app,
                    start: now,
                    last: now,
                    quiet: 0,
                });
                active.last = now;
                active.quiet = idle.min((now - active.start).num_seconds() as u32);
                format!("Counting · {}", active.app)
            }
            Focus::Idle => {
                let since = now - TimeDelta::seconds(idle.into());
                let excluded = self.active.as_ref().map_or(0, |a| {
                    (a.last - since.max(a.start)).num_seconds().max(0) as u32
                });
                self.close(EndReason::Idle, excluded);
                "Paused · idle cutoff reached".into()
            }
            Focus::Other => {
                self.close(EndReason::Switch, 0);
                "Waiting for a selected application".into()
            }
            Focus::Unavailable => {
                self.close(EndReason::Gap, 0);
                "Paused · input or foreground unavailable".into()
            }
        };
        let open = self
            .active
            .as_ref()
            .map_or(0, |a| (a.last - a.start).num_seconds() as u64);
        json!({ "active": true, "elapsed": elapsed(self.seconds + open), "focus": state,
            "excluded": elapsed(self.excluded), "pieces": self.session.entries.len() })
    }

    fn checkpoint(&self, path: &Path) -> Result<()> {
        let mut session = self.session.clone();
        if let Some(active) = &self.active
            && let Some(entry) = self.draft(active, EndReason::Interrupted, 0)
        {
            session.entries.push(entry);
        }
        crate::store::save(path, serde_json::to_vec(&session)?)?;
        Ok(())
    }
}

pub struct Capture {
    live: Arc<Mutex<Value>>,
    stop: mpsc::Sender<()>,
    worker: Option<JoinHandle<(Session, String)>>,
}

impl Capture {
    pub fn start(
        journal: PathBuf,
        number: u64,
        project_id: u64,
        project: Project,
        cutoff: u32,
        capacity: usize,
    ) -> Result<Self> {
        let mut tracker = Tracker {
            session: Session {
                number,
                entries: vec![],
            },
            project_id,
            project,
            active: None,
            seconds: 0,
            excluded: 0,
        };
        tracker.checkpoint(&journal)?;
        let live = Arc::new(Mutex::new(
            json!({"active": true, "elapsed": "0:00:00", "focus": "Starting…",
            "excluded": "0:00:00", "pieces": 0}),
        ));
        let status = live.clone();
        let (stop, requests) = mpsc::channel();
        let worker = thread::Builder::new()
            .name("Hours selected app timer".into())
            .spawn(move || {
                let begun = Instant::now();
                let mut checkpoint = begun;
                let mut previous = begun;
                let mut notice = String::new();
                loop {
                    let gap = previous.elapsed() > Duration::from_secs(4);
                    previous = Instant::now();
                    let before = tracker.session.entries.len();
                    let (focus, idle) = sample(&tracker.project, cutoff);
                    let now = Utc::now().with_nanosecond(0).unwrap();
                    let update = tracker.observe(now, focus, idle, gap);
                    if let Ok(mut current) = status.lock() {
                        *current = update;
                    }
                    if tracker.session.entries.len() >= capacity
                        || begun.elapsed() >= Duration::from_secs(86400)
                    {
                        notice = "Timing stopped at the session or ledger limit.".into();
                        break;
                    }
                    if tracker.session.entries.len() != before
                        || (tracker.active.is_some()
                            && checkpoint.elapsed() >= Duration::from_secs(15))
                    {
                        if let Err(error) = tracker.checkpoint(&journal) {
                            notice =
                                format!("Timing stopped because checkpointing failed: {error}");
                            break;
                        }
                        checkpoint = Instant::now();
                    }
                    if !matches!(
                        requests.recv_timeout(Duration::from_secs(1)),
                        Err(mpsc::RecvTimeoutError::Timeout)
                    ) {
                        break;
                    }
                }
                tracker.close(EndReason::Stop, 0);
                if let Err(error) = tracker.checkpoint(&journal) {
                    notice = format!("Could not checkpoint stopped intervals: {error}");
                }
                (tracker.session, notice)
            })?;
        Ok(Self {
            live,
            stop,
            worker: Some(worker),
        })
    }

    pub fn status(&self) -> Result<Option<Value>> {
        if self.worker.as_ref().is_none_or(JoinHandle::is_finished) {
            return Ok(None);
        }
        Ok(Some(
            self.live
                .lock()
                .map_err(|_| anyhow!("Timing stopped unexpectedly."))?
                .clone(),
        ))
    }

    pub fn finish(mut self) -> Result<(Session, String)> {
        let _ = self.stop.send(());
        self.worker
            .take()
            .unwrap()
            .join()
            .map_err(|_| anyhow!("Restart Hours to recover the last checkpoint."))
    }
}

impl Drop for Capture {
    fn drop(&mut self) {
        if let Some(worker) = self.worker.take() {
            let _ = self.stop.send(());
            let _ = worker.join();
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn tracker() -> Tracker {
        Tracker {
            session: Session {
                number: 1,
                entries: vec![],
            },
            project_id: 1,
            project: Project {
                client: "Example".into(),
                name: "Testing".into(),
                rate: 7500,
                billable: true,
                apps: vec!["example.exe".into()],
            },
            active: None,
            seconds: 0,
            excluded: 0,
        }
    }

    fn tick(tracker: &mut Tracker, seconds: i64, focus: Focus, idle: u32) {
        tracker.observe(
            Time::from_timestamp(1_800_000_000 + seconds, 0).unwrap(),
            focus,
            idle,
            false,
        );
    }

    fn selected() -> Focus {
        Focus::Selected("example.exe".into())
    }

    #[test]
    fn switches_and_sleep_only_keep_confirmed_drafts() {
        let mut t = tracker();
        tick(&mut t, 0, Focus::Other, 0);
        for i in [1, 2, 4000, 4002] {
            tick(&mut t, i, selected(), 0);
        }
        tick(&mut t, 4003, Focus::Unavailable, 0);
        assert_eq!(t.seconds, 3);
        assert_eq!(t.session.entries.len(), 2);
        assert!(
            t.session
                .entries
                .iter()
                .all(|e| !e.reviewed && e.invoice.is_none())
        );
    }

    #[test]
    fn idle_cutoff_deducts_the_whole_quiet_tail() {
        let mut t = tracker();
        for i in 0..65 {
            tick(&mut t, i, selected(), (i - 5).max(0) as u32);
        }
        tick(&mut t, 65, Focus::Idle, 60);
        assert_eq!(t.seconds, 5);
        assert_eq!(t.excluded, 59);
        assert_eq!(
            t.session.entries[0].activity.as_ref().unwrap().quiet_tail,
            0
        );
    }
}
