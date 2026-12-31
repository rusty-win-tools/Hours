#[path = "capture.rs"]
mod capture;

use anyhow::{Context, Result, bail, ensure};
use capture::{Capture, JOURNAL};
use chrono::{Local, NaiveDate, TimeDelta, Timelike, Utc};
use rusty_hours_engine::{
    export,
    ledger::{
        Entry, Invoice, Ledger, MAX_ENTRIES, Period, Project, Row, Session, Settings, Status, Time,
        amount, apps, elapsed, money, parse_rate, parse_time,
    },
};
use serde::Deserialize;
use serde_json::{Value, json};
use std::{
    collections::BTreeSet,
    fs::{self, File, OpenOptions},
    os::windows::fs::{MetadataExt, OpenOptionsExt},
    path::{Component, Path, PathBuf},
};
use windows_sys::Win32::{
    Storage::FileSystem::{
        FILE_ATTRIBUTE_OFFLINE, FILE_ATTRIBUTE_REPARSE_POINT, FILE_FLAG_BACKUP_SEMANTICS,
        FILE_FLAG_OPEN_REPARSE_POINT, FILE_READ_ATTRIBUTES, FILE_SHARE_READ, FILE_SHARE_WRITE,
        GetDriveTypeW,
    },
    System::WindowsProgramming::{DRIVE_CDROM, DRIVE_FIXED, DRIVE_RAMDISK, DRIVE_REMOVABLE},
};

const PAGE_SIZE: usize = 100;

#[derive(Default)]
pub struct Engine {
    state: Option<Hours>,
}

struct Hours {
    _lock: File,
    folder: PathBuf,
    ledger: Ledger,
    saved: Option<Vec<u8>>,
    capture: Option<Capture>,
    recovery: Option<Session>,
    preview: Option<Invoice>,
    preview_id: u64,
}

#[derive(Deserialize)]
struct Range {
    from: NaiveDate,
    to: NaiveDate,
    client: Option<String>,
    billable_only: bool,
}

impl Range {
    fn rows(&self, ledger: &Ledger) -> Result<Vec<Row>> {
        ledger.report(
            &Period {
                from: self.from,
                to: self.to,
                client: self.client.clone(),
                billable_only: self.billable_only,
            },
            &Local,
        )
    }
}

#[derive(Deserialize)]
struct EntryInput {
    id: Option<u64>,
    project: u64,
    start: String,
    end: String,
    note: String,
    rate: String,
    billable: bool,
}

impl EntryInput {
    fn parse(&self, ledger: &Ledger, reviewed: bool) -> Result<Entry> {
        ensure!(
            ledger.projects.contains_key(&self.project),
            "Select a project."
        );
        let existing = self
            .id
            .map(|key| ledger.entries.get(&key).context("Unknown entry"))
            .transpose()?;
        ensure!(
            existing.is_none_or(|e| e.invoice.is_none()),
            "Invoiced entries are locked."
        );
        let parse = |text: &str, prior: Option<Time>| {
            if let Some(time) = prior
                && text.trim() == local(time)
            {
                return Ok(time);
            }
            parse_time(text, &Local)
        };
        let start = parse(&self.start, existing.map(|e| e.start))?;
        let end = parse(&self.end, existing.map(|e| e.end))?;
        let mut activity = existing.and_then(|e| e.activity.clone());
        if let Some(info) = &mut activity
            && existing.is_some_and(|e| e.start != start || e.end != end)
        {
            info.quiet_tail = 0;
        }
        let entry = Entry {
            project: self.project,
            start,
            end,
            note: self.note.trim().into(),
            rate: parse_rate(&self.rate)?,
            billable: self.billable,
            reviewed,
            activity,
            invoice: None,
        };
        entry.validate()?;
        Ok(entry)
    }
}

