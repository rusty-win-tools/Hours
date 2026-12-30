use crate::{
    editor::short,
    ledger::{Invoice, Ledger, Period, Row, Status, elapsed, money},
};
use anyhow::{Context as _, Result};
use chrono::{Datelike, Local, NaiveDate, TimeDelta};
use pulse_ui::{self as p, Latest, Palette, egui::*};
use std::{sync::Arc, thread};

#[derive(Clone, PartialEq)]
struct Range {
    from: String,
    to: String,
    client: Option<String>,
    billable_only: bool,
}

impl Range {
    fn month() -> Self {
        let today = Local::now().date_naive();
        Self {
            from: today.with_day(1).unwrap().to_string(),
            to: today.to_string(),
            client: None,
            billable_only: true,
        }
    }

    fn period(&self) -> Result<Period> {
        let day = |s: &str| {
            NaiveDate::parse_from_str(s.trim(), "%Y-%m-%d").context("Use dates like 2028-09-18.")
        };
        let period = Period {
            from: day(&self.from)?,
            to: day(&self.to)?,
            client: self.client.clone(),
            billable_only: self.billable_only,
        };
        period.validate()?;
        Ok(period)
    }

    fn controls(&mut self, ui: &mut Ui, t: Palette, clients: &[String]) {
        p::panel(ui, t, |ui| {
            ui.horizontal_wrapped(|ui| {
                ui.label("From");
                ui.add(
                    TextEdit::singleline(&mut self.from)
                        .desired_width(100.)
                        .char_limit(10),
                );
                ui.label("to");
                ui.add(
                    TextEdit::singleline(&mut self.to)
                        .desired_width(100.)
                        .char_limit(10),
                );
                if ui.button("This month").clicked() {
                    let range = Self::month();
                    self.from = range.from;
                    self.to = range.to;
                }
                if ui.button("Last 7 days").clicked() {
                    let today = Local::now().date_naive();
                    self.from = (today - TimeDelta::days(6)).to_string();
                    self.to = today.to_string();
                }
            });
            ui.horizontal_wrapped(|ui| {
                let chosen = self.client.as_deref().unwrap_or("All clients");
                ComboBox::from_id_salt("client")
                    .width(240.)
                    .selected_text(short(chosen, 28))
                    .show_ui(ui, |ui| {
                        ui.selectable_value(&mut self.client, None, "All clients");
                        for client in clients {
                            ui.selectable_value(
                                &mut self.client,
                                Some(client.clone()),
                                short(client, 46),
                            )
                            .on_hover_text(client);
                        }
                    });
                ui.checkbox(&mut self.billable_only, "Billable only");
            });
            ui.label(p::small(t,"Inclusive dates by local start. Only Ready entries are eligible for a new invoice."));
        });
    }
}

#[derive(Default)]
struct Totals {
    seconds: u64,
    ready_seconds: u64,
    ready: u64,
    billed: u64,
    pending: usize,
}

impl Totals {
    fn from(rows: &[Row]) -> Self {
        let mut result = Self::default();
        for row in rows {
            result.seconds += row.line.seconds;
            match row.status {
                Status::Ready => {
                    result.ready += row.cents();
                    result.ready_seconds += row.line.seconds;
                }
                Status::Billed(_) => result.billed += row.cents(),
                Status::Review | Status::Conflict(_) => result.pending += 1,
                Status::NonBillable => {}
            }
        }
        result
    }
}

pub enum Action {
    None,
    Edit(u64),
    Invoice(Invoice),
    Csv(Arc<Vec<Row>>),
    Error(String),
}

pub struct Sheet {
    range: Range,
    rows: Arc<Vec<Row>>,
    totals: Totals,
    dirty: bool,
    loading: Option<Arc<Latest<Result<Vec<Row>>>>>,
    error: Option<String>,
}

impl Sheet {
    pub fn new() -> Self {
        Self {
            range: Range::month(),
            rows: Arc::default(),
            totals: Totals::default(),
            dirty: true,
            loading: None,
            error: None,
        }
    }

    pub fn invalidate(&mut self) {
        self.dirty = true;
        self.rows = Arc::default();
        self.totals = Totals::default();
        self.error = None;
    }

    fn refresh(&mut self, ctx: &Context, ledger: &Arc<Ledger>) {
        if let Some(loader) = &self.loading
            && let Some(result) = loader.take()
        {
            self.loading = None;
            if !self.dirty {
                match result {
                    Ok(rows) => {
                        self.totals = Totals::from(&rows);
                        self.rows = Arc::new(rows);
                    }
                    Err(e) => self.error = Some(e.to_string()),
                }
            }
        }
        if self.dirty && self.loading.is_none() {
            self.dirty = false;
            match self.range.period() {
                Ok(period) => {
                    let result = Latest::new(ctx);
                    let send = result.clone();
                    let snapshot = ledger.clone();
                    thread::spawn(move || send.post(snapshot.report(&period, &Local)));
                    self.loading = Some(result);
                }
                Err(error) => self.error = Some(error.to_string()),
            }
        }
    }

