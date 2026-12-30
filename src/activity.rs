use crate::ledger::{Activity, EndReason, Entry, Project, Session, Time};
use anyhow::{Result, anyhow};
use chrono::{TimeDelta, Timelike, Utc};
use pulse_ui::{Latest, egui::Context, native};
use std::{
    io,
    path::{Path, PathBuf},
    sync::{Arc, mpsc},
    thread::{self, JoinHandle},
    time::{Duration, Instant},
};
use windows_sys::Win32::{
    System::SystemInformation::GetTickCount64,
    UI::{
        Input::KeyboardAndMouse::{GetLastInputInfo, LASTINPUTINFO},
        WindowsAndMessaging::{GetForegroundWindow, GetWindowThreadProcessId},
    },
};

pub const JOURNAL: &str = "capture.json";

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Focus {
    Selected(String),
    Other,
    Idle,
    Unavailable,
}

struct Sample {
    now: Time,
    focus: Focus,
    idle: u32,
}

fn selected_name(allowed: &[String], basename: &str) -> Focus {
    let lower = basename.to_lowercase();
    allowed
        .iter()
        .find(|app| **app == lower)
        .map_or(Focus::Other, |app| Focus::Selected(app.clone()))
}

fn foreground(allowed: &[String]) -> Focus {
    let mut pid = 0;
    unsafe {
        let hwnd = GetForegroundWindow();
        if hwnd.is_null() || GetWindowThreadProcessId(hwnd, &mut pid) == 0 || pid == 0 {
            return Focus::Unavailable;
        }
    }
    let Some(path) = native::executable(pid) else {
        return Focus::Unavailable;
    };
    path.file_name()
        .and_then(|s| s.to_str())
        .map_or(Focus::Unavailable, |name| selected_name(allowed, name))
}

fn idle_seconds(now_ms: u32, last_ms: u32) -> u32 {
    now_ms.wrapping_sub(last_ms) / 1000
}

fn sample(allowed: &[String], cutoff: u32) -> Sample {
    let now = Utc::now().with_nanosecond(0).unwrap();
    let mut input = LASTINPUTINFO {
        cbSize: size_of::<LASTINPUTINFO>() as u32,
        dwTime: 0,
    };
    let idle = unsafe {
        if GetLastInputInfo(&mut input) == 0 {
            return Sample {
                now,
                focus: Focus::Unavailable,
                idle: 0,
            };
        }
        idle_seconds(GetTickCount64() as u32, input.dwTime)
    };
    let focus = if idle >= cutoff {
        Focus::Idle
    } else {
        foreground(allowed)
    };
    Sample { now, focus, idle }
}

#[derive(Debug)]
pub struct Live {
    pub focus: Focus,
    pub seconds: u64,
    pub pieces: usize,
    pub excluded: u64,
}

struct Active {
    app: String,
    start: Time,
    last: Time,
    quiet: u32,
}

impl Active {
    fn seconds(&self) -> u32 {
        (self.last - self.start).num_seconds() as u32
    }
}

struct Tracker {
    project: u64,
    rate: u64,
    billable: bool,
    session: Session,
    active: Option<Active>,
    seconds: u64,
    excluded: u64,
}

impl Tracker {
    fn new(id: u64, project: &Project, number: u64) -> Self {
        Self {
            project: id,
            rate: project.rate,
            billable: project.billable,
            session: Session {
                number,
                entries: vec![],
            },
            active: None,
            seconds: 0,
            excluded: 0,
        }
    }

    fn entry(&self, active: &Active, reason: EndReason, excluded: u32) -> Option<Entry> {
        if active.seconds() <= excluded {
            return None;
        }
        let end = active.last - TimeDelta::seconds(excluded.into());
        Some(Entry {
            project: self.project,
            rate: self.rate,
            billable: self.billable,
            reviewed: false,
            start: active.start,
            end,
            note: String::new(),
            invoice: None,
            activity: Some(Activity {
                app: active.app.clone(),
                reason,
                excluded,
                quiet_tail: if reason == EndReason::Idle {
                    0
                } else {
                    active.quiet.min(active.seconds())
                },
            }),
        })
    }

