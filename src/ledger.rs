use anyhow::{Context, Result, bail, ensure};
use chrono::{
    DateTime, Datelike, LocalResult, NaiveDate, NaiveDateTime, TimeDelta, TimeZone, Timelike, Utc,
};
use serde::{Deserialize, Serialize};
use std::{
    collections::{BTreeMap, BTreeSet},
    fmt::Display,
};

pub type Time = DateTime<Utc>;
const MAX_RATE: u64 = 100_000_000;
pub const MAX_ENTRIES: usize = 100_000;

pub fn parse_rate(text: &str) -> Result<u64> {
    let (whole, fraction) = text.trim().split_once('.').unwrap_or((text.trim(), ""));
    ensure!(
        !whole.is_empty()
            && whole.bytes().all(|x| x.is_ascii_digit())
            && fraction.len() <= 2
            && fraction.bytes().all(|x| x.is_ascii_digit()),
        "Use a non-negative hourly rate like 95 or 82.50."
    );
    let cents: u64 = format!("{whole}{fraction:0<2}")
        .parse()
        .context("Invalid hourly rate.")?;
    ensure!(cents <= MAX_RATE, "Maximum rate is 1,000,000.00.");
    Ok(cents)
}

pub fn money(cents: u64) -> String {
    format!("{}.{:02}", cents / 100, cents % 100)
}

pub fn elapsed(seconds: u64) -> String {
    format!(
        "{}:{:02}:{:02}",
        seconds / 3600,
        seconds / 60 % 60,
        seconds % 60
    )
}

pub fn amount(seconds: u64, rate: u64) -> u64 {
    (seconds * rate + 1800) / 3600
}

pub fn parse_time<T: TimeZone>(text: &str, zone: &T) -> Result<Time> {
    let wall = NaiveDateTime::parse_from_str(text.trim(), "%Y-%m-%d %H:%M:%S")
        .or_else(|_| NaiveDateTime::parse_from_str(text.trim(), "%Y-%m-%d %H:%M"))
        .context("Use a valid date and time: YYYY-MM-DD HH:MM[:SS].")?;
    ensure!(
        (1970..=2099).contains(&wall.year()),
        "Use a date between 1970 and 2099."
    );
    match zone.from_local_datetime(&wall) {
        LocalResult::Single(at) => Ok(at.to_utc()),
        LocalResult::Ambiguous(..) => {
            bail!("This local time occurs twice. Choose an unambiguous time.")
        }
        LocalResult::None => bail!("This local time does not exist. Check the clock change."),
    }
}

pub fn validate_text(name: &str, text: &str, max: usize, required: bool) -> Result<()> {
    ensure!(!required || !text.trim().is_empty(), "Enter {name}.");
    ensure!(
        !text.contains(char::is_control) && text.chars().count() <= max,
        "Use up to {max} characters for {name}."
    );
    Ok(())
}

pub fn apps(text: &str) -> Result<Vec<String>> {
    let mut selected = BTreeSet::new();
    for app in text
        .split([',', ';'])
        .map(str::trim)
        .filter(|x| !x.is_empty())
    {
        let app = app.to_lowercase();
        ensure!(
            app.ends_with(".exe")
                && app.len() > 4
                && app.chars().count() <= 150
                && !app.contains(['\\', '/', ':', '*', '?', '"', '<', '>', '|'])
                && !app.contains(char::is_control),
            "Enter executable names only, e.g. editor.exe, studio.exe. No paths or wildcards."
        );
        selected.insert(app);
        ensure!(
            selected.len() <= 24,
            "Select no more than 24 executables per project."
        );
    }
    Ok(selected.into_iter().collect())
}

#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct Settings {
    pub issuer: String,
    pub contact: String,
    pub terms: String,
    pub currency: String,
    pub due_days: u16,
    pub idle_minutes: u16,
}

impl Default for Settings {
    fn default() -> Self {
        Self {
            issuer: String::new(),
            contact: String::new(),
            terms: String::new(),
            currency: "USD".into(),
            due_days: 30,
            idle_minutes: 5,
        }
    }
}

