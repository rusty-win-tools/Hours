use crate::{
    activity::{Focus, JOURNAL, Live, Monitor},
    editor::{self, Edit, EntryEditor, ProjectEditor, local_text, project_picker},
    export,
    ledger::{Invoice, Ledger, MAX_ENTRIES, Session, Settings, Status, elapsed, money},
    sheet::{self, Sheet},
};
use anyhow::{Context as _, Result};
use pulse_ui::{self as p, Latest, Palette, Shell, eframe, egui::*};
use std::{
    collections::{BTreeMap, BTreeSet},
    fs, io,
    path::Path,
    sync::Arc,
    thread,
    time::Duration,
};

const FILE: &str = "hours.json";
const NAV: &[(&str, &str)] = &[
    ("\u{e823}", "Timer"),
    ("\u{e73a}", "Review"),
    ("\u{e8f1}", "Projects"),
    ("\u{e9d2}", "Timesheet"),
    ("\u{e8a5}", "Invoices"),
    ("\u{e713}", "Settings"),
];

fn persist(path: &Path, ledger: &Ledger) -> Result<()> {
    ledger.validate()?;
    p::save(path, serde_json::to_vec(ledger)?)?;
    Ok(())
}

fn load(dir: &Path) -> Result<(Ledger, Option<Session>)> {
    let ledger: Ledger = match fs::read(dir.join(FILE)) {
        Ok(data) => serde_json::from_slice(&data).context("Could not parse hours.json")?,
        Err(e) if e.kind() == io::ErrorKind::NotFound => Ledger::default(),
        Err(e) => return Err(e.into()),
    };
    ledger.validate()?;
    let journal: Option<Session> = match fs::read(dir.join(JOURNAL)) {
        Ok(data) => Some(serde_json::from_slice(&data).context("Could not parse capture.json")?),
        Err(e) if e.kind() == io::ErrorKind::NotFound => None,
        Err(e) => return Err(e.into()),
    };
    let recovery = journal.filter(|s| s.number > ledger.last_session);
    if let Some(session) = &recovery {
        let mut check = ledger.clone();
        check.add_session(session)?;
    }
    Ok((ledger, recovery))
}

struct State {
    ledger: Arc<Ledger>,
    ordered: Vec<u64>,
    clients: Vec<String>,
    conflicts: BTreeMap<u64, u64>,
    needs_review: usize,
}

impl State {
    fn new(ledger: Ledger) -> Self {
        let mut ordered: Vec<_> = ledger.entries.keys().copied().collect();
        ordered.sort_by_key(|id| std::cmp::Reverse(ledger.entries[id].start));
        let conflicts = ledger.conflicts();
        let needs_review = ordered
            .iter()
            .filter(|id| ledger.status(**id, &conflicts).needs_review())
            .count();
        let clients = ledger
            .projects
            .values()
            .map(|p| p.client.clone())
            .collect::<BTreeSet<_>>()
            .into_iter()
            .collect();
        Self {
            ledger: Arc::new(ledger),
            ordered,
            clients,
            conflicts,
            needs_review,
        }
    }
}

#[derive(Clone, Copy)]
enum Effect {
    Project(Option<u64>),
    Entry,
    Settings,
    Session(usize),
    Invoice,
    Copy,
    Csv,
}

struct Job {
    reply: Arc<Latest<(Option<State>, Result<()>)>>,
    effect: Effect,
}

#[derive(PartialEq, Eq, Clone, Copy)]
enum Filter {
    Review,
    All,
    Ready,
    Billed,
}

pub struct Hours {
    shell: Shell,
    page: usize,
    state: State,
    selected: u64,
    settings: Settings,
    sheet: Sheet,
    query: String,
    filter: Filter,
    filtered: Vec<u64>,
    project_editor: Option<ProjectEditor>,
    entry_editor: Option<EntryEditor>,
    preview: Option<Invoice>,
    monitor: Option<Monitor>,
    live: Option<Live>,
    confirming: bool,
    recovery: Option<Session>,
    job: Option<Job>,
    fatal: Option<String>,
    warning: Option<String>,
}

