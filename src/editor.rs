use crate::ledger::{
    Entry, Ledger, Project, Time, amount, apps, elapsed, money, parse_rate, parse_time,
};
use anyhow::{Result, ensure};
use chrono::{Local, TimeDelta, Timelike, Utc};
use pulse_ui::{self as p, Palette, egui::*};

pub fn field(ui: &mut Ui, label: &str, text: &mut String, hint: &str, limit: usize) {
    ui.horizontal_wrapped(|ui| {
        ui.add_sized([112., p::CONTROL], Label::new(label).halign(Align::Min));
        ui.add(
            TextEdit::singleline(text)
                .desired_width((ui.available_width() - 15.).max(150.))
                .hint_text(hint)
                .char_limit(limit),
        );
    });
}

pub fn short(text: &str, n: usize) -> String {
    if text.chars().count() <= n {
        text.to_owned()
    } else {
        format!("{}…", text.chars().take(n).collect::<String>())
    }
}

pub fn project_picker(ui: &mut Ui, ledger: &Ledger, value: &mut u64) {
    let label = ledger
        .projects
        .get(value)
        .map(Project::label)
        .unwrap_or_else(|| "Choose a project".into());
    ComboBox::from_id_salt("selected-project")
        .width(320.)
        .selected_text(short(&label, 38))
        .show_ui(ui, |ui| {
            for (&id, project) in &ledger.projects {
                let name = project.label();
                ui.selectable_value(value, id, short(&name, 48))
                    .on_hover_text(name);
            }
        })
        .response
        .on_hover_text(label);
}

pub fn local_text(at: Time) -> String {
    at.with_timezone(&Local)
        .format("%Y-%m-%d %H:%M:%S")
        .to_string()
}

pub struct ProjectEditor {
    id: Option<u64>,
    name: String,
    client: String,
    rate: String,
    billable: bool,
    allowed: String,
    confirming: bool,
    error: Option<String>,
}

pub enum Edit {
    Keep,
    Cancel,
    Project(Ledger, Option<u64>),
    Entry(Ledger),
}

impl ProjectEditor {
    pub fn new(ledger: &Ledger, id: Option<u64>) -> Self {
        let project = id.map(|key| &ledger.projects[&key]);
        Self {
            id,
            name: project.map(|p| p.name.clone()).unwrap_or_default(),
            client: project.map(|p| p.client.clone()).unwrap_or_default(),
            rate: project
                .map(|p| money(p.rate))
                .unwrap_or_else(|| "0.00".into()),
            billable: project.is_some_and(|p| p.billable),
            allowed: project.map(|p| p.apps.join(", ")).unwrap_or_default(),
            confirming: false,
            error: None,
        }
    }

    fn apply(&self, ledger: &Ledger) -> Result<Edit> {
        let project = Project {
            client: self.client.trim().to_owned(),
            name: self.name.trim().to_owned(),
            rate: parse_rate(&self.rate)?,
            billable: self.billable,
            apps: apps(&self.allowed)?,
        };
        let mut next = ledger.clone();
        let id = next.set_project(self.id, project)?;
        Ok(Edit::Project(next, Some(id)))
    }