#[derive(Deserialize)]
#[serde(tag = "op", rename_all = "snake_case")]
enum Command {
    Load,
    AppNames {
        paths: Vec<PathBuf>,
        existing: String,
    },
    Project {
        id: Option<u64>,
        client: String,
        name: String,
        rate: String,
        billable: bool,
        apps: String,
    },
    RemoveProject {
        id: u64,
    },
    Settings {
        settings: Settings,
    },
    Entry {
        entry: EntryInput,
        reviewed: bool,
    },
    Inspect {
        entry: EntryInput,
    },
    FindEntry {
        id: u64,
    },
    RemoveEntry {
        id: u64,
    },
    Review {
        query: String,
        filter: String,
        page: usize,
    },
    Sheet {
        range: Range,
        page: usize,
    },
    Csv {
        range: Range,
        path: PathBuf,
    },
    Preview {
        range: Range,
    },
    Invoice {
        number: u64,
    },
    Issue {
        number: u64,
        preview_id: u64,
        confirmed: bool,
        path: PathBuf,
    },
    Copy {
        number: u64,
        path: PathBuf,
    },
    Start {
        project: u64,
        confirmed: bool,
    },
    Live,
    Stop,
    Recover,
}

fn read(path: &Path) -> Result<Option<Vec<u8>>> {
    match fs::read(path) {
        Ok(bytes) => Ok(Some(bytes)),
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => Ok(None),
        Err(e) => Err(e.into()),
    }
}

fn persist(folder: &Path, saved: &mut Option<Vec<u8>>, ledger: &Ledger) -> Result<()> {
    ledger.validate()?;
    let path = folder.join("hours.json");
    ensure!(
        read(&path)? == *saved,
        "The ledger changed outside Hours. Reopen Hours to reload it."
    );
    let bytes = serde_json::to_vec(ledger)?;
    crate::store::save(&path, &bytes)?;
    *saved = Some(bytes);
    Ok(())
}

fn local(at: Time) -> String {
    at.with_timezone(&Local)
        .format("%Y-%m-%d %H:%M:%S")
        .to_string()
}

fn local_file(path: &Path) -> bool {
    crate::store::local(path)
        && path.as_os_str().as_encoded_bytes().get(2) == Some(&b'\\')
        && !path.components().any(|part| part == Component::ParentDir)
        && path.components().count() <= 132
}

const UNAVAILABLE: u32 = FILE_ATTRIBUTE_OFFLINE | FILE_ATTRIBUTE_REPARSE_POINT;

fn local_folders(path: &Path) -> Result<Vec<File>> {
    ensure!(local_file(path), "Choose a local file.");
    let drive = [u16::from(path.as_os_str().as_encoded_bytes()[0]), 58, 92, 0];
    ensure!(
        matches!(
            unsafe { GetDriveTypeW(drive.as_ptr()) },
            DRIVE_FIXED | DRIVE_REMOVABLE | DRIVE_CDROM | DRIVE_RAMDISK
        ),
        "Choose a local drive."
    );
    let parents: Vec<_> = path.ancestors().skip(1).collect();
    parents
        .into_iter()
        .rev()
        .map(|parent| {
            let dir = File::options()
                .access_mode(FILE_READ_ATTRIBUTES)
                .share_mode(FILE_SHARE_READ | FILE_SHARE_WRITE)
                .custom_flags(FILE_FLAG_BACKUP_SEMANTICS | FILE_FLAG_OPEN_REPARSE_POINT)
                .open(parent)?;
            let info = dir.metadata()?;
            ensure!(
                info.is_dir() && info.file_attributes() & UNAVAILABLE == 0,
                "Choose available files outside linked folders."
            );
            Ok(dir)
        })
        .collect()
}

fn app_names(paths: &[PathBuf], existing: &str) -> Result<String> {
    ensure!(
        (1..=24).contains(&paths.len()),
        "Choose 1–24 local .exe files."
    );
    let mut names = existing.to_string();
    for path in paths {
        let name = path
            .file_name()
            .and_then(|s| s.to_str())
            .context("Choose local executable names without list separators.")?;
        ensure!(
            local_file(path)
                && !name.contains([',', ';'])
                && name.trim() == name
                && path
                    .extension()
                    .is_some_and(|ext| ext.eq_ignore_ascii_case("exe")),
            "Choose local executable names without list separators."
        );
        names.push(',');
        names.push_str(name);
    }
    let names = apps(&names)?;
    for path in paths {
        let _folders = local_folders(path)?;
        // Timing is by basename only. Never read, parse or launch a selected executable.
        let info = fs::symlink_metadata(path)?;
        ensure!(
            info.is_file() && info.len() > 0 && info.file_attributes() & UNAVAILABLE == 0,
            "Choose non-empty local .exe files, not folders or links."
        );
    }
    Ok(names.join(", "))
}