impl Hours {
    pub fn new(_: &eframe::CreationContext<'_>, shell: Shell) -> Self {
        let loaded = load(&shell.dir);
        let fatal = loaded.as_ref().err().map(|e| format!("{e:#}"));
        let (ledger, recovery) = loaded.unwrap_or_default();
        let state = State::new(ledger);
        let selected = state
            .ledger
            .projects
            .keys()
            .next()
            .copied()
            .unwrap_or_default();
        let settings = state.ledger.settings.clone();
        let filtered = state.ordered.clone();
        Self {
            shell,
            page: 0,
            state,
            selected,
            settings,
            sheet: Sheet::new(),
            query: String::new(),
            filter: Filter::All,
            filtered,
            project_editor: None,
            entry_editor: None,
            preview: None,
            monitor: None,
            live: None,
            confirming: false,
            recovery,
            job: None,
            fatal,
            warning: None,
        }
    }

    fn launch(
        &mut self,
        ctx: &Context,
        effect: Effect,
        work: impl FnOnce() -> (Option<Ledger>, Result<()>) + Send + 'static,
    ) {
        let reply = Latest::new(ctx);
        let send = reply.clone();
        thread::spawn(move || {
            let (ledger, result) = work();
            send.post((ledger.map(State::new), result));
        });
        self.job = Some(Job { effect, reply });
    }

    fn save(&mut self, ctx: &Context, next: Ledger, effect: Effect) {
        let path = self.shell.dir.join(FILE);
        self.launch(ctx, effect, move || {
            let result = persist(&path, &next);
            (result.is_ok().then_some(next), result)
        });
    }

    fn receive(&mut self) {
        let Some(job) = &self.job else { return };
        let Some((changed, result)) = job.reply.take() else {
            return;
        };
        let effect = job.effect;
        self.job = None;
        if let Some(state) = changed {
            self.state = state;
            self.sheet.invalidate();
            self.refresh_filter();
            if !self.state.ledger.projects.contains_key(&self.selected) {
                self.selected = self
                    .state
                    .ledger
                    .projects
                    .keys()
                    .next()
                    .copied()
                    .unwrap_or_default();
            }
        }
        if let Err(e) = result {
            if matches!(effect, Effect::Invoice) {
                self.preview = None;
            }
            let text = if e
                .downcast_ref::<io::Error>()
                .is_some_and(|error| error.kind() == io::ErrorKind::AlreadyExists)
            {
                "Choose a new filename. Existing files are not replaced.".to_owned()
            } else {
                format!("Could not finish. {e:#}")
            };
            self.shell.notice(&text);
            self.warning = Some(text);
            return;
        }
        let message = match effect {
            Effect::Project(id) => {
                if let Some(id) = id {
                    self.selected = id;
                }
                self.project_editor = None;
                "Project changes saved.".to_owned()
            }
            Effect::Entry => {
                self.entry_editor = None;
                "Entry changes saved.".to_owned()
            }
            Effect::Settings => "Settings saved.".to_owned(),
            Effect::Session(count) => {
                self.recovery = None;
                self.review_pending();
                if count == 0 {
                    "No confirmed foreground intervals. Timing is off.".to_owned()
                } else {
                    format!("{count} captured intervals ready for review. Timing is off.")
                }
            }
            Effect::Invoice => {
                self.preview = None;
                self.page = 4;
                "Invoice saved. These entries are now locked.".to_owned()
            }
            Effect::Copy => {
                self.preview = None;
                "Saved a copy without changing billed entries.".to_owned()
            }
            Effect::Csv => "Timesheet saved.".to_owned(),
        };
        self.shell.notice(message);
    }

    fn new_entry(&mut self) {
        if self.state.ledger.projects.is_empty() {
            self.shell.notice("Create a project before adding time.");
            self.project_editor = Some(ProjectEditor::new(&self.state.ledger, None));
        } else {
            self.entry_editor = Some(EntryEditor::new(&self.state.ledger, self.selected, None));
        }
    }

    fn select_entry(&mut self, id: u64) {
        let ledger = &self.state.ledger;
        if let Some(number) = ledger.entries[&id].invoice {
            self.preview = Some(ledger.invoices[&number].clone());
        } else {
            self.entry_editor = Some(EntryEditor::new(ledger, self.selected, Some(id)));
        }
    }