    pub fn show(&mut self, ctx: &Context, t: Palette, ledger: &Ledger) -> Edit {
        let mut result = Edit::Keep;
        let used = self.id.is_some_and(|id| ledger.project_in_use(id));
        let modal=Modal::new("project".into()).frame(p::card(t)).show(ctx,|ui| {
            ui.set_width(530.);
            ui.label(p::section(if self.id.is_some() {"Edit project"} else {"New project"}));
            if self.confirming {
                ui.label("Remove this unused project, its rate and its application list?");
                ui.horizontal(|ui| {
                    if ui.button("Keep project").clicked(){self.confirming=false;}
                    if ui.button("Confirm removal").clicked() && let Some(id)=self.id && !used {
                        let mut book=ledger.clone();
                        book.projects.remove(&id);
                        result=Edit::Project(book,None);
                    }
                });
                return;
            }
            ScrollArea::vertical().max_height(ctx.content_rect().height()-175.).show(ui,|ui| {
                ui.add_enabled_ui(!used,|ui| {
                    field(ui,"Client",&mut self.client,"Bill-to name",100);
                    field(ui,"Project",&mut self.name,"Project name",100);
                });
                if used { ui.label(p::small(t,"Names are fixed once time exists. Changes to rates affect only new work.")); }
                ui.horizontal_wrapped(|ui| {
                    ui.label(format!("{} / hour",ledger.settings.currency));
                    ui.add(TextEdit::singleline(&mut self.rate).char_limit(14).desired_width(95.));
                    ui.checkbox(&mut self.billable,"Billable by default");
                });
                ui.label(p::section("Optional app timing"));
                ui.label(p::small(t,"Choose executable names to count only while in the foreground. Leave blank for manual time. Saving never starts timing."));
                ui.horizontal(|ui| {
                    ui.add(TextEdit::singleline(&mut self.allowed).desired_width(336.).hint_text("editor.exe, studio.exe"));
                    if ui.button("Choose EXE…").clicked()
                        && let Some(path)=rfd::FileDialog::new().add_filter("Application",&["exe"]).pick_file()
                        && let Some(name)=path.file_name().and_then(|n|n.to_str())
                    {
                        if !self.allowed.trim().is_empty() {self.allowed.push_str(", ");}
                        self.allowed.push_str(name);
                    }
                });
                if let Ok(names)=apps(&self.allowed) && !names.is_empty() {
                    ui.label(p::small(t, format!("Match by name, not path: {}",names.join(" • "))));
                }
            });
            if let Some(error)=&self.error { ui.colored_label(t.danger,error); }
            ui.horizontal(|ui| {
                if p::primary(ui,t,"Save project").clicked() ||
                    ui.input_mut(|i|i.consume_key(Modifiers::CTRL,Key::Enter)) {
                    match self.apply(ledger) {
                        Ok(outcome)=>result=outcome,
                        Err(e)=>self.error=Some(e.to_string()),
                    }
                }
                if ui.button("Cancel").clicked(){result=Edit::Cancel;}
                if self.id.is_some() && !used && ui.button("Remove…").clicked(){self.confirming=true;}
            });
        });
        if modal.should_close() {
            Edit::Cancel
        } else {
            result
        }
    }
}

pub struct EntryEditor {
    id: Option<u64>,
    project: u64,
    start: String,
    end: String,
    rate: String,
    billable: bool,
    note: String,
    confirming: bool,
    error: Option<String>,
}

impl EntryEditor {
    pub fn new(ledger: &Ledger, project: u64, id: Option<u64>) -> Self {
        let old = id.map(|id| &ledger.entries[&id]);
        let selected = old.map_or(project, |e| e.project);
        let profile = &ledger.projects[&selected];
        let now = Utc::now().with_nanosecond(0).unwrap();
        Self {
            id,
            project: selected,
            start: local_text(old.map_or(now - TimeDelta::minutes(30), |e| e.start)),
            end: local_text(old.map_or(now, |e| e.end)),
            note: old.map(|e| e.note.clone()).unwrap_or_default(),
            rate: money(old.map_or(profile.rate, |e| e.rate)),
            billable: old.map_or(profile.billable, |e| e.billable),
            confirming: false,
            error: None,
        }
    }

    fn value(&self, old: Option<&Entry>) -> Result<Entry> {
        let parse = |value: &str, time: Option<Time>| -> Result<Time> {
            if let Some(at) = time
                && local_text(at) == value
            {
                return Ok(at);
            }
            parse_time(value, &Local)
        };
        let start = parse(&self.start, old.map(|e| e.start))?;
        let end = parse(&self.end, old.map(|e| e.end))?;
        let mut activity = old.and_then(|e| e.activity.clone());
        if let (Some(e), Some(a)) = (old, &mut activity)
            && (start != e.start || end != e.end)
        {
            a.quiet_tail = 0;
        }
        let entry = Entry {
            start,
            end,
            activity,
            project: self.project,
            rate: parse_rate(&self.rate)?,
            note: self.note.trim().to_owned(),
            billable: self.billable,
            reviewed: false,
            invoice: None,
        };
        entry.validate()?;
        Ok(entry)
    }

    fn save(&self, ledger: &Ledger, mut entry: Entry, approved: bool) -> Result<Edit> {
        let mut next = ledger.clone();
        entry.reviewed = approved;
        next.set_entry(self.id, entry, Utc::now())?;
        Ok(Edit::Entry(next))
    }

