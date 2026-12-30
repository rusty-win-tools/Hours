use super::*;
use chrono::FixedOffset;

fn at(text: &str) -> Time {
    parse_time(text, &Utc).unwrap()
}

fn ledger() -> (Ledger, u64) {
    let mut ledger = Ledger::default();
    ledger.settings.issuer = "Example Studio".into();
    let project = Project {
        client: "Synthetic Client".into(),
        name: "Workshop".into(),
        rate: 12_345,
        billable: true,
        apps: apps("editor.exe").unwrap(),
    };
    let key = ledger.set_project(None, project).unwrap();
    (ledger, key)
}

fn entry(project: u64, start: &str, end: &str) -> Entry {
    Entry {
        project,
        start: at(start),
        end: at(end),
        note: "Design".into(),
        rate: 12_345,
        billable: true,
        reviewed: true,
        activity: None,
        invoice: None,
    }
}

fn period() -> Period {
    Period {
        from: "2028-02-29".parse().unwrap(),
        to: "2028-02-29".parse().unwrap(),
        client: None,
        billable_only: true,
    }
}

fn one_invoice() -> (Ledger, Invoice, u64) {
    let (mut ledger, project) = ledger();
    let id = ledger
        .set_entry(
            None,
            entry(project, "2028-02-29 10:00", "2028-02-29 10:30"),
            at("2028-03-01 00:00"),
        )
        .unwrap();
    let rows = ledger.report(&period(), &Utc).unwrap();
    let invoice = ledger
        .invoice("Synthetic Client", &rows, "2028-03-01".parse().unwrap())
        .unwrap();
    (ledger, invoice, id)
}

#[test]
fn integer_rates_and_half_cent_rounding_never_use_binary_floats() {
    assert_eq!(parse_rate("12.7").unwrap(), 1270);
    assert_eq!(parse_rate("9").unwrap(), 900);
    assert_eq!(amount(1800, 12_345), 6173);
    assert_eq!(amount(1, 1799), 0);
    assert_eq!(amount(1, 1800), 1);
    for invalid in [
        "-10",
        "",
        "1.234",
        "1e3",
        "NaN",
        "123456789123456789123456789",
    ] {
        assert!(parse_rate(invalid).is_err());
    }
    assert_eq!(
        apps("Editor.EXE, editor.exe; sketch.exe").unwrap(),
        ["editor.exe", "sketch.exe"]
    );
    for rejected in ["*", "*.exe", r"C:\test.exe", "wrong.txt"] {
        assert!(apps(rejected).is_err());
    }
}

#[test]
fn overlap_across_projects_blocks_both_and_touching_endpoints_are_allowed() {
    let (mut ledger, project) = ledger();
    let mut alternate = ledger.projects[&project].clone();
    alternate.name = "Another".into();
    let alt = ledger.set_project(None, alternate).unwrap();
    let now = at("2028-03-01 00:00");
    let first = ledger
        .set_entry(
            None,
            entry(project, "2028-02-29 09:00", "2028-02-29 10:00"),
            now,
        )
        .unwrap();
    ledger
        .set_entry(
            None,
            entry(project, "2028-02-29 10:00", "2028-02-29 11:00"),
            now,
        )
        .unwrap();
    let mut other = entry(alt, "2028-02-29 09:59", "2028-02-29 10:01");
    assert!(ledger.set_entry(None, other.clone(), now).is_err());
    other.reviewed = false;
    let duplicate = ledger.set_entry(None, other, now).unwrap();
    let conflicts = ledger.conflicts();
    assert_eq!(conflicts.len(), 3);
    assert_eq!(
        ledger.status(first, &conflicts),
        Status::Conflict(duplicate)
    );
    assert!(
        ledger
            .report(&period(), &Utc)
            .unwrap()
            .iter()
            .all(|r| r.cents() == 0)
    );
    ledger.remove_entry(duplicate).unwrap();
    assert!(ledger.conflicts().is_empty());
}

#[test]
fn reports_assign_overnight_entries_once_by_local_start_date_and_keep_the_rate() {
    let (mut ledger, project) = ledger();
    let now = at("2028-03-03 00:00");
    let e = entry(project, "2028-03-01 04:59", "2028-03-01 05:10");
    ledger.set_entry(None, e, now).unwrap();
    ledger.projects.get_mut(&project).unwrap().rate = 999;
    let east = FixedOffset::west_opt(5 * 3600).unwrap();
    assert!(ledger.report(&period(), &Utc).unwrap().is_empty());
    let rows = ledger.report(&period(), &east).unwrap();
    assert_eq!(rows[0].line.seconds, 660);
    assert_eq!(rows[0].line.rate, 12345);
    assert!(parse_time("2027-02-29 19:30", &Utc).is_err());
    assert!(
        ledger
            .set_entry(
                None,
                entry(project, "2028-03-01 12:00", "2028-03-01 11:00"),
                now
            )
            .is_err()
    );
    assert!(
        ledger
            .set_entry(
                None,
                entry(project, "2028-03-03 09:00", "2028-03-03 10:00"),
                now
            )
            .is_err()
    );
}