fn inspection(ledger: &Ledger, id: Option<u64>, entry: &Entry, now: Time) -> Value {
    let cost = if entry.billable {
        amount(entry.seconds(), entry.rate)
    } else {
        0
    };
    let (approve, message) = if let Some(other) = ledger.conflict(id, entry) {
        let overlap = &ledger.entries[&other];
        (
            false,
            format!(
                "Overlaps #{other}: {} – {}. Adjust the times or save a draft.",
                local(overlap.start),
                local(overlap.end)
            ),
        )
    } else if entry.end > now {
        (false, "Future time can only be saved as a draft.".into())
    } else {
        (
            true,
            format!(
                "{}   ·   {} {}   ·   No overlap",
                elapsed(entry.seconds()),
                ledger.settings.currency,
                money(cost)
            ),
        )
    };
    json!({"approve": approve, "message": message})
}

fn edit(ledger: &mut Ledger, op: Command) -> Result<()> {
    match op {
        Command::Settings { mut settings } => {
            settings.currency = settings.currency.trim().to_ascii_uppercase();
            settings.validate()?;
            ensure!(
                ledger.projects.is_empty() || ledger.settings.currency == settings.currency,
                "Currency is fixed while projects exist."
            );
            ledger.settings = settings;
        }
        Command::Project {
            id,
            client,
            name,
            rate,
            billable,
            apps: selected,
        } => {
            ledger.set_project(
                id,
                Project {
                    client: client.trim().into(),
                    name: name.trim().into(),
                    rate: parse_rate(&rate)?,
                    billable,
                    apps: apps(&selected)?,
                },
            )?;
        }
        Command::RemoveProject { id } => {
            ensure!(
                !ledger.project_in_use(id),
                "Projects with time entries cannot be removed."
            );
            ledger.projects.remove(&id).context("Select a project.")?;
        }
        Command::Entry { entry, reviewed } => {
            ledger.set_entry(entry.id, entry.parse(ledger, reviewed)?, Utc::now())?;
        }
        Command::RemoveEntry { id } => ledger.remove_entry(id)?,
        _ => bail!("Expected a ledger edit."),
    }
    Ok(())
}

fn entry_details(ledger: &Ledger, id: u64, entry: &Entry, status: Status) -> Value {
    let tail = entry.activity.as_ref().map_or(0, |a| a.quiet_tail);
    let trim = (tail > 0 && u64::from(tail) < entry.seconds())
        .then(|| local(entry.end - TimeDelta::seconds(i64::from(tail))));
    json!({
        "id": id, "project": entry.project, "start": local(entry.start), "end": local(entry.end),
        "note": entry.note, "rate": money(entry.rate), "billable": entry.billable, "reviewed": entry.reviewed,
        "activity": entry.activity.as_ref().map(|info| info.label()), "trim": trim, "invoice": entry.invoice,
        "overlap": match status { Status::Conflict(other) => Some(other), _ => None },
        "all_quiet": u64::from(tail) == entry.seconds(),
        "label": format!("#{id}   ·   {}   ·   {}   ·   {}", status.label(), elapsed(entry.seconds()),
            ledger.projects[&entry.project].label()),
    })
}

fn review(ledger: &Ledger, query: &str, filter: &str, page: usize) -> Value {
    let conflicts = ledger.conflicts();
    let query = query.trim().to_lowercase();
    let mut matches: Vec<_> = ledger
        .entries
        .iter()
        .filter(|(id, entry)| {
            let status = ledger.status(**id, &conflicts);
            let show = match filter {
                "Needs review" => status.needs_review(),
                "Ready" => status == Status::Ready,
                "Billed" => matches!(status, Status::Billed(_)),
                _ => true,
            };
            let project = &ledger.projects[&entry.project];
            show && (query.is_empty()
                || format!(
                    "#{id} {} {} {}",
                    project.label(),
                    entry.note,
                    entry
                        .activity
                        .as_ref()
                        .map(|a| a.app.as_str())
                        .unwrap_or("")
                )
                .to_lowercase()
                .contains(&query))
        })
        .collect();
    matches.sort_by_key(|(_, entry)| std::cmp::Reverse(entry.start));
    let total = matches.len();
    let page = page.min(total.saturating_sub(1) / PAGE_SIZE);
    let items = matches
        .into_iter()
        .skip(page * PAGE_SIZE)
        .take(PAGE_SIZE)
        .map(|(&id, entry)| entry_details(ledger, id, entry, ledger.status(id, &conflicts)))
        .collect::<Vec<_>>();
    json!({"items": items, "total": total, "page": page, "more": total > (page + 1) * PAGE_SIZE})
}