    fn close(&mut self, reason: EndReason, excluded: u32) {
        if let Some(active) = self.active.take() {
            self.excluded += u64::from(excluded);
            if let Some(entry) = self.entry(&active, reason, excluded) {
                self.seconds += entry.seconds();
                self.session.entries.push(entry);
            }
        }
    }

    fn observe(&mut self, sample: Sample, gap: bool) -> Live {
        if gap
            || self.active.as_ref().is_some_and(|a| {
                let dt = (sample.now - a.last).num_seconds();
                !(0..=4).contains(&dt) || sample.now - a.start > TimeDelta::days(1)
            })
        {
            self.close(EndReason::Gap, 0);
        }
        match &sample.focus {
            Focus::Idle => {
                let idle_since = sample.now - TimeDelta::seconds(i64::from(sample.idle));
                let excluded = self.active.as_ref().map_or(0, |a| {
                    (a.last - idle_since.max(a.start)).num_seconds().max(0) as u32
                });
                self.close(EndReason::Idle, excluded);
            }
            Focus::Selected(app) => {
                if self.active.as_ref().is_some_and(|a| a.app != *app) {
                    self.close(EndReason::Switch, 0);
                }
                let active = self.active.get_or_insert_with(|| Active {
                    start: sample.now,
                    last: sample.now,
                    app: app.clone(),
                    quiet: 0,
                });
                active.last = sample.now;
                active.quiet = sample.idle.min(active.seconds());
            }
            Focus::Other => self.close(EndReason::Switch, 0),
            Focus::Unavailable => self.close(EndReason::Gap, 0),
        }
        Live {
            focus: sample.focus,
            seconds: self.seconds + self.active.as_ref().map_or(0, |a| u64::from(a.seconds())),
            pieces: self.session.entries.len(),
            excluded: self.excluded,
        }
    }

    fn checkpoint(&self) -> Session {
        let mut saved = self.session.clone();
        if let Some(a) = &self.active
            && let Some(entry) = self.entry(a, EndReason::Interrupted, 0)
        {
            saved.entries.push(entry);
        }
        saved
    }
}

fn write_journal(path: &Path, session: &Session) -> io::Result<()> {
    pulse_ui::save(path, serde_json::to_vec(session)?)
}

pub struct Stopped {
    pub session: Session,
    pub message: Option<String>,
}

pub struct Monitor {
    pub updates: Arc<Latest<Live>>,
    stop: mpsc::Sender<()>,
    thread: Option<JoinHandle<Stopped>>,
}

impl Monitor {
    pub fn start(
        ctx: &Context,
        journal: PathBuf,
        number: u64,
        project_id: u64,
        project: Project,
        idle_minutes: u16,
        capacity: usize,
    ) -> Result<Self> {
        let updates = Latest::new(ctx);
        let send = updates.clone();
        let (stop, requests) = mpsc::channel();
        let mut tracker = Tracker::new(project_id, &project, number);
        write_journal(&journal, &tracker.session)?;
        let ctx = ctx.clone();
        let thread = thread::Builder::new()
            .name("Selected application timing".into())
            .spawn(move || {
                let begun = Instant::now();
                let mut previous = begun;
                let mut checkpoint = begun;
                let mut count = 0;
                let mut message = None;
                let cutoff = u32::from(idle_minutes) * 60;
                loop {
                    let gap = previous.elapsed() > Duration::from_secs(4);
                    previous = Instant::now();
                    let tick = sample(&project.apps, cutoff);
                    send.post(tracker.observe(tick, gap));
                    if tracker.session.entries.len() >= capacity
                        || begun.elapsed() >= Duration::from_secs(86400)
                    {
                        message =
                            Some("Timing stopped at the session or ledger limit.".to_string());
                        break;
                    }
                    if count != tracker.session.entries.len()
                        || (tracker.active.is_some()
                            && checkpoint.elapsed() >= Duration::from_secs(15))
                    {
                        if let Err(e) = write_journal(&journal, &tracker.checkpoint()) {
                            message = Some(format!("Checkpoint failed. Timing stopped: {e}"));
                            break;
                        }
                        checkpoint = Instant::now();
                        count = tracker.session.entries.len();
                    }
                    match requests.recv_timeout(Duration::from_secs(1)) {
                        Ok(()) | Err(mpsc::RecvTimeoutError::Disconnected) => break,
                        Err(mpsc::RecvTimeoutError::Timeout) => {}
                    }
                }
                tracker.close(EndReason::Stop, 0);
                if let Err(e) = write_journal(&journal, &tracker.session) {
                    message = Some(format!("Could not checkpoint the stopped session: {e}"));
                }
                ctx.request_repaint();
                Stopped {
                    session: tracker.session,
                    message,
                }
            })?;
        Ok(Self {
            updates,
            stop,
            thread: Some(thread),
        })
    }