#[test]
fn issuing_only_bills_approved_client_hours_and_preserves_the_export_snapshot() {
    let (mut book, invoice, id) = one_invoice();
    let project = book.entries[&id].project;
    let now = at("2028-03-01 00:00");
    let mut draft = entry(project, "2028-02-29 09:00", "2028-02-29 09:30");
    draft.reviewed = false;
    let draft_id = book.set_entry(None, draft, now).unwrap();
    let mut internal = entry(project, "2028-02-29 09:30", "2028-02-29 10:00");
    internal.billable = false;
    let internal_id = book.set_entry(None, internal, now).unwrap();
    let mut another = book.projects[&project].clone();
    another.client = "Other client".into();
    let other = book.set_project(None, another).unwrap();
    let other_id = book
        .set_entry(
            None,
            entry(other, "2028-02-29 13:00", "2028-02-29 14:00"),
            now,
        )
        .unwrap();
    let all = Period {
        billable_only: false,
        ..period()
    };
    let rows = book.report(&all, &Utc).unwrap();
    let candidate = book
        .invoice("Synthetic Client", &rows, invoice.issued)
        .unwrap();
    assert_eq!(candidate, invoice);
    let mut saved = Vec::new();
    book.issue(
        candidate,
        |state| {
            state.validate()?;
            saved = serde_json::to_vec(state)?;
            Ok(())
        },
        |inv| {
            assert!(crate::export::invoice(inv).contains("INV-00001"));
            Ok(())
        },
    )
    .unwrap();
    let mut restored: Ledger = serde_json::from_slice(&saved).unwrap();
    restored.settings.issuer = "New name".into();
    restored.validate().unwrap();
    assert_eq!(restored.invoices[&1], invoice);
    assert_eq!(restored.entries[&id].invoice, Some(1));
    for untouched in [draft_id, internal_id, other_id] {
        assert_eq!(restored.entries[&untouched].invoice, None);
    }
}

#[test]
fn failed_file_write_leaves_no_billed_entries_or_invoice() {
    let (mut ledger, invoice, id) = one_invoice();
    let result = ledger.issue(invoice, |_| Ok(()), |_| bail!("Synthetic disk error"));
    assert!(result.is_err());
    assert!(ledger.pending.is_none());
    assert!(ledger.invoices.is_empty());
    assert_eq!(ledger.entries[&id].invoice, None);
    assert_eq!(
        ledger.report(&period(), &Utc).unwrap()[0].status,
        Status::Ready
    );
}

#[test]
fn recovery_reuses_the_same_number_and_locks_billed_entries() {
    let (mut ledger, invoice, id) = one_invoice();
    assert_eq!(invoice.total(), 6173);
    assert_eq!(invoice.due.to_string(), "2028-03-31");
    let mut durable = Vec::new();
    let result = ledger.issue(
        invoice.clone(),
        |state| {
            if state.pending.is_none() {
                bail!("Synthetic commit failure");
            }
            durable = serde_json::to_vec(state)?;
            Ok(())
        },
        |_| Ok(()),
    );
    assert!(result.is_err());
    let mut ledger: Ledger = serde_json::from_slice(&durable).unwrap();
    ledger.validate().unwrap();
    assert!(ledger.remove_entry(id).is_err());
    assert_eq!(ledger.pending.as_ref(), Some(&invoice));
    ledger
        .issue(invoice.clone(), Ledger::validate, |copy| {
            assert_eq!(copy, &invoice);
            Ok(())
        })
        .unwrap();
    assert_eq!(ledger.entries[&id].invoice, Some(1));
    assert!(
        ledger
            .issue(invoice, Ledger::validate, |_| panic!(
                "second export not allowed"
            ))
            .is_err()
    );
    assert!(ledger.remove_entry(id).is_err());
    let e = entry(
        ledger.entries[&id].project,
        "2028-02-29 12:00",
        "2028-02-29 12:30",
    );
    assert!(
        ledger
            .set_entry(Some(id), e, at("2028-03-01 00:00"))
            .is_err()
    );
    let rows = ledger.report(&period(), &Utc).unwrap();
    assert_eq!(rows[0].status, Status::Billed(1));
    assert!(
        ledger
            .invoice("Synthetic Client", &rows, period().to)
            .is_err()
    );
}

#[test]
fn repeated_session_recovery_does_not_duplicate_review_rows() {
    let (mut ledger, project) = ledger();
    let mut draft = entry(project, "2028-02-29 12:00", "2028-02-29 12:30");
    draft.reviewed = false;
    draft.activity = Some(Activity {
        app: "editor.exe".into(),
        reason: EndReason::Interrupted,
        excluded: 5,
        quiet_tail: 0,
    });
    let session = Session {
        number: 1,
        entries: vec![draft],
    };
    assert_eq!(ledger.add_session(&session).unwrap(), 1);
    assert_eq!(ledger.add_session(&session).unwrap(), 0);
    let rows = ledger.report(&period(), &Utc).unwrap();
    assert_eq!(rows.len(), 1);
    assert_eq!(rows[0].status, Status::Review);
    assert_eq!(rows[0].cents(), 0);
}