fn sheet(rows: &[Row], currency: &str, page: usize) -> Value {
    let page = page.min(rows.len().saturating_sub(1) / PAGE_SIZE);
    let mut seconds = 0;
    let mut ready = 0;
    let mut ready_seconds = 0;
    let mut billed = 0;
    let mut pending = 0;
    for row in rows {
        seconds += row.line.seconds;
        match row.status {
            Status::Ready => {
                ready += row.cents();
                ready_seconds += row.line.seconds;
            }
            Status::Billed(_) => billed += row.cents(),
            Status::Review | Status::Conflict(_) => pending += 1,
            Status::NonBillable => {}
        }
    }
    let labels = rows
        .iter()
        .skip(page * PAGE_SIZE)
        .take(PAGE_SIZE)
        .map(|row| {
            let line = &row.line;
            let label = format!(
                "#{}  ·  {} / {}  ·  {}  ·  {} at {}/h  ·  {currency} {}\n{} – {}   {}",
                line.entry,
                row.client,
                line.project,
                row.status.label(),
                elapsed(line.seconds),
                money(line.rate),
                money(row.cents()),
                line.start,
                line.end,
                line.note
            );
            json!({"id": line.entry, "label": label})
        })
        .collect::<Vec<_>>();
    json!({"items": labels, "total": rows.len(), "page": page, "more": rows.len() > (page + 1) * PAGE_SIZE,
        "can_bill": ready > 0, "summary": format!("{} total   ·   Ready {} / {currency} {}   ·   Billed {currency} {}   ·   {pending} need review",
            elapsed(seconds), elapsed(ready_seconds), money(ready), money(billed))})
}

fn invoice_label(invoice: &Invoice) -> String {
    format!(
        "{}   ·   {}   ·   {} {}   ·   Due {}",
        invoice.code(),
        invoice.client,
        invoice.currency,
        money(invoice.total()),
        invoice.due
    )
}

fn invoice_details(invoice: &Invoice) -> Value {
    let lines = invoice
        .lines
        .iter()
        .map(|line| {
            format!(
                "#{} · {} · {} at {}/h · {} {}\n{} – {}   {}",
                line.entry,
                line.project,
                elapsed(line.seconds),
                money(line.rate),
                invoice.currency,
                money(line.cents()),
                line.start,
                line.end,
                line.note
            )
        })
        .collect::<Vec<_>>();
    json!({"number": invoice.number, "code": invoice.code(), "label": invoice_label(invoice),
        "issuer": invoice.issuer, "contact": invoice.contact, "terms": invoice.terms,
        "issued": invoice.issued, "elapsed": elapsed(invoice.seconds()), "lines": lines})
}

fn write_invoice(path: &Path, invoice: &Invoice) -> Result<()> {
    let _folders = local_folders(path)?;
    export::write_new(path, "html", export::invoice(invoice).as_bytes())
        .context("Choose a new HTML filename. Existing files are not replaced.")
}

impl Hours {
    fn load() -> Result<Self> {
        Self::open(crate::data_dir()?)
    }