    fn request_start(&mut self) {
        let ledger = &self.state.ledger;
        if ledger.entries.len() >= MAX_ENTRIES {
            self.shell
                .notice("Ledger full. Remove unused draft entries before timing.");
        } else if let Some(p) = ledger.projects.get(&self.selected) {
            if p.apps.is_empty() {
                self.shell
                    .notice("Select at least one executable for app timing.");
                self.project_editor = Some(ProjectEditor::new(ledger, Some(self.selected)));
            } else {
                self.confirming = true;
            }
        } else {
            self.project_editor = Some(ProjectEditor::new(ledger, None));
        }
    }

    fn start(&mut self, ctx: &Context) {
        let ledger = &self.state.ledger;
        let project = ledger.projects[&self.selected].clone();
        match Monitor::start(
            ctx,
            self.shell.dir.join(JOURNAL),
            ledger.last_session + 1,
            self.selected,
            project,
            ledger.settings.idle_minutes,
            MAX_ENTRIES - ledger.entries.len(),
        ) {
            Ok(monitor) => {
                self.monitor = Some(monitor);
                self.live = None;
                self.page = 0;
                self.warning = None;
            }
            Err(e) => self.shell.notice(format!("Timing did not start: {e:#}")),
        }
    }

    fn recover(&mut self, ctx: &Context) {
        let Some(session) = &self.recovery else {
            return;
        };
        let mut next = (*self.state.ledger).clone();
        match next.add_session(session) {
            Ok(count) => {
                let dir = self.shell.dir.clone();
                self.launch(ctx, Effect::Session(count), move || {
                    let result = persist(&dir.join(FILE), &next);
                    if result.is_ok() {
                        // A failed cleanup is harmless: the ledger already contains the session number.
                        let _ = fs::remove_file(dir.join(JOURNAL));
                    }
                    (result.is_ok().then_some(next), result)
                });
            }
            Err(error) => self.warning = Some(format!("Could not recover time: {error}")),
        }
    }

    fn stop(&mut self, ctx: &Context) {
        let Some(monitor) = self.monitor.take() else {
            return;
        };
        match monitor.stop() {
            Ok(stopped) => {
                self.warning = stopped.message;
                self.live = None;
                self.recovery = Some(stopped.session);
                self.recover(ctx);
            }
            Err(error) => self.fatal = Some(error.to_string()),
        }
    }