impl Settings {
    pub fn validate(&self) -> Result<()> {
        validate_text("issuer", &self.issuer, 120, false)?;
        validate_text("contact", &self.contact, 200, false)?;
        validate_text("payment terms", &self.terms, 300, false)?;
        ensure!(
            self.currency.len() == 3 && self.currency.bytes().all(|b| b.is_ascii_uppercase()),
            "Use a three-letter currency code, e.g. USD or EUR."
        );
        ensure!(
            (1..=30).contains(&self.idle_minutes),
            "Idle limit must be 1–30 minutes."
        );
        ensure!(self.due_days <= 120, "Payment period must be 0–120 days.");
        Ok(())
    }
}

#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct Project {
    pub client: String,
    pub name: String,
    pub rate: u64,
    pub billable: bool,
    pub apps: Vec<String>,
}

impl Project {
    pub fn label(&self) -> String {
        format!("{}  •  {}", self.client, self.name)
    }

    pub fn validate(&self) -> Result<()> {
        validate_text("client", &self.client, 100, true)?;
        validate_text("project", &self.name, 100, true)?;
        ensure!(
            self.rate <= MAX_RATE && (self.rate > 0 || !self.billable),
            "Set a positive rate for billable work."
        );
        ensure!(
            apps(&self.apps.join(","))? == self.apps,
            "Use unique executable names."
        );
        Ok(())
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub enum EndReason {
    Switch,
    Idle,
    Stop,
    Gap,
    Interrupted,
}

#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct Activity {
    pub app: String,
    pub reason: EndReason,
    pub excluded: u32,
    pub quiet_tail: u32,
}

impl Activity {
    pub fn label(&self) -> String {
        let reason = match self.reason {
            EndReason::Switch => "focus changed",
            EndReason::Idle => "idle",
            EndReason::Stop => "stopped",
            EndReason::Gap => "clock or sampling gap",
            EndReason::Interrupted => "interrupted session",
        };
        let mut text = format!("{} • {reason}", self.app);
        if self.excluded > 0 {
            text.push_str(&format!(" • {}s excluded", self.excluded));
        }
        if self.quiet_tail > 0 {
            text.push_str(&format!(" • {}s quiet at end", self.quiet_tail));
        }
        text
    }
}

#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct Entry {
    pub project: u64,
    pub start: Time,
    pub end: Time,
    pub note: String,
    pub rate: u64,
    pub billable: bool,
    pub reviewed: bool,
    pub activity: Option<Activity>,
    pub invoice: Option<u64>,
}

impl Entry {
    pub fn validate(&self) -> Result<()> {
        ensure!(
            self.end > self.start && self.end - self.start <= TimeDelta::days(1),
            "End must follow start by no more than 24 elapsed hours. Split longer entries."
        );
        ensure!(
            self.start.nanosecond() == 0
                && self.end.nanosecond() == 0
                && (1969..=2100).contains(&self.start.year()),
            "Use whole seconds and a supported date."
        );
        ensure!(
            self.rate <= MAX_RATE && (self.rate > 0 || !self.billable),
            "Billable work needs a positive rate."
        );
        validate_text("work description", &self.note, 300, false)?;
        if let Some(a) = &self.activity {
            ensure!(
                a.quiet_tail as u64 <= self.seconds() && a.excluded <= 86_400,
                "Invalid idle adjustment."
            );
        }
        Ok(())
    }

    pub fn seconds(&self) -> u64 {
        (self.end - self.start).num_seconds().max(0) as u64
    }

    pub fn overlaps(&self, other: &Entry) -> bool {
        self.start < other.end && other.start < self.end
    }
}

#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct Session {
    pub number: u64,
    pub entries: Vec<Entry>,
}

#[derive(Clone, Debug, Serialize, Deserialize, PartialEq, Eq)]
pub struct Line {
    pub entry: u64,
    pub project: String,
    pub start: String,
    pub end: String,
    pub note: String,
    pub seconds: u64,
    pub rate: u64,
}

impl Line {
    pub fn cents(&self) -> u64 {
        amount(self.seconds, self.rate)
    }
}

#[derive(Clone, Debug, Serialize, Deserialize, PartialEq, Eq)]
pub struct Invoice {
    pub number: u64,
    pub issued: NaiveDate,
    pub due: NaiveDate,
    pub issuer: String,
    pub contact: String,
    pub client: String,
    pub terms: String,
    pub currency: String,
    pub lines: Vec<Line>,
}