    fn open(folder: PathBuf) -> Result<Self> {
        let lock = OpenOptions::new()
            .read(true)
            .write(true)
            .create(true)
            .truncate(false)
            .share_mode(0)
            .open(folder.join("ledger.lock"))
            .context("Close any other Hours preview window first")?;
        let saved = read(&folder.join("hours.json"))?;
        let ledger: Ledger = saved
            .as_deref()
            .map(serde_json::from_slice)
            .transpose()
            .context("Could not parse hours.json")?
            .unwrap_or_default();
        ledger.validate()?;
        let recovery: Option<Session> = read(&folder.join(JOURNAL))?
            .as_deref()
            .map(serde_json::from_slice)
            .transpose()
            .context("Could not read the timing checkpoint")?;
        let recovery = recovery.filter(|s| s.number > ledger.last_session);
        if let Some(session) = &recovery {
            ledger.clone().add_session(session)?;
        }
        Ok(Self {
            _lock: lock,
            folder,
            ledger,
            saved,
            capture: None,
            recovery,
            preview: None,
            preview_id: 0,
        })
    }

    fn summary(&self, notice: &str) -> Value {
        let ledger = &self.ledger;
        let used: BTreeSet<_> = ledger.entries.values().map(|e| e.project).collect();
        let projects = ledger.projects.iter().map(|(id, p)| json!({
            "id": id, "label": p.label(), "client": p.client, "name": p.name, "rate": money(p.rate),
            "billable": p.billable, "apps": p.apps.join(", "), "used": used.contains(id)
        })).collect::<Vec<_>>();
        let conflicts = ledger.conflicts();
        let pending = ledger
            .entries
            .keys()
            .filter(|&&id| ledger.status(id, &conflicts).needs_review())
            .count();
        let invoices = ledger
            .invoices
            .values()
            .rev()
            .map(|inv| {
                json!({
                    "number": inv.number, "label": format!("{}\nIssued {}   ·   {} entries   ·   {}",
                        invoice_label(inv), inv.issued, inv.lines.len(), elapsed(inv.seconds()))
                })
            })
            .collect::<Vec<_>>();
        let now = Utc::now().with_nanosecond(0).unwrap();
        json!({"settings": ledger.settings, "projects": projects, "invoices": invoices, "needs_review": pending,
            "reserved": ledger.pending.as_ref().map(invoice_details),
            "recovery": self.recovery.as_ref().map(|s| s.entries.len()),
            "active": self.capture.is_some(), "notice": notice,
            "default_start": local(now - TimeDelta::minutes(30)), "default_end": local(now)})
    }

    fn commit(&mut self, ledger: Ledger) -> Result<()> {
        persist(&self.folder, &mut self.saved, &ledger)?;
        self.ledger = ledger;
        self.preview = None;
        Ok(())
    }

    fn recover(&mut self) -> Result<usize> {
        let session = self
            .recovery
            .as_ref()
            .context("No timing session to recover.")?;
        let mut updated = self.ledger.clone();
        let count = updated.add_session(session)?;
        self.commit(updated)?;
        self.recovery = None;
        let _ = fs::remove_file(self.folder.join(JOURNAL));
        Ok(count)
    }

    fn stop(&mut self) -> Result<String> {
        let capture = self.capture.take().context("Timing is already off.")?;
        let (session, message) = capture.finish()?;
        self.recovery = Some(session);
        let count = self.recover()?;
        Ok(format!(
            "Timing off. {count} intervals saved as drafts. {message}"
        ))
    }