    pub fn finished(&self) -> bool {
        self.thread.as_ref().is_none_or(|t| t.is_finished())
    }

    pub fn stop(mut self) -> Result<Stopped> {
        let _ = self.stop.send(());
        self.thread.take().unwrap().join().map_err(|_| {
            anyhow!("Timing stopped unexpectedly. Restart to recover the last checkpoint.")
        })
    }
}

impl Drop for Monitor {
    fn drop(&mut self) {
        if let Some(thread) = self.thread.take() {
            let _ = self.stop.send(());
            let _ = thread.join();
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use chrono::TimeZone;

    fn tracker() -> Tracker {
        let project = Project {
            client: "Client".into(),
            name: "Project".into(),
            rate: 8000,
            billable: true,
            apps: vec!["work.exe".into()],
        };
        Tracker::new(4, &project, 1)
    }

    fn tick(seconds: i64, focus: Focus, idle: u32) -> Sample {
        Sample {
            now: Utc.with_ymd_and_hms(2027, 12, 31, 23, 59, 55).unwrap()
                + TimeDelta::seconds(seconds),
            focus,
            idle,
        }
    }

    fn selected() -> Focus {
        Focus::Selected("work.exe".into())
    }

    #[test]
    fn foreground_allow_list_only_records_confirmed_intervals() {
        let allowed = vec!["work.exe".into()];
        assert_eq!(selected_name(&allowed, "WORK.EXE"), selected());
        assert_eq!(selected_name(&allowed, "notwork.exe"), Focus::Other);
        let mut t = tracker();
        t.observe(tick(0, Focus::Other, 0), false);
        t.observe(tick(1, selected(), 0), false);
        t.observe(tick(3, selected(), 1), false);
        t.observe(tick(4, Focus::Other, 0), false);
        t.observe(tick(5, selected(), 0), false);
        t.observe(tick(6, Focus::Unavailable, 0), false);
        assert_eq!(t.session.entries.len(), 1);
        let e = &t.session.entries[0];
        assert_eq!(e.seconds(), 2);
        assert_eq!(e.activity.as_ref().unwrap().quiet_tail, 1);
        assert!(!e.reviewed);
        assert_eq!(e.rate, 8000);
    }

    #[test]
    fn reaching_idle_limit_removes_the_entire_quiet_tail_then_restarts() {
        let mut t = tracker();
        for i in 0..65 {
            t.observe(tick(i, selected(), (i - 5).max(0) as u32), false);
        }
        let idle = t.observe(tick(65, Focus::Idle, 60), false);
        assert_eq!(idle.seconds, 5);
        assert_eq!(idle.excluded, 59);
        assert_eq!(
            t.session.entries[0].activity.as_ref().unwrap().reason,
            EndReason::Idle
        );
        t.observe(tick(68, selected(), 0), false);
        t.observe(tick(70, selected(), 0), false);
        t.close(EndReason::Stop, 0);
        assert_eq!(t.seconds, 7);
        assert_eq!(t.session.entries.len(), 2);
    }

    #[test]
    fn sleep_and_clock_reversal_do_not_charge_unobserved_time() {
        let mut t = tracker();
        for i in [0, 1, 3600, 3601, 3000, 3002] {
            t.observe(tick(i, selected(), 0), false);
        }
        let snapshot = t.checkpoint();
        assert_eq!(snapshot.entries.iter().map(Entry::seconds).sum::<u64>(), 4);
        assert_eq!(
            snapshot.entries[0].activity.as_ref().unwrap().reason,
            EndReason::Gap
        );
        assert_eq!(
            snapshot.entries[2].activity.as_ref().unwrap().reason,
            EndReason::Interrupted
        );
        assert_eq!(idle_seconds(600, u32::MAX - 499), 1);
    }
}
