![Rusty Hours](docs/images/banner.svg)

# Hours

[Download the latest Windows build](https://github.com/rusty-win-tools/Hours/releases/latest)

Hours is an offline Windows time ledger. It starts with timing **off**. No account, web service, global input hook or background service is required.

## From project to invoice

1. **Settings** — set your invoice name, optional contact and payment terms, due period, currency and idle cutoff. This ledger uses one currency with two decimal places. Set it before adding projects.
2. **Projects** — create a client/project pair, choose its hourly rate and whether new entries are billable. Rates are copied onto entries; editing a project does not reprice old work. Client and project names lock once time exists. You can remove projects without entries.
3. **Timer** — add time manually, or select a project with executable names and confirm **Start timing**. Switch to the selected application to count time. Stop with **Stop & review**. The enabled indicator stays visible on every page. Editing is disabled while timing. Closing Hours stops the session and saves captured intervals as drafts.
4. **Review** — select a row to change project, description, start/end, rate or billability. Use Windows local dates and 24-hour times (`YYYY-MM-DD HH:MM[:SS]`). Check flagged idle tails and trim them if appropriate. **Save draft** keeps an entry out of billing. **Approve & save** requires valid times, no future work and no overlap with any project, including billed entries. Adjacent intervals are fine. Only unbilled entries can be edited or removed.
5. **Timesheet** — choose inclusive dates and optionally a client. Each entry belongs to its local start date, including overnight work. CSV exports the visible rows with status; drafts, conflicts and non-billable entries show a zero amount. Exporting CSV never records billing.
6. Select **one client**, then **Preview invoice**. Only reviewed, billable, unbilled entries without overlaps are included. Confirm **Issue & save HTML** and choose a new file. Open the self-contained HTML locally to print or use Windows' Print to PDF. No mail is sent. **Invoices** can save another copy with the same number and original terms. Issued lines are locked and excluded from future invoices.

Charges are calculated in integer cents, rounding each line to the nearest cent (half up) from elapsed seconds. No tax, currency conversion, payment processing or credit notes are provided. Check the preview before issuing. Existing files are never overwritten. If recording is interrupted, Hours reserves the invoice and offers to finish the **same** invoice, not create another one.

**Shortcuts:** Ctrl+T request start / stop · Ctrl+N manual entry · Ctrl+P new project · Ctrl+E timesheet · Ctrl+F search on Review · Ctrl+B toggle sidebar.

## What app timing records

- App timing is optional and must be confirmed each session. Enter exact `.exe` basenames or pick executable files. Matching is case-insensitive by **name**, not full path; different installations with the same name match. A browser rule counts the browser as a whole, not specific sites.
- About once a second while enabled, Hours checks the foreground process with Windows APIs and the age of the session's last input using `GetLastInputInfo`. Only selected executable names, timing, project/rate and idle-review details are saved. Nonmatches are discarded. No titles, window contents, screenshots, URLs, keystrokes, typed data or mouse positions are collected.
- Only confirmed intervals count. Switching away, inaccessible processes, idle time, clock changes or long sampling gaps interrupt an interval. At the 1–30 minute idle cutoff, Hours excludes the quiet tail back to the last input. Reading or calls can be quiet too; always review. Sampling can miss brief switches and undercount at boundaries. A session ends after 24 hours at most.
- Data is plain local JSON in `%LOCALAPPDATA%\Hours\hours.json`. During timing, `capture.json` checkpoints intervals and approximately every 15 seconds of active work. After an interruption, recover those intervals to Review; timing does not resume automatically. Session numbers prevent duplicate recovery. Keep private backups and protect exported files. App names and idle metadata are not included in invoices or CSV unless entered in descriptions.
- Entries are stored as UTC instants and displayed in the current Windows time zone. Ambiguous or nonexistent local times cannot be newly entered. Individual entries may span up to 24 elapsed hours. The local ledger supports 100,000 entries.

## Build and test

Use stable Rust (MSVC), Visual Studio C++ tools and the Windows SDK. Run `cargo test --locked` and `cargo clippy --all-targets --locked -- -D warnings`. Tests use synthetic process names, timestamps and in-memory invoice transactions, **not** local activity. Run `.\release.ps1` to build into `dist`. Use `-Architecture x64` or `-Architecture arm64` with the corresponding toolchain.