    fn handle(&mut self, op: Command) -> Result<Value> {
        match op {
            Command::Load => return Ok(self.summary("")),
            Command::Live => {
                if let Some(capture) = &self.capture {
                    if let Some(status) = capture.status()? {
                        return Ok(status);
                    }
                    let notice = self.stop()?;
                    return Ok(self.summary(&notice));
                }
                return Ok(self.summary("Timing is off."));
            }
            Command::Stop => {
                let notice = self.stop()?;
                return Ok(self.summary(&notice));
            }
            Command::Recover => {
                let count = self.recover()?;
                return Ok(self.summary(&format!("{count} intervals recovered for review.")));
            }
            Command::Issue {
                path,
                number,
                preview_id,
                confirmed,
            } => {
                ensure!(
                    confirmed && self.capture.is_none() && self.recovery.is_none(),
                    "Review the invoice and confirm first."
                );
                let invoice = self
                    .ledger
                    .pending
                    .as_ref()
                    .or(self.preview.as_ref())
                    .context("Preview the invoice first.")?;
                // All unissued selections share a number. Bind confirmation to the
                // reviewed lines too, with zero reserved for an on-disk recovery.
                let expected_id = if self.ledger.pending.is_some() {
                    0
                } else {
                    self.preview_id
                };
                ensure!(
                    invoice.number == number && preview_id == expected_id,
                    "The selected invoice changed. Review the current invoice first."
                );
                self.ledger.issue(
                    invoice.clone(),
                    |ledger| persist(&self.folder, &mut self.saved, ledger),
                    |invoice| write_invoice(&path, invoice),
                )?;
                self.preview = None;
                return Ok(self.summary("Invoice saved. Its entries are now locked."));
            }
            _ => {}
        }
        ensure!(self.capture.is_none(), "Stop timing before making changes.");
        ensure!(
            self.recovery.is_none(),
            "Recover the interrupted timing session first."
        );
        ensure!(
            self.ledger.pending.is_none(),
            "Finish the reserved invoice first."
        );
        match op {
            Command::AppNames { paths, existing } => Ok(json!(app_names(&paths, &existing)?)),
            Command::Inspect { entry } => Ok(inspection(
                &self.ledger,
                entry.id,
                &entry.parse(&self.ledger, false)?,
                Utc::now(),
            )),
            Command::FindEntry { id } => {
                let entry = self
                    .ledger
                    .entries
                    .get(&id)
                    .context("That entry is no longer available.")?;
                Ok(entry_details(
                    &self.ledger,
                    id,
                    entry,
                    self.ledger.status(id, &self.ledger.conflicts()),
                ))
            }
            Command::Review {
                query,
                filter,
                page,
            } => Ok(review(&self.ledger, &query, &filter, page)),
            Command::Sheet { range, page } => Ok(sheet(
                &range.rows(&self.ledger)?,
                &self.ledger.settings.currency,
                page,
            )),
            Command::Csv { range, path } => {
                let _folders = local_folders(&path)?;
                let bytes =
                    export::timesheet(&range.rows(&self.ledger)?, &self.ledger.settings.currency)?;
                export::write_new(&path, "csv", &bytes).context("Choose a new CSV filename.")?;
                Ok(json!(true))
            }
            Command::Preview { range } => {
                self.preview = None;
                let client = range.client.as_deref().context("Select one client.")?;
                let invoice = self.ledger.invoice(
                    client,
                    &range.rows(&self.ledger)?,
                    Local::now().date_naive(),
                )?;
                self.preview_id += 1;
                let mut data = invoice_details(&invoice);
                data["preview_id"] = json!(self.preview_id);
                self.preview = Some(invoice);
                Ok(data)
            }
            Command::Invoice { number } => {
                let invoice = self
                    .ledger
                    .invoices
                    .get(&number)
                    .context("Select an issued invoice.")?;
                Ok(invoice_details(invoice))
            }
            Command::Copy { number, path } => {
                let invoice = self
                    .ledger
                    .invoices
                    .get(&number)
                    .context("Select an issued invoice.")?;
                write_invoice(&path, invoice)?;
                Ok(json!(true))
            }
            Command::Start { project, confirmed } => {
                ensure!(confirmed, "Confirm each timing session.");
                let selected = self
                    .ledger
                    .projects
                    .get(&project)
                    .context("Choose a project.")?;
                ensure!(
                    !selected.apps.is_empty(),
                    "Choose executable names in Projects first."
                );
                let capacity = MAX_ENTRIES - self.ledger.entries.len();
                ensure!(capacity > 0, "The local ledger is full.");
                self.capture = Some(Capture::start(
                    self.folder.join(JOURNAL),
                    self.ledger.last_session + 1,
                    project,
                    selected.clone(),
                    u32::from(self.ledger.settings.idle_minutes) * 60,
                    capacity,
                )?);
                self.preview = None;
                Ok(self.summary("Timing enabled. Stop to review captured drafts."))
            }
            change => {
                let mut next = self.ledger.clone();
                edit(&mut next, change)?;
                self.commit(next)?;
                Ok(self.summary("Changes saved locally."))
            }
        }
    }
}

impl Drop for Hours {
    fn drop(&mut self) {
        if self.capture.is_some() {
            // On pipe closure, checkpoint before committing; an interrupted save is recoverable.
            let _ = self.stop();
        }
    }
}