    fn timer(&mut self, ui: &mut Ui) {
        let t = self.shell.t;
        if self.monitor.is_some() {
            ui.heading("Work timer");
            let project = &self.state.ledger.projects[&self.selected];
            p::panel(ui, t, |ui| {
                ui.label(p::section(project.label()));
                let seconds = self.live.as_ref().map_or(0, |live| live.seconds);
                ui.label(
                    RichText::new(elapsed(seconds))
                        .font(p::bold(54.))
                        .color(t.accent),
                );
                let mode = match self.live.as_ref().map(|live| &live.focus) {
                    Some(Focus::Selected(app)) => format!("Counting • {app}"),
                    Some(Focus::Idle) => "Paused • idle limit reached".into(),
                    Some(Focus::Unavailable) => {
                        "Paused • foreground or idle information unavailable".into()
                    }
                    _ => "Waiting for a selected application in the foreground".into(),
                };
                ui.label(mode);
                ui.label(p::small(
                    t,
                    format!("Selected: {}", project.apps.join(" • ")),
                ));
                if let Some(live) = &self.live {
                    ui.label(p::small(
                        t,
                        format!(
                            "{} closed intervals • {} idle time removed",
                            live.pieces,
                            elapsed(live.excluded)
                        ),
                    ));
                }
            });
            ui.label("The current interval is provisional. Stop to review and edit it. No time is billed automatically.");
            return;
        }
        p::header(ui, "Work timer", |ui| {
            if ui.button("Manual entry").clicked() {
                self.new_entry();
            }
        });
        if self.state.ledger.projects.is_empty() {
            p::empty(
                ui,
                t,
                "\u{e823}",
                "Timing is off",
                "Create a project with a client and hourly rate. Enter hours manually, or select applications and explicitly start a timing session.",
            );
            ui.horizontal_wrapped(|ui| {
                if p::primary(ui, t, "Create project").clicked() {
                    self.project_editor = Some(ProjectEditor::new(&self.state.ledger, None));
                }
                if ui
                    .button(format!(
                        "Currency: {} • Settings",
                        self.state.ledger.settings.currency
                    ))
                    .clicked()
                {
                    self.page = 5;
                }
            });
            return;
        }
        p::panel(ui, t, |ui| {
            ui.horizontal_wrapped(|ui| {
                project_picker(ui, &self.state.ledger, &mut self.selected);
                p::badge(ui, t, "Timing off");
            });
            let ledger = &self.state.ledger;
            let project = &ledger.projects[&self.selected];
            let terms = if project.billable {
                format!("{} {} / h", ledger.settings.currency, money(project.rate))
            } else {
                "Non-billable".into()
            };
            ui.label(format!(
                "{terms}  •  {} min idle cutoff",
                ledger.settings.idle_minutes
            ));
            let automatic = !project.apps.is_empty();
            if automatic {
                ui.label(p::small(
                    t,
                    format!("Only while in front: {}", project.apps.join(" • ")),
                ));
            } else {
                ui.label(p::small(t,"Manual time only. Select executable names in the project to enable foreground timing."));
            }
            ui.horizontal_wrapped(|ui| {
                if automatic && p::primary(ui, t, "Start timing…").clicked() {
                    self.request_start();
                }
                if ui.button("Edit project & apps").clicked() {
                    self.project_editor =
                        Some(ProjectEditor::new(&self.state.ledger, Some(self.selected)));
                }
            });
        });
        p::panel(ui, t, |ui| {
            ui.label(p::section(format!(
                "{} need review",
                self.state.needs_review
            )));
            ui.label(p::small(t,"Captured time stays unapproved. Check idle tails, resolve overlaps and approve entries before invoicing."));
            ui.horizontal_wrapped(|ui| {
                if ui.button("Review time").clicked() {
                    self.review_pending();
                }
                if ui.button("Open timesheet").clicked() {
                    self.page = 3;
                }
            });
        });
        ui.label(p::small(t,"No background sampling until you confirm Start. No window titles, content, screenshots or keystrokes are collected."));
    }

    fn projects(&mut self, ui: &mut Ui) {
        let t = self.shell.t;
        p::header(ui, "Projects", |ui| {
            if p::primary(ui, t, "New project").clicked() {
                self.project_editor = Some(ProjectEditor::new(&self.state.ledger, None));
            }
        });
        let ledger = &self.state.ledger;
        if ledger.projects.is_empty() {
            p::empty(
                ui,
                t,
                "\u{e8f1}",
                "No projects yet",
                "Create one for manual entries or select apps to enable optional foreground timing. Choose the currency in Settings before your first project.",
            );
        } else {
            ui.label(p::small(
                t,
                "Select a project to edit it. Saved project rates apply to new time only.",
            ));
        }
        for (&id, p) in &ledger.projects {
            let billing = if p.billable {
                format!("{} {} / h", ledger.settings.currency, money(p.rate))
            } else {
                "Non-billable".to_owned()
            };
            let apps = if p.apps.is_empty() {
                "Manual only".to_owned()
            } else {
                p.apps.join(", ")
            };
            let detail = format!("{billing}  •  {apps}");
            if p::item(ui, t, &p.label(), &detail, id == self.selected)
                .on_hover_text(&detail)
                .clicked()
            {
                self.project_editor = Some(ProjectEditor::new(ledger, Some(id)));
            }
        }
    }