    fn fields(&mut self, ui: &mut Ui, t: Palette, ledger: &Ledger, old: Option<&Entry>) {
        if let Some(e) = old
            && let Some(a) = &e.activity
        {
            ui.label(p::small(t, format!("Captured • {}", a.label())));
            if a.quiet_tail > 0 && self.end == local_text(e.end) {
                if u64::from(a.quiet_tail) < e.seconds() {
                    if ui
                        .button(format!("Trim final {} quiet seconds", a.quiet_tail))
                        .clicked()
                    {
                        self.end = local_text(e.end - TimeDelta::seconds(i64::from(a.quiet_tail)));
                    }
                } else {
                    ui.colored_label(
                        t.warning,
                        "The entire interval was quiet. Check it before approval.",
                    );
                }
            }
        }
        ui.horizontal_wrapped(|ui| {
            let prior = self.project;
            project_picker(ui, ledger, &mut self.project);
            if prior != self.project || ui.button("Use defaults").clicked() {
                let p = &ledger.projects[&self.project];
                self.rate = money(p.rate);
                self.billable = p.billable;
            }
        });
        ui.label(p::small(t, "Windows local time • YYYY-MM-DD HH:MM[:SS]"));
        field(ui, "Started", &mut self.start, "YYYY-MM-DD HH:MM", 19);
        field(ui, "Ended", &mut self.end, "YYYY-MM-DD HH:MM", 19);
        field(
            ui,
            "Description",
            &mut self.note,
            "Visible on invoice and timesheet",
            300,
        );
        ui.horizontal_wrapped(|ui| {
            ui.label(format!("{} / hour", ledger.settings.currency));
            ui.add(
                TextEdit::singleline(&mut self.rate)
                    .desired_width(98.)
                    .char_limit(14),
            );
            ui.checkbox(&mut self.billable, "Billable");
        });
    }

    pub fn show(&mut self, ctx: &Context, t: Palette, ledger: &Ledger) -> Edit {
        let mut result = Edit::Keep;
        let old = self.id.map(|id| &ledger.entries[&id]);
        let modal = Modal::new("time-entry".into())
            .frame(p::card(t))
            .show(ctx, |ui| {
                ui.set_width(550.);
                ui.label(p::section(
                    self.id
                        .map(|id| format!("Review entry #{id}"))
                        .unwrap_or_else(|| "Manual time".into()),
                ));
                if self.confirming {
                    ui.label("Permanently remove this unbilled time entry?");
                    ui.horizontal(|ui| {
                        if ui.button("Keep entry").clicked() {
                            self.confirming = false;
                        }
                        if ui.button("Confirm removal").clicked()
                            && let Some(id) = self.id
                        {
                            let mut next = ledger.clone();
                            match next.remove_entry(id) {
                                Ok(()) => result = Edit::Entry(next),
                                Err(e) => self.error = Some(e.to_string()),
                            }
                        }
                    });
                    return;
                }
                ScrollArea::vertical()
                    .max_height(ctx.content_rect().height() - 215.)
                    .show(ui, |ui| {
                        self.fields(ui, t, ledger, old);
                    });
                let parsed = self.value(old);
                let mut approvable = false;
                match &parsed {
                    Ok(entry) => {
                        if let Some(other) = ledger.conflict(self.id, entry) {
                            let e = &ledger.entries[&other];
                            ui.colored_label(
                                t.warning,
                                format!(
                                    "Overlaps #{other}: {} – {}. Adjust times or save as a draft.",
                                    local_text(e.start),
                                    local_text(e.end)
                                ),
                            );
                        } else if entry.end > Utc::now() {
                            ui.colored_label(t.warning, "Future time cannot be approved.");
                        } else {
                            approvable = true;
                            let cost = if entry.billable {
                                amount(entry.seconds(), entry.rate)
                            } else {
                                0
                            };
                            ui.label(format!(
                                "{}   •   {} {}   •   No overlap",
                                elapsed(entry.seconds()),
                                ledger.settings.currency,
                                money(cost)
                            ));
                        }
                    }
                    Err(e) => {
                        ui.colored_label(t.warning, e.to_string());
                    }
                }
                if let Some(error) = &self.error {
                    ui.colored_label(t.danger, error);
                }
                ui.horizontal_wrapped(|ui| {
                    let approve = ui
                        .add_enabled_ui(approvable, |ui| {
                            p::primary(ui, t, "Approve & save").clicked()
                        })
                        .inner;
                    let draft = ui
                        .add_enabled(parsed.is_ok(), Button::new("Save draft"))
                        .clicked();
                    if (approve || draft)
                        && let Ok(entry) = parsed
                    {
                        match self.save(ledger, entry, approve) {
                            Ok(edit) => result = edit,
                            Err(e) => self.error = Some(e.to_string()),
                        }
                    }
                    if ui.button("Cancel").clicked() {
                        result = Edit::Cancel;
                    }
                    if old.is_some() && ui.button("Remove…").clicked() {
                        self.confirming = true;
                    }
                });
            });
        if modal.should_close() {
            Edit::Cancel
        } else {
            result
        }
    }
}

pub fn validate_settings(ledger: &Ledger, settings: &crate::ledger::Settings) -> Result<()> {
    settings.validate()?;
    ensure!(
        ledger.projects.is_empty() || ledger.settings.currency == settings.currency,
        "Currency is fixed while projects exist."
    );
    Ok(())
}
