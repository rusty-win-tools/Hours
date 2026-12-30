use crate::ledger::{Invoice, Row, elapsed, money};
use anyhow::{Result, ensure};
use std::{fmt::Write as _, fs::File, io::Write as _, path::Path};

pub fn write_new(path: &Path, extension: &str, bytes: &[u8]) -> Result<()> {
    ensure!(
        path.extension()
            .is_some_and(|s| s.eq_ignore_ascii_case(extension)),
        "Choose a .{extension} filename."
    );
    let mut file = File::create_new(path)?;
    file.write_all(bytes)?;
    file.sync_all()?;
    Ok(())
}

fn cell(text: &str) -> String {
    if text.trim_start().starts_with(['=', '+', '-', '@']) {
        format!("'{text}")
    } else {
        text.to_owned()
    }
}

pub fn timesheet(rows: &[Row], currency: &str) -> Result<Vec<u8>> {
    let mut writer = csv::WriterBuilder::new()
        .terminator(csv::Terminator::CRLF)
        .from_writer(Vec::new());
    writer.write_record([
        "Entry",
        "Client",
        "Project",
        "Start",
        "End",
        "Duration",
        "Seconds",
        "Description",
        "Billable",
        "Status",
        "Currency",
        "Hourly rate",
        "Amount",
    ])?;
    for row in rows {
        let line = &row.line;
        writer.write_record([
            line.entry.to_string(),
            cell(&row.client),
            cell(&line.project),
            line.start.clone(),
            line.end.clone(),
            elapsed(line.seconds),
            line.seconds.to_string(),
            cell(&line.note),
            row.billable.to_string(),
            row.status.label(),
            currency.to_owned(),
            money(line.rate),
            money(row.cents()),
        ])?;
    }
    Ok(writer.into_inner()?)
}

fn html(text: &str) -> String {
    text.replace('&', "&amp;")
        .replace('<', "&lt;")
        .replace('>', "&gt;")
        .replace('"', "&quot;")
        .replace('\'', "&#39;")
}

pub fn invoice(invoice: &Invoice) -> String {
    let mut out = String::from(
        r#"<!doctype html>
<html lang="en"><head><meta charset="utf-8">
<meta name="viewport" content="width=device-width, initial-scale=1">
<meta http-equiv="Content-Security-Policy" content="default-src 'none'; style-src 'unsafe-inline'">
<style>
@page { margin: 16mm; }
body { margin: 2em auto; padding: 0 4%; max-width: 60em; color: #152632; font: 15px/1.5 "Segoe UI", sans-serif; }
header, .terms { display:flex; justify-content:space-between; align-items:baseline; gap:2em; }
header { border-bottom: 3px solid #166855; }
h1, h2 { font-weight: 600; margin: 0.25em 0; }
strong { color: #166855; } p { overflow-wrap:anywhere; }
table { border-collapse: collapse; width:100%; margin: 2em 0; }
td, th { padding: 0.8em 0.5em; border-bottom: 1px solid #bbcbd1; text-align:right; }
td:first-child, th:first-child { text-align:left; overflow-wrap:anywhere; }
td:not(:first-child), th:not(:first-child) { white-space: nowrap; font-variant-numeric: tabular-nums; }
th { background: #ebf4f1; }
tr { break-inside: avoid; }
small { display:block; color:#425767; }
.total { text-align:right; font-size:1.35em; break-inside:avoid; }
@media print { body { font-size:10pt; margin:0; padding:0; } }
</style>"#,
    );
    let code = invoice.code();
    let _ = write!(
        out,
        "<title>Invoice {code}</title></head><body><header><h1>Invoice</h1><h2>{code}</h2></header>"
    );
    let _ = write!(
        out,
        "<div class=\"terms\"><p>From<br><strong>{}</strong><br>{}</p><p>Bill to<br><strong>{}</strong></p><p>Issued {}<br>Due {}</p></div>",
        html(&invoice.issuer),
        html(&invoice.contact),
        html(&invoice.client),
        invoice.issued,
        invoice.due
    );
    out.push_str("<table><thead><tr><th>Service period &amp; description</th><th>Time (h:mm:ss)</th><th>Rate / h</th><th>Amount</th></tr></thead><tbody>");
    for line in &invoice.lines {
        let _ = write!(
            out,
            "<tr><td><strong>{}</strong><small>{} – {}</small>{}</td><td>{}</td><td>{}</td><td>{}</td></tr>",
            html(&line.project),
            html(&line.start),
            html(&line.end),
            html(&line.note),
            elapsed(line.seconds),
            money(line.rate),
            money(line.cents())
        );
    }
    let _ = write!(
        out,
        "</tbody></table><p class=\"total\">Total due &nbsp; <strong>{} {}</strong><small>{} hours worked</small></p>",
        html(&invoice.currency),
        money(invoice.total()),
        elapsed(invoice.seconds())
    );
    if !invoice.terms.is_empty() {
        let _ = write!(out, "<h2>Payment terms</h2><p>{}</p>", html(&invoice.terms));
    }
    out.push_str("</body></html>");
    out
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::ledger::{Line, Status};

    fn row() -> Row {
        Row {
            client: "A & B".into(),
            billable: true,
            status: Status::Ready,
            line: Line {
                entry: 42,
                project: "=1+1".into(),
                start: "2028-02-29 01:30:00 +00:00".into(),
                end: "2028-02-29 02:00:00 +00:00".into(),
                seconds: 1800,
                rate: 2500,
                note: "Design, \"review\" <small>markup</small>".into(),
            },
        }
    }

    #[test]
    fn csv_quotes_fields_and_does_not_charge_drafts() {
        let mut draft = row();
        draft.status = Status::Review;
        let bytes = timesheet(&[row(), draft], "USD").unwrap();
        let mut reader = csv::Reader::from_reader(bytes.as_slice());
        let rows: Vec<_> = reader.records().map(Result::unwrap).collect();
        assert_eq!(&rows[0][2], "'=1+1");
        assert_eq!(&rows[0][7], row().line.note);
        assert_eq!(&rows[0][12], "12.50");
        assert_eq!(&rows[1][12], "0.00");
    }

    #[test]
    fn html_escapes_user_text_and_includes_terms_amount_and_due_date() {
        let inv = Invoice {
            number: 29,
            issued: "2028-02-29".parse().unwrap(),
            due: "2028-03-15".parse().unwrap(),
            issuer: "<Example>".into(),
            contact: "Address".into(),
            client: row().client,
            currency: "USD".into(),
            terms: "Net 15".into(),
            lines: vec![row().line],
        };
        let page = invoice(&inv);
        assert!(page.contains("INV-00029") && page.contains("USD 12.50"));
        assert!(page.contains("Due 2028-03-15") && page.contains("Net 15"));
        assert!(page.contains("A &amp; B") && page.contains("&lt;Example&gt;"));
        assert!(!page.contains("<small>markup</small>"));
    }
}