impl Invoice {
    pub fn code(&self) -> String {
        format!("INV-{:05}", self.number)
    }
    pub fn total(&self) -> u64 {
        self.lines.iter().map(Line::cents).sum()
    }
    pub fn seconds(&self) -> u64 {
        self.lines.iter().map(|l| l.seconds).sum()
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Status {
    Review,
    Conflict(u64),
    NonBillable,
    Ready,
    Billed(u64),
}

impl Status {
    pub fn label(self) -> String {
        match self {
            Self::Review => "Needs review".to_string(),
            Self::Conflict(id) => format!("Overlaps #{id}"),
            Self::NonBillable => "Non-billable".to_string(),
            Self::Ready => "Ready".to_string(),
            Self::Billed(n) => format!("INV-{n:05}"),
        }
    }

    pub fn needs_review(self) -> bool {
        matches!(self, Self::Review | Self::Conflict(_))
    }
}

#[derive(Clone, Debug)]
pub struct Row {
    pub client: String,
    pub line: Line,
    pub billable: bool,
    pub status: Status,
}

impl Row {
    pub fn cents(&self) -> u64 {
        if matches!(self.status, Status::Ready | Status::Billed(_)) {
            self.line.cents()
        } else {
            0
        }
    }
}

#[derive(Clone, Debug)]
pub struct Period {
    pub from: NaiveDate,
    pub to: NaiveDate,
    pub client: Option<String>,
    pub billable_only: bool,
}

impl Period {
    pub fn validate(&self) -> Result<()> {
        ensure!(self.from <= self.to, "Start date must not follow end date.");
        ensure!(
            self.from.year() >= 1970 && self.to.year() <= 2099,
            "Use years 1970–2099."
        );
        Ok(())
    }
}

#[derive(Default, Clone, Debug, Serialize, Deserialize)]
pub struct Ledger {
    pub settings: Settings,
    pub projects: BTreeMap<u64, Project>,
    pub entries: BTreeMap<u64, Entry>,
    pub invoices: BTreeMap<u64, Invoice>,
    pub pending: Option<Invoice>,
    pub last_session: u64,
    last_id: u64,
}

impl Ledger {
    fn next_id(&mut self) -> u64 {
        self.last_id += 1;
        self.last_id
    }

    fn unlocked(&self) -> Result<()> {
        ensure!(self.pending.is_none(), "Finish the reserved invoice first.");
        Ok(())
    }

    pub fn validate(&self) -> Result<()> {
        self.settings.validate()?;
        ensure!(
            self.last_id < u64::MAX - MAX_ENTRIES as u64
                && self.last_session < u64::MAX - 1
                && self
                    .projects
                    .keys()
                    .chain(self.entries.keys())
                    .all(|&id| id > 0 && id <= self.last_id),
            "Invalid record IDs."
        );
        ensure!(
            self.entries.len() <= MAX_ENTRIES,
            "The local ledger is full."
        );
        for project in self.projects.values() {
            project.validate()?;
        }
        let mut billed = BTreeMap::new();
        for (&number, inv) in &self.invoices {
            ensure!(
                number == inv.number && number <= self.invoices.len() as u64 && number > 0,
                "Invalid invoice sequence."
            );
            self.check_lines(inv, Some(number))?;
            for line in &inv.lines {
                ensure!(
                    billed.insert(line.entry, number).is_none(),
                    "Duplicate billed entry."
                );
            }
        }
        for (&id, entry) in &self.entries {
            entry.validate()?;
            ensure!(
                self.projects.contains_key(&entry.project),
                "Unknown project in entry #{id}."
            );
            ensure!(
                entry.invoice == billed.get(&id).copied(),
                "Invoice reference mismatch for entry #{id}."
            );
        }
        if let Some(invoice) = &self.pending {
            self.check_lines(invoice, None)?;
        }
        Ok(())
    }

    pub fn project_in_use(&self, id: u64) -> bool {
        self.entries.values().any(|entry| entry.project == id)
    }

    pub fn set_project(&mut self, id: Option<u64>, project: Project) -> Result<u64> {
        self.unlocked()?;
        project.validate()?;
        ensure!(
            !self.projects.iter().any(|(&key, p)| Some(key) != id
                && p.client.eq_ignore_ascii_case(&project.client)
                && p.name.eq_ignore_ascii_case(&project.name)),
            "This client already has a project with that name."
        );
        if let Some(id) = id {
            let old = self.projects.get(&id).context("Unknown project")?;
            ensure!(
                !self.project_in_use(id)
                    || (old.name == project.name && old.client == project.client),
                "Client and project names are fixed once hours exist."
            );
        }
        let id = id.unwrap_or_else(|| self.next_id());
        self.projects.insert(id, project);
        Ok(id)
    }

    pub fn conflict(&self, id: Option<u64>, candidate: &Entry) -> Option<u64> {
        self.entries
            .iter()
            .find_map(|(&key, e)| (Some(key) != id && candidate.overlaps(e)).then_some(key))
    }

    pub fn conflicts(&self) -> BTreeMap<u64, u64> {
        let mut ordered: Vec<_> = self.entries.iter().collect();
        ordered.sort_by_key(|(_, entry)| entry.start);
        let mut active: Option<(u64, &Entry)> = None;
        let mut result = BTreeMap::new();
        for (&id, entry) in ordered {
            if let Some((previous, other)) = active
                && other.overlaps(entry)
            {
                result.entry(previous).or_insert(id);
                result.insert(id, previous);
            }
            if active.is_none_or(|(_, other)| other.end < entry.end) {
                active = Some((id, entry));
            }
        }
        result
    }

    pub fn set_entry(&mut self, id: Option<u64>, entry: Entry, now: Time) -> Result<u64> {
        self.unlocked()?;
        entry.validate()?;
        ensure!(entry.invoice.is_none(), "Cannot edit invoiced records.");
        ensure!(
            self.projects.contains_key(&entry.project),
            "Select a project."
        );
        if let Some(id) = id {
            let old = self.entries.get(&id).context("Unknown entry")?;
            ensure!(old.invoice.is_none(), "Invoiced entries are locked.");
        } else {
            ensure!(
                self.entries.len() < MAX_ENTRIES,
                "The local ledger is full."
            );
        }
        if entry.reviewed {
            ensure!(entry.end <= now, "Future time cannot be approved.");
            if let Some(other) = self.conflict(id, &entry) {
                bail!("Overlaps #{other}. Edit the times or save for review without approval.");
            }
        }
        let id = id.unwrap_or_else(|| self.next_id());
        self.entries.insert(id, entry);
        Ok(id)
    }

    pub fn remove_entry(&mut self, id: u64) -> Result<()> {
        self.unlocked()?;
        ensure!(
            self.entries
                .get(&id)
                .context("Unknown entry")?
                .invoice
                .is_none(),
            "Invoiced entries are locked."
        );
        self.entries.remove(&id);
        Ok(())
    }

    pub fn add_session(&mut self, session: &Session) -> Result<usize> {
        self.unlocked()?;
        if session.number <= self.last_session {
            return Ok(0);
        }
        ensure!(
            session.number == self.last_session + 1,
            "Session does not belong to this ledger."
        );
        ensure!(
            self.entries.len() + session.entries.len() <= MAX_ENTRIES,
            "The local ledger is full."
        );
        for entry in &session.entries {
            entry.validate()?;
            ensure!(
                entry.activity.is_some()
                    && !entry.reviewed
                    && entry.invoice.is_none()
                    && self.projects.contains_key(&entry.project),
                "Invalid captured entry."
            );
        }
        for entry in &session.entries {
            let id = self.next_id();
            self.entries.insert(id, entry.clone());
        }
        self.last_session = session.number;
        Ok(session.entries.len())
    }

    pub fn status(&self, id: u64, conflicts: &BTreeMap<u64, u64>) -> Status {
        let entry = &self.entries[&id];
        if let Some(no) = entry.invoice {
            Status::Billed(no)
        } else if let Some(other) = conflicts.get(&id) {
            Status::Conflict(*other)
        } else if !entry.reviewed {
            Status::Review
        } else if !entry.billable {
            Status::NonBillable
        } else {
            Status::Ready
        }
    }

    pub fn report<T: TimeZone>(&self, period: &Period, zone: &T) -> Result<Vec<Row>>
    where
        T::Offset: Display,
    {
        period.validate()?;
        let conflicts = self.conflicts();
        let mut items = Vec::new();
        for (&id, entry) in &self.entries {
            let project = &self.projects[&entry.project];
            let start = entry.start.with_timezone(zone);
            if !(period.from..=period.to).contains(&start.date_naive())
                || period.client.as_ref().is_some_and(|c| *c != project.client)
                || (period.billable_only && !entry.billable)
            {
                continue;
            }
            let fmt = "%Y-%m-%d %H:%M:%S %:z";
            let line = Line {
                entry: id,
                project: project.name.clone(),
                note: entry.note.clone(),
                start: start.format(fmt).to_string(),
                end: entry.end.with_timezone(zone).format(fmt).to_string(),
                seconds: entry.seconds(),
                rate: entry.rate,
            };
            items.push(Row {
                client: project.client.clone(),
                line,
                billable: entry.billable,
                status: self.status(id, &conflicts),
            });
        }
        items.sort_by_key(|r| self.entries[&r.line.entry].start);
        Ok(items)
    }

    pub fn invoice(&self, client: &str, rows: &[Row], issued: NaiveDate) -> Result<Invoice> {
        self.unlocked()?;
        ensure!(
            !self.settings.issuer.trim().is_empty(),
            "Set your invoice name in Settings first."
        );
        let lines: Vec<_> = rows
            .iter()
            .filter(|r| r.client == client && r.status == Status::Ready)
            .map(|r| r.line.clone())
            .collect();
        let invoice = Invoice {
            number: self.invoices.len() as u64 + 1,
            issued,
            due: issued
                .checked_add_signed(TimeDelta::days(self.settings.due_days.into()))
                .context("Invalid payment due date")?,
            issuer: self.settings.issuer.clone(),
            contact: self.settings.contact.clone(),
            client: client.to_owned(),
            terms: self.settings.terms.clone(),
            currency: self.settings.currency.clone(),
            lines,
        };
        self.check_lines(&invoice, None)?;
        ensure!(invoice.total() > 0, "Invoice total rounds to zero.");
        Ok(invoice)
    }

    fn check_lines(&self, invoice: &Invoice, billed: Option<u64>) -> Result<()> {
        ensure!(
            !invoice.lines.is_empty(),
            "No reviewed, unbilled hours in this selection."
        );
        ensure!(
            invoice.currency == self.settings.currency && invoice.due >= invoice.issued,
            "Invalid invoice terms."
        );
        let conflicts = if billed.is_none() {
            ensure!(
                invoice.number == self.invoices.len() as u64 + 1,
                "Invoice number already used."
            );
            self.conflicts()
        } else {
            BTreeMap::new()
        };
        let mut seen = BTreeSet::new();
        for line in &invoice.lines {
            let e = self
                .entries
                .get(&line.entry)
                .context("Missing invoice entry")?;
            let p = self.projects.get(&e.project).context("Missing project")?;
            ensure!(
                seen.insert(line.entry)
                    && e.invoice == billed
                    && e.billable
                    && e.reviewed
                    && !conflicts.contains_key(&line.entry)
                    && line.rate == e.rate
                    && line.seconds == e.seconds()
                    && line.note == e.note
                    && p.client == invoice.client
                    && p.name == line.project,
                "Invoice contains a duplicate, billed, edited or ineligible time entry."
            );
        }
        Ok(())
    }

    // A saved reservation survives a crash between file creation and recording
    // the billed IDs. Recovery can only re-export this same immutable invoice.
    pub fn issue(
        &mut self,
        invoice: Invoice,
        mut persist: impl FnMut(&Self) -> Result<()>,
        export: impl FnOnce(&Invoice) -> Result<()>,
    ) -> Result<()> {
        self.check_lines(&invoice, None)?;
        let recovering = self.pending.is_some();
        if let Some(reserved) = &self.pending {
            ensure!(*reserved == invoice, "A different invoice is reserved.");
        } else {
            let mut reserved = self.clone();
            reserved.pending = Some(invoice.clone());
            persist(&reserved)?;
            *self = reserved;
        }
        if let Err(error) = export(&invoice) {
            if !recovering {
                let mut rollback = self.clone();
                rollback.pending = None;
                persist(&rollback)?;
                *self = rollback;
            }
            return Err(error);
        }
        let mut completed = self.clone();
        completed.pending = None;
        for line in &invoice.lines {
            completed.entries.get_mut(&line.entry).unwrap().invoice = Some(invoice.number);
        }
        completed.invoices.insert(invoice.number, invoice);
        persist(&completed)?;
        *self = completed;
        Ok(())
    }
}

#[cfg(test)]
mod tests;