    fn refresh_filter(&mut self) {
        let mut text = p::TextFilter::new(&self.query);
        let ledger = &self.state.ledger;
        let conflicts = &self.state.conflicts;
        self.filtered = self
            .state
            .ordered
            .iter()
            .copied()
            .filter(|&id| {
                let status = ledger.status(id, conflicts);
                let matches = match self.filter {
                    Filter::All => true,
                    Filter::Review => status.needs_review(),
                    Filter::Ready => status == Status::Ready,
                    Filter::Billed => matches!(status, Status::Billed(_)),
                };
                if !matches || self.query.is_empty() {
                    return matches;
                }
                let entry = &ledger.entries[&id];
                let p = &ledger.projects[&entry.project];
                text.matches(&p.name)
                    || text.matches(&p.client)
                    || text.matches(&entry.note)
                    || text.matches(&format!("#{id}"))
                    || entry
                        .activity
                        .as_ref()
                        .is_some_and(|a| text.matches(&a.app))
            })
            .collect();
    }

    fn review_pending(&mut self) {
        self.filter = Filter::Review;
        self.query.clear();
        self.page = 1;
        self.refresh_filter();
    }

    fn review(&mut self, ui: &mut Ui) {
        let t = self.shell.t;
        p::header(ui, "Review time", |ui| {
            if p::primary(ui, t, "Manual entry").clicked() {
                self.new_entry();
            }
        });
        let before = (self.filter, self.query.clone());
        ui.horizontal_wrapped(|ui| {
            for (value, label) in [
                (Filter::Review, "Needs review"),
                (Filter::All, "All"),
                (Filter::Ready, "Ready to bill"),
                (Filter::Billed, "Billed"),
            ] {
                ui.selectable_value(&mut self.filter, value, label);
            }
        });
        p::filter_bar(
            ui,
            t,
            &mut self.query,
            "Client, project, note, app or #ID",
            &format!("{} shown", self.filtered.len()),
        );
        if before.0 != self.filter || before.1 != self.query {
            self.refresh_filter();
        }
        ui.label(p::small(t,"Select a row to check local times, trim quiet time or resolve an overlap. Billed rows open their invoice."));
        if self.filtered.is_empty() {
            p::empty(
                ui,
                t,
                "\u{e73a}",
                "No entries match",
                "Change the filter, add manual time, or stop a timing session to review it.",
            );
            return;
        }
        let mut clicked = None;
        ScrollArea::vertical().id_salt("review-list").show_rows(
            ui,
            62.,
            self.filtered.len(),
            |ui, range| {
                let ledger = &self.state.ledger;
                for i in range {
                    let id = self.filtered[i];
                    let entry = &ledger.entries[&id];
                    let project = &ledger.projects[&entry.project];
                    let status = ledger.status(id, &self.state.conflicts);
                    let title = format!(
                        "#{id}   {}   •   {}   •   {}",
                        status.label(),
                        elapsed(entry.seconds()),
                        project.label()
                    );
                    let source = entry
                        .activity
                        .as_ref()
                        .map(|a| a.label())
                        .unwrap_or_else(|| "Manual".to_string());
                    let detail = format!(
                        "{} – {}  •  {source}",
                        local_text(entry.start),
                        local_text(entry.end)
                    );
                    if p::item(ui, t, &title, &detail, status.needs_review())
                        .on_hover_text(format!("{title}\n{detail}\n{}", entry.note))
                        .clicked()
                    {
                        clicked = Some(id);
                    }
                }
            },
        );
        if let Some(id) = clicked {
            self.select_entry(id);
        }
    }

    fn timesheet(&mut self, ui: &mut Ui) {
        let t = self.shell.t;
        match self
            .sheet
            .show(ui, t, &self.state.ledger, &self.state.clients)
        {
            sheet::Action::None => {}
            sheet::Action::Edit(id) => self.select_entry(id),
            sheet::Action::Invoice(invoice) => self.preview = Some(invoice),
            sheet::Action::Error(error) => self.shell.notice(error),
            sheet::Action::Csv(rows) => {
                if let Some(path) = rfd::FileDialog::new()
                    .add_filter("Timesheet", &["csv"])
                    .set_file_name("timesheet.csv")
                    .save_file()
                {
                    let currency = self.state.ledger.settings.currency.clone();
                    self.launch(ui.ctx(), Effect::Csv, move || {
                        (
                            None,
                            export::timesheet(&rows, &currency)
                                .and_then(|bytes| export::write_new(&path, "csv", &bytes)),
                        )
                    });
                }
            }
        }
    }

