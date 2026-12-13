# CZL Mail · isolated desktop preview

This opt-in Tauri 2 program has a separate identifier, no updater or packaged
installer, and no profile discovery. It does not replace the Wails entry point,
the existing Next frontend, or Android/iOS launchers. The only window contains
a **synthetic** offline sample. It reuses the existing desktop PNG and Windows
ICO; installation, tray integration and a multi-size macOS icon remain untested.

The only app command, `mail_preview`, accepts a fixed enum with positional
arguments mirroring the existing client. It does not expose generic RPC or SQL:

- `GetEmail([accountId, id])` reads one local sample, without fetching or marking it read.
- `ListMailboxes([accountId])` reads the ordered mailbox rows.
- `ListEmails([accountId, mailboxId, limit, offset])` puts pins first.
- `ListUnified([view, limit, offset])` sorts by time, deduplicates, and accepts
  standard folders or unread views, optionally suffixed with an account ID.

Each invocation runs outside the UI thread. No path or credentials are
accepted. One in-memory database is populated from the embedded sample and
set to query-only before registration. The display uses plain text nodes, and
late results are ignored after changing folders. None of the sample rows
contains a real message, a real address, or a real attachment.

## Verification

From this directory, using a warmed Cargo cache and platform Tauri 2 prerequisites:

    cargo test --locked --offline --no-default-features
    cargo clippy --locked --offline --no-default-features --all-targets -- -D warnings
    cargo fmt --check
    node --test tests/ui.mjs
    cargo build --locked --offline

The default binary is `czlmail-preview`. There is no frontend package install
or separate development server. The script `python3 tests/legacy.py` emits
the checked-in `tests/legacy.json` from the **original** Go SQL projections and
five synthetic rows using Python's in-memory SQLite. This is a SQL differential
fixture, not a full old-app execution. Rust additionally replays the same
rows against the original 15 SQL migrations, compares the results with the
minimal fixture and verifies both databases reject writes.

## Not covered

The sample shows two rows per page and a text-only reading view. It does not
render HTML, fetch missing content or launch attachments. No runtime integration with the original
Next application, real account state, login, mailbox sync, smart folders,
body/attachment retrieval, composing or sending, one-time-code detection,
notifications, calendar, contacts, files, notes, permission prompts, AI, MCP,
or data migration is provided. Timestamps are UTC RFC3339 for this sample.
Native WebView rendering and OS behavior require separate platform tests.
This stage does not build Android JNI or the iOS static archive and does not
verify Capacitor events, native host callbacks, push delivery, deep links,
or mobile layout. The separate iOS shell is not in this checkout.