    pub fn show(
        &mut self,
        ui: &mut Ui,
        t: Palette,
        ledger: &Arc<Ledger>,
        clients: &[String],
    ) -> Action {
        let mut action = Action::None;
        ui.heading("Timesheet");
        let old = self.range.clone();
        if self
            .range
            .client
            .as_ref()
            .is_some_and(|c| !clients.contains(c))
        {
            self.range.client = None;
        }
        self.range.controls(ui, t, clients);
        if self.range != old {
            self.invalidate();
        }
        self.refresh(ui.ctx(), ledger);
        if self.loading.is_some() {
            ui.horizontal(|ui| {
                ui.spinner();
                ui.label("Checking hours and overlaps…");
            });
            return action;
        }
        if let Some(error) = &self.error {
            ui.colored_label(t.danger, error);
            return action;
        }
        if self.rows.is_empty() {
            p::empty(
                ui,
                t,
                "\u{e9d2}",
                "No matching entries",
                "Adjust the dates, client or billable filter. New time is available after you stop the timer or save a manual entry.",
            );
            return action;
        }
        let currency = &ledger.settings.currency;
        let totals = &self.totals;
        ui.horizontal_wrapped(|ui| {
            p::badge(ui, t, &format!("{} total", elapsed(totals.seconds)));
            ui.label(format!(
                "Ready  {}  •  {currency} {}",
                elapsed(totals.ready_seconds),
                money(totals.ready)
            ));
            ui.label(format!("Billed  {currency} {}", money(totals.billed)));
        });
        ui.horizontal_wrapped(|ui| {
            if ui
                .add_enabled_ui(self.range.client.is_some() && totals.ready > 0, |ui| {
                    p::primary(ui, t, "Preview invoice").clicked()
                })
                .inner
                && let Some(client) = &self.range.client
            {
                action = match ledger.invoice(client, &self.rows, Local::now().date_naive()) {
                    Ok(invoice) => Action::Invoice(invoice),
                    Err(e) => Action::Error(e.to_string()),
                };
            }
            if ui.button("Export CSV").clicked() {
                action = Action::Csv(self.rows.clone());
            }
            if self.range.client.is_none() {
                ui.label(p::small(t, "Select a client to invoice."));
            }
            if totals.pending > 0 {
                ui.colored_label(t.warning, format!("{} need review", totals.pending));
            }
        });
        row(
            ui,
            t,
            [
                "Start",
                "Client / project",
                "Time",
                "Rate",
                "Amount",
                "Status",
            ],
            true,
            false,
        );
        ScrollArea::vertical().id_salt("sheet-list").show_rows(
            ui,
            p::ROW,
            self.rows.len(),
            |ui, range| {
                for i in range {
                    let r = &self.rows[i];
                    let l = &r.line;
                    let label = format!("{} / {}", r.client, l.project);
                    let status = r.status.label();
                    let start = l.start.get(..16).unwrap_or(&l.start);
                    if row(
                        ui,
                        t,
                        [
                            start,
                            &label,
                            &elapsed(l.seconds),
                            &money(l.rate),
                            &money(r.cents()),
                            &status,
                        ],
                        false,
                        r.status.needs_review(),
                    )
                    .on_hover_text(format!(
                        "{}  •  {status}\n{} – {}\n{}",
                        label, l.start, l.end, l.note
                    ))
                    .clicked()
                    {
                        action = Action::Edit(l.entry);
                    }
                }
            },
        );
        action
    }
}

fn row(ui: &mut Ui, t: Palette, c: [&str; 6], header: bool, selected: bool) -> Response {
    p::row(
        ui,
        t,
        &[
            (c[0], 0.22, Align::Min),
            (c[1], 0.22, Align::Min),
            (c[2], 0.13, Align::Max),
            (c[3], 0.12, Align::Max),
            (c[4], 0.14, Align::Max),
            (c[5], 0.17, Align::Min),
        ],
        header,
        selected,
    )
}

pub enum PreviewAction {
    Save,
    Cancel,
    Keep,
}

fn detail(ui: &mut Ui, text: String) {
    ui.add_sized(
        [ui.available_width(), 23.],
        Label::new(&text).halign(Align::Min).truncate(),
    )
    .on_hover_text(text);
}

pub fn preview(
    ctx: &Context,
    t: Palette,
    invoice: &Invoice,
    history: bool,
    resuming: bool,
) -> PreviewAction {
    let mut action = PreviewAction::Keep;
    let modal = Modal::new("invoice-preview".into()).frame(p::card(t)).show(ctx, |ui| {
        ui.set_width(635.);
        let kind = if resuming { "Reserved invoice" } else if history { "Billed invoice" } else { "Invoice preview" };
        ui.label(p::section(format!("{kind}   •   {}", invoice.code())));
        detail(ui, format!("From: {}  •  {}", invoice.issuer, invoice.contact));
        detail(ui, format!("Bill to: {}", invoice.client));
        detail(ui, format!("Issued {}   •   Due {}   •   {}", invoice.issued, invoice.due, invoice.terms));
        ui.separator();
        ScrollArea::vertical().id_salt(("invoice-lines", invoice.number))
            .max_height((ctx.content_rect().height() - 342.).max(100.))
            .show_rows(ui, 46. + ui.spacing().item_spacing.y, invoice.lines.len(), |ui, range| {
                for line in &invoice.lines[range] {
                    detail(ui, format!("#{}  •  {} at {} / h  →  {}   •   {}", line.entry,
                        elapsed(line.seconds), money(line.rate), money(line.cents()), line.project));
                    detail(ui, format!("{} – {}  •  {}", line.start, line.end, line.note));
                }
            });
        ui.label(p::section(format!("{}   •   Total {} {}",elapsed(invoice.seconds()),invoice.currency,money(invoice.total()))));
        if !history {
            ui.label(p::small(t,"Saving locks these entries as billed. Choose a new HTML file. You can re-export the same invoice later."));
        }
        ui.horizontal(|ui| {
            let button=if history{"Save copy"}else if resuming{"Finish & save HTML"}else{"Issue & save HTML"};
            if p::primary(ui,t,button).clicked(){action=PreviewAction::Save;}
            if ui.button(if history {"Close"} else {"Cancel"}).clicked(){action=PreviewAction::Cancel;}
        });
    });
    if modal.should_close() {
        PreviewAction::Cancel
    } else {
        action
    }
}