    fn invoices(&mut self, ui: &mut Ui) {
        let t = self.shell.t;
        p::header(ui, "Invoices", |ui| {
            if p::primary(ui, t, "Open timesheet").clicked() {
                self.page = 3;
            }
        });
        ui.label(p::small(t,"Select an invoice to preview or save another copy of its original lines. Re-exporting does not bill again."));
        if self.state.ledger.invoices.is_empty() {
            p::empty(
                ui,
                t,
                "\u{e8a5}",
                "No invoices issued",
                "Enter your issuer name in Settings, then select a client and date range in Timesheet. Only reviewed, unbilled entries qualify.",
            );
        }
        for inv in self.state.ledger.invoices.values().rev() {
            let title = format!(
                "{}   •   {} {}   •   {}",
                inv.code(),
                inv.currency,
                money(inv.total()),
                inv.client
            );
            let detail = format!(
                "Issued {}  •  Due {}  •  {} entries  •  {}",
                inv.issued,
                inv.due,
                inv.lines.len(),
                elapsed(inv.seconds())
            );
            if p::item(ui, t, &title, &detail, false).clicked() {
                self.preview = Some(inv.clone());
            }
        }
    }

    fn preferences(&mut self, ui: &mut Ui) {
        let t = self.shell.t;
        ui.heading("Settings");
        let prefs = &mut self.settings;
        let frozen = !self.state.ledger.projects.is_empty();
        p::panel(ui, t, |ui| {
            ui.label(p::section("Invoice identity"));
            editor::field(ui, "From", &mut prefs.issuer, "Your name or business", 120);
            editor::field(
                ui,
                "Contact",
                &mut prefs.contact,
                "Optional address or email",
                200,
            );
            editor::field(ui, "Terms", &mut prefs.terms, "Payment instructions", 300);
            ui.horizontal_wrapped(|ui| {
                ui.label("Due after");
                ui.add(
                    DragValue::new(&mut prefs.due_days)
                        .range(0..=120)
                        .suffix(" days"),
                );
                ui.label("Currency");
                if frozen {
                    prefs.currency = self.state.ledger.settings.currency.clone();
                }
                ui.add_enabled(
                    !frozen,
                    TextEdit::singleline(&mut prefs.currency)
                        .char_limit(3)
                        .desired_width(52.),
                );
            });
            ui.label(p::small(t,"One currency with two decimal places. Set it before creating projects. Issued invoices keep their original details."));
        });
        p::panel(ui, t, |ui| {
            ui.label(p::section("Idle time"));
            ui.horizontal_wrapped(|ui| {
                ui.label("Pause after");
                ui.add(
                    DragValue::new(&mut prefs.idle_minutes)
                        .range(1..=30)
                        .suffix(" min without input"),
                );
            });
            ui.label(p::small(t,"On reaching the cutoff the whole quiet tail is excluded. Shorter quiet tails can be trimmed during review. Timing never starts automatically."));
        });
        let mut proposed = prefs.clone();
        proposed.currency = proposed.currency.trim().to_ascii_uppercase();
        let valid = editor::validate_settings(&self.state.ledger, &proposed);
        if let Err(error) = &valid {
            ui.colored_label(t.warning, error.to_string());
        }
        ui.horizontal(|ui| {
            if ui
                .add_enabled_ui(valid.is_ok(), |ui| {
                    p::primary(ui, t, "Save settings").clicked()
                })
                .inner
            {
                self.settings = proposed.clone();
                let mut ledger = (*self.state.ledger).clone();
                ledger.settings = proposed;
                self.save(ui.ctx(), ledger, Effect::Settings);
            }
            if ui.button("Revert").clicked() {
                self.settings = self.state.ledger.settings.clone();
            }
        });
    }