impl Engine {
    pub fn handle(&mut self, request: &Value) -> Result<Value> {
        let op = serde_json::from_value(request.clone())?;
        if self.state.is_none() {
            self.state = Some(Hours::load()?);
        }
        self.state
            .as_mut()
            .context("Could not load the ledger.")?
            .handle(op)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn project_defaults_and_currency_lock_are_checked_before_persisting() {
        let mut ledger = Ledger::default();
        edit(
            &mut ledger,
            Command::Project {
                id: None,
                client: "A".into(),
                name: "Project".into(),
                rate: "82.50".into(),
                billable: true,
                apps: "example.EXE, Example.exe".into(),
            },
        )
        .unwrap();
        assert_eq!(ledger.projects[&1].apps, ["example.exe"]);
        let settings = Settings {
            currency: "EUR".into(),
            ..Settings::default()
        };
        assert!(edit(&mut ledger, Command::Settings { settings }).is_err());
        assert_eq!(ledger.settings.currency, "USD");
    }

    #[test]
    fn sheet_does_not_charge_conflicting_or_draft_time() {
        use rusty_hours_engine::ledger::Line;
        let rows = [
            Status::Conflict(4),
            Status::Ready,
            Status::Review,
            Status::Billed(1),
        ]
        .map(|status| Row {
            client: "Example".into(),
            billable: true,
            status,
            line: Line {
                entry: 1,
                project: "Test".into(),
                start: "10:00".into(),
                end: "10:30".into(),
                note: String::new(),
                seconds: 1800,
                rate: 5001,
            },
        });
        let result = sheet(&rows, "USD", 0);
        assert_eq!(
            result["summary"],
            "2:00:00 total   ·   Ready 0:30:00 / USD 25.01   ·   Billed USD 25.01   ·   2 need review"
        );
    }

    #[test]
    fn interrupted_session_recovers_once_and_never_resumes_timing() -> Result<()> {
        use rusty_hours_engine::ledger::{Activity, EndReason};
        let dir = tempfile::Builder::new()
            .prefix("recovery-")
            .tempdir_in(std::env::current_dir()?)?;
        let mut hours = Hours::open(dir.path().to_owned())?;
        hours.handle(Command::Project {
            id: None,
            client: "Test".into(),
            name: "Studio".into(),
            rate: "50.00".into(),
            billable: true,
            apps: "example.exe".into(),
        })?;
        drop(hours);
        let start = Time::from_timestamp(1_800_000_000, 0).unwrap();
        let checkpoint = serde_json::to_vec(&Session {
            number: 1,
            entries: vec![Entry {
                project: 1,
                start,
                end: start + TimeDelta::minutes(12),
                note: String::new(),
                rate: 5000,
                billable: true,
                reviewed: false,
                invoice: None,
                activity: Some(Activity {
                    app: "example.exe".into(),
                    reason: EndReason::Interrupted,
                    excluded: 0,
                    quiet_tail: 25,
                }),
            }],
        })?;
        let journal = dir.path().join(JOURNAL);
        fs::write(&journal, &checkpoint)?;
        let mut reopened = Hours::open(dir.path().to_owned())?;
        let prompt = reopened.handle(Command::Load)?;
        assert_eq!(prompt["active"], false);
        assert_eq!(prompt["recovery"], 1);
        assert!(reopened.ledger.entries.is_empty());
        assert!(reopened.handle(Command::RemoveProject { id: 1 }).is_err());
        let recovered = reopened.handle(Command::Recover)?;
        assert_eq!(recovered["needs_review"], 1);
        assert!(!journal.exists());
        drop(reopened);
        // Simulate closing after recording the recovery but before removing its checkpoint.
        fs::write(journal, checkpoint)?;
        let mut reopened = Hours::open(dir.path().to_owned())?;
        assert!(reopened.handle(Command::Recover).is_err());
        assert_eq!(reopened.ledger.entries.len(), 1);
        assert!(reopened.ledger.entries.values().all(|e| !e.reviewed));
        Ok(())
    }

    #[test]
    fn checks_entire_executable_selection_before_metadata() {
        for invalid in [
            r"\\server\file.exe",
            r"C:\mock\..\file.exe",
            r"C:\mock\file.txt",
            r"C:\mock\one,two.exe",
        ] {
            let paths = [PathBuf::from(r"C:\mock\first.exe"), PathBuf::from(invalid)];
            assert!(
                app_names(&paths, "")
                    .unwrap_err()
                    .to_string()
                    .contains("local executable names")
            );
        }
        assert!(app_names(&[], "ok.exe").is_err());
    }

    #[test]
    fn selecting_files_only_proposes_valid_basenames() -> Result<()> {
        let dir = tempfile::Builder::new()
            .prefix("names-")
            .tempdir_in(std::env::current_dir()?)?;
        let paths = [
            dir.path().join("Example.EXE"),
            dir.path().join("Editor.exe"),
        ];
        fs::write(&paths[0], b"synthetic")?;
        fs::write(&paths[1], b"")?;
        assert!(app_names(&paths, "prior.exe").is_err());
        fs::write(&paths[1], b"only the name matters")?;
        assert_eq!(
            app_names(&paths, "prior.exe, EXAMPLE.exe")?,
            "editor.exe, example.exe, prior.exe"
        );
        assert_eq!(fs::read(&paths[0])?, b"synthetic");
        Ok(())
    }

    #[test]
    fn changing_clients_invalidates_an_earlier_invoice_confirmation() -> Result<()> {
        let dir = tempfile::Builder::new()
            .prefix("ledger-")
            .tempdir_in(std::env::current_dir()?)?;
        let mut hours = Hours::open(dir.path().to_owned())?;
        hours.ledger.settings.issuer = "Studio".into();
        let time = Time::from_timestamp(1_800_000_000, 0).unwrap();
        let mut reviews = Vec::new();
        for (index, client) in ["First", "Second"].into_iter().enumerate() {
            let project = hours.ledger.set_project(
                None,
                Project {
                    client: client.into(),
                    name: "Example".into(),
                    rate: 5000,
                    billable: true,
                    apps: vec![],
                },
            )?;
            let start = time + TimeDelta::hours(index as i64);
            hours.ledger.set_entry(
                None,
                Entry {
                    project,
                    start,
                    end: start + TimeDelta::minutes(10),
                    note: String::new(),
                    rate: 5000,
                    billable: true,
                    reviewed: true,
                    invoice: None,
                    activity: None,
                },
                time + TimeDelta::hours(3),
            )?;
            let range = Range {
                from: "2027-01-01".parse()?,
                to: "2027-12-31".parse()?,
                client: Some(client.into()),
                billable_only: true,
            };
            reviews.push(hours.handle(Command::Preview { range })?);
        }
        assert_eq!(reviews[0]["number"], reviews[1]["number"]);
        let path = dir.path().join("invoice.html");
        let issue = |i: usize| Command::Issue {
            number: 1,
            preview_id: reviews[i]["preview_id"].as_u64().unwrap(),
            confirmed: true,
            path: path.clone(),
        };
        assert!(hours.handle(issue(0)).is_err());
        assert!(!path.exists());
        assert!(hours.ledger.pending.is_none());
        hours.handle(issue(1))?;
        assert_eq!(hours.ledger.invoices[&1].client, "Second");
        assert!(hours.handle(issue(1)).is_err());
        assert_eq!(hours.ledger.invoices.len(), 1);
        Ok(())
    }

    #[test]
    fn entry_check_distinguishes_overlap_future_and_exact_own_record() {
        let mut ledger = Ledger::default();
        let start = Time::from_timestamp(1_800_000_000, 0).unwrap();
        let end = start + TimeDelta::minutes(30);
        let entry = Entry {
            project: 1,
            start,
            end,
            note: String::new(),
            rate: 5001,
            billable: true,
            reviewed: false,
            activity: None,
            invoice: None,
        };
        assert_eq!(inspection(&ledger, None, &entry, start)["approve"], false);
        ledger.entries.insert(7, entry.clone());
        assert!(
            inspection(&ledger, None, &entry, end)["message"]
                .as_str()
                .unwrap()
                .contains("#7")
        );
        let check = inspection(&ledger, Some(7), &entry, end);
        assert_eq!(check["approve"], true);
        assert!(check["message"].as_str().unwrap().contains("USD 25.01"));
        assert!(!ledger.entries[&7].reviewed);
    }
}
