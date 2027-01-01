<p align="center"><img src="docs/images/banner.svg" width="100%" alt="Rusty Hours: Review work intervals and prepare invoices"></p>
<h1 align="center"><img src="docs/images/icon.svg" width="40" height="40" align="middle" alt=""> Rusty Hours</h1>
<p align="center">
  <a href="https://github.com/rusty-win-tools/Hours/actions/workflows/windows.yml"><img src="https://github.com/rusty-win-tools/Hours/actions/workflows/windows.yml/badge.svg?branch=main" alt="Windows CI and release"></a>
  <a href="https://github.com/rusty-win-tools/Hours/actions/workflows/security.yml"><img src="https://github.com/rusty-win-tools/Hours/actions/workflows/security.yml/badge.svg?branch=main" alt="Repository security"></a>
  <a href="LICENSE"><img src="https://img.shields.io/badge/license-MIT-blue" alt="MIT license"></a>
</p>
<p align="center"><a href="#windows-downloads">Install</a> &middot; <a href="#from-project-to-invoice">From project to invoice</a> &middot; <a href="#build-and-test">Build</a> &middot; <a href="https://github.com/rusty-win-tools/Hours/blob/main/docs/images/icon.ico?raw=true">Windows icon</a></p>

Hours is an offline Windows time ledger. It starts with timing **off**. No account, web service, global input hook or background service is required.

## Windows downloads

Choose the download that matches **Settings > System > About > System type**. No GitHub account is required.

| Your PC | Installer | Portable |
| --- | --- | --- |
| Intel or AMD (x64) | [Install x64](https://github.com/rusty-win-tools/Hours/releases/latest/download/Hours-windows-x64.msi) | [x64 ZIP](https://github.com/rusty-win-tools/Hours/releases/latest/download/Hours-windows-x64.zip) |
| Windows on Arm (ARM64) | [Install ARM64](https://github.com/rusty-win-tools/Hours/releases/latest/download/Hours-windows-arm64.msi) | [ARM64 ZIP](https://github.com/rusty-win-tools/Hours/releases/latest/download/Hours-windows-arm64.zip) |

- **Installer:** Close the app before updating. Run the MSI, then open **Rusty Hours** from Start. It installs for your account only. Uninstall in **Settings > Apps** without removing your data or portable copies.
- **Portable:** Extract the **entire ZIP** into a new folder and run `Hours.exe`. Keep `rusty-hours-engine.exe`, the runtime, resources and subfolders together.

Both formats contain the WinUI 3 app, its local Rust engine, .NET and the Windows App SDK.
`Hours.exe` alone is not a portable copy. To check the download in PowerShell, run
`Get-FileHash .\Hours-windows-x64.msi -Algorithm SHA256`, replacing the filename with your MSI or ZIP.
Compare the hash with the entry in [SHA256SUMS.txt](https://github.com/rusty-win-tools/Hours/releases/latest/download/SHA256SUMS.txt) from the same release.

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
- Data is plain local JSON in `%LOCALAPPDATA%\Rusty\Hours.WinUI\hours.json`. During timing, `capture.json` checkpoints intervals and approximately every 15 seconds of active work. After an interruption, recover those intervals to Review; timing does not resume automatically. Session numbers prevent duplicate recovery. Keep private backups and protect exported files. App names and idle metadata are not included in invoices or CSV unless entered in descriptions.
- Entries are stored as UTC instants and displayed in the current Windows time zone. Ambiguous or nonexistent local times cannot be newly entered. Individual entries may span up to 24 elapsed hours. The local ledger supports 100,000 entries.

## App updates

**App updates > Check for updates** compares this copy with the latest stable release on GitHub.
Turn on **Check automatically** for daily checks while the app is open and an in-app notice for each new version.
Checks are optional and off by default. They request only this app's public release address, never upload
your files or install anything. Check preferences and results are saved locally.

## Worksets and offline guide

Open **Worksets** from the sidebar or press **Ctrl+Alt+J**. Search page names,
saved worksets and the built-in guide. Press Enter to open the first matching page.
Choose **Build**, add pages in the order you use them, rearrange the steps and
save a named workset. Reopen it under **Saved** and choose a step to go there.
Press **Ctrl+Alt+J** again to pick up at the next step. A step changes the view;
it never automatically runs a command. Up to 24 worksets are stored locally in
`worksets.txt` alongside appearance settings.

## WinUI 3 and local builds

The Windows downloads use WinUI 3 and a local Rust engine. Settings and
Worksets live in `%LOCALAPPDATA%\Rusty\Hours.WinUI`, separate from the classic app.

For a framework-dependent build, use the .NET 10 SDK, Windows App Runtime 2, stable Rust
for MSVC, Visual C++ tools and the Windows SDK:

```powershell
dotnet build .\winui\RustyHours.csproj -c Release -r win-x64 -p:Platform=x64
cargo test --locked --release --manifest-path .\winui\engine\Cargo.toml
```

Open `Hours.exe` in the build output. Keep `rusty-hours-engine.exe` and
the other output files beside it. Press **Ctrl+Alt+J** for Worksets and help.

For a self-contained build, run `.\release.ps1` from the repository root.
It checks the Rust engine, publishes the WinUI project and verifies the ZIP
under `dist`. The root Cargo project also contains the classic interface.
GitHub Actions builds x64 and ARM64, checks the installers against the ZIPs,
and publishes both formats and checksums only for the PR merge at the tip of `main`.

## Build and test

Use stable Rust (MSVC), Visual Studio C++ tools and the Windows SDK. Run `cargo test --locked` and `cargo clippy --all-targets --locked -- -D warnings`. Tests use synthetic process names, timestamps and in-memory invoice transactions, **not** local activity. Run `.\release.ps1` to build into `dist`. Use `-Architecture x64` or `-Architecture arm64` with the corresponding toolchain.

### Build the Windows installer

From the repository root in PowerShell 7.3 or later, with the .NET 10 SDK:

```powershell
.\release.ps1 -Architecture x64
.\installer\build.ps1 -Architecture x64
```

Use `arm64` in both commands for Windows on Arm. The installer script restores WiX 5.0.2
in a temporary folder and checks every installed file against the ZIP before writing
the MSI to `dist`.