    fn write_invoice(&mut self, ctx: &Context, invoice: Invoice, history: bool) {
        let Some(path) = rfd::FileDialog::new()
            .add_filter("Printable invoice", &["html"])
            .set_file_name(format!("{}.html", invoice.code()))
            .save_file()
        else {
            return;
        };
        let write =
            move |inv: &Invoice| export::write_new(&path, "html", export::invoice(inv).as_bytes());
        if history {
            self.launch(ctx, Effect::Copy, move || (None, write(&invoice)));
        } else {
            let state = self.state.ledger.clone();
            let data = self.shell.dir.join(FILE);
            self.launch(ctx, Effect::Invoice, move || {
                let mut ledger = (*state).clone();
                let result = ledger.issue(invoice, |book| persist(&data, book), write);
                (Some(ledger), result)
            });
        }
    }

    fn dialogs(&mut self, ctx: &Context) {
        let t = self.shell.t;
        if self.job.is_some() {
            Modal::new("progress".into())
                .frame(p::card(t))
                .show(ctx, |ui| {
                    ui.horizontal(|ui| {
                        ui.spinner();
                        ui.label("Saving…");
                    });
                });
            return;
        }
        if self.confirming {
            let p = &self.state.ledger.projects[&self.selected];
            let mut start = false;
            let close = p::dialog(ctx, t, "Start foreground timing?", |ui| {
                ui.label(p::section(p.label()));
                ScrollArea::vertical().max_height(92.).show(ui, |ui| {
                    ui.add(
                        Label::new(format!("Selected executable names: {}", p.apps.join(", ")))
                            .wrap(),
                    );
                });
                ui.label(format!("Once per second, Hours checks the foreground process name and time since last input. Only selected names and interval details are retained locally. Idle cutoff: {} min.",self.state.ledger.settings.idle_minutes));
                ui.label(p::small(t,"No titles, window content, screenshots or typed data. Timing continues while minimized until you stop, close Hours or reach the 24-hour limit. All captured time requires review."));
                ui.horizontal(|ui| {
                    start = p::primary(ui, t, "Start timing").clicked();
                    ui.button("Cancel").clicked() || start
                })
                .inner
            });
            if close {
                self.confirming = false;
            }
            if start {
                self.start(ctx);
            }
            return;
        }
        if let Some(invoice) = &self.preview {
            let history = self.state.ledger.invoices.contains_key(&invoice.number);
            match sheet::preview(
                ctx,
                t,
                invoice,
                history,
                self.state.ledger.pending.is_some(),
            ) {
                sheet::PreviewAction::Save => self.write_invoice(ctx, invoice.clone(), history),
                sheet::PreviewAction::Cancel => self.preview = None,
                sheet::PreviewAction::Keep => {}
            }
            return;
        }
        let action = if let Some(editor) = &mut self.project_editor {
            editor.show(ctx, t, &self.state.ledger)
        } else if let Some(editor) = &mut self.entry_editor {
            editor.show(ctx, t, &self.state.ledger)
        } else {
            Edit::Keep
        };
        match action {
            Edit::Keep => {}
            Edit::Cancel => {
                self.project_editor = None;
                self.entry_editor = None;
            }
            Edit::Project(ledger, id) => self.save(ctx, ledger, Effect::Project(id)),
            Edit::Entry(ledger) => self.save(ctx, ledger, Effect::Entry),
        }
    }

    fn blocked(&mut self, ui: &mut Ui, t: Palette) -> bool {
        if let Some(e) = &self.fatal {
            p::empty(
                ui,
                t,
                "\u{e7ba}",
                "Hours could not open its records",
                &format!(
                    "{e}\nTiming is off. Repair or move the affected file in {} and restart. No records were replaced.",
                    self.shell.dir.display()
                ),
            );
            return true;
        }
        if let Some(msg) = &self.warning {
            ui.colored_label(t.warning, msg);
            if ui.small_button("Dismiss").clicked() {
                self.warning = None;
            }
        }
        if let Some(invoice) = &self.state.ledger.pending {
            p::empty(
                ui,
                t,
                "\u{e7ba}",
                "Reserved invoice needs attention",
                &format!(
                    "{} for {} may have been exported before the billing record was saved. Re-export the same invoice to a new filename to finish. No second charge will be created.",
                    invoice.code(),
                    invoice.client
                ),
            );
            if p::primary(ui, t, "Review reserved invoice").clicked() {
                self.preview = Some(invoice.clone());
            }
            return true;
        }
        if let Some(session) = &self.recovery {
            p::empty(
                ui,
                t,
                "\u{e823}",
                "Uncommitted timer session",
                &format!(
                    "Timing is off. {} captured intervals can be saved for review. Nothing will be approved or invoiced automatically.",
                    session.entries.len()
                ),
            );
            if p::primary(ui, t, "Recover to review").clicked() {
                self.recover(ui.ctx());
            }
            return true;
        }
        false
    }
}

impl eframe::App for Hours {
    fn update(&mut self, ctx: &Context, _: &mut eframe::Frame) {
        self.receive();
        if let Some(monitor) = &self.monitor {
            if let Some(live) = monitor.updates.take() {
                self.live = Some(live);
            }
            if monitor.finished() {
                self.stop(ctx);
            }
            ctx.request_repaint_after(Duration::from_secs(1));
        }
        if self.job.is_some() && ctx.input(|i| i.viewport().close_requested()) {
            ctx.send_viewport_cmd(ViewportCommand::CancelClose);
            self.shell
                .notice("Saving. Close Hours again after it finishes.");
        }
        self.shell.nav(
            ctx,
            &mut self.page,
            NAV,
            "Ctrl+T  Start / stop\nCtrl+N  Manual entry\nCtrl+P  Project\nCtrl+E  Timesheet",
        );
        let t = self.shell.t;
        if self.monitor.is_some() {
            TopBottomPanel::top("running")
                .frame(p::card(t))
                .show(ctx, |ui| {
                    ui.horizontal_wrapped(|ui| {
                        p::badge(ui, t, "Timing enabled");
                        ui.label(elapsed(self.live.as_ref().map_or(0, |x| x.seconds)));
                        if p::primary(ui, t, "Stop & review").clicked()
                            || ui.input_mut(|i| i.consume_key(Modifiers::CTRL, Key::T))
                        {
                            self.stop(ctx);
                        }
                        if self.page != 0 {
                            ui.label(p::small(t, "Stop before making changes."));
                        }
                    });
                });
        } else if self.fatal.is_none()
            && self.job.is_none()
            && self.recovery.is_none()
            && self.state.ledger.pending.is_none()
            && self.preview.is_none()
            && self.entry_editor.is_none()
            && self.project_editor.is_none()
            && !self.confirming
        {
            if ctx.input_mut(|i| i.consume_key(Modifiers::CTRL, Key::T)) {
                self.request_start();
            } else if ctx.input_mut(|i| i.consume_key(Modifiers::CTRL, Key::N)) {
                self.new_entry();
            } else if ctx.input_mut(|i| i.consume_key(Modifiers::CTRL, Key::P)) {
                self.project_editor = Some(ProjectEditor::new(&self.state.ledger, None));
            } else if ctx.input_mut(|i| i.consume_key(Modifiers::CTRL, Key::E)) {
                self.page = 3;
            }
        }
        p::body(t).show(ctx, |ui| {
            if self.blocked(ui, t) {
                return;
            }
            ui.add_enabled_ui(
                self.job.is_none() && (self.monitor.is_none() || self.page == 0),
                |ui| match self.page {
                    1 => self.review(ui),
                    3 => self.timesheet(ui),
                    _ => {
                        ScrollArea::vertical()
                            .id_salt(self.page)
                            .auto_shrink([false; 2])
                            .show(ui, |ui| match self.page {
                                0 => self.timer(ui),
                                2 => self.projects(ui),
                                4 => self.invoices(ui),
                                _ => self.preferences(ui),
                            });
                    }
                },
            );
        });
        self.dialogs(ctx);
        self.shell.finish(ctx);
    }

    fn on_exit(&mut self, _: Option<&eframe::glow::Context>) {
        if let Some(monitor) = self.monitor.take()
            && let Ok(stopped) = monitor.stop()
        {
            let mut ledger = (*self.state.ledger).clone();
            if ledger.add_session(&stopped.session).is_ok()
                && persist(&self.shell.dir.join(FILE), &ledger).is_ok()
            {
                let _ = fs::remove_file(self.shell.dir.join(JOURNAL));
            }
        }
    }
}
