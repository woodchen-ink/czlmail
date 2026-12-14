# CZL Mail · isolated desktop preview

This opt-in Tauri 2 program has a separate identifier, no updater or packaged
installer, and no profile discovery. It does not replace the Wails entry point,
the existing Next frontend, or Android/iOS launchers. The only window contains
a **synthetic** offline sample. It reuses the existing desktop PNG and Windows
ICO; installation, tray integration and a multi-size macOS icon remain untested.

The only app command, `mail_preview`, accepts a fixed enum with positional
arguments mirroring the existing client. It does not expose generic RPC or SQL:

- SearchEmails([accountId, text, limit]) matches the local single-account store search only.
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

The sample shows two rows per page and a text-only reading view, with
on-demand local thread member navigation. It does not
render HTML, fetch missing content or launch attachments. No runtime integration with the original
Next application, real account state, login, mailbox sync, smart folders,
body/attachment retrieval, composing or sending, one-time-code detection,
notifications, calendar, contacts, files, notes, permission prompts, AI, MCP,
or data migration is provided. Timestamps are UTC RFC3339 for this sample.
Native WebView rendering and OS behavior require separate platform tests.
This stage does not build Android JNI or the iOS static archive and does not
verify Capacitor events, native host callbacks, push delivery, deep links,
or mobile layout. The separate iOS shell is not in this checkout.

## Closed-cache interoperability check (Linux, not bundled)

With the exact desktop Go toolchain and go.sum dependencies already cached,
run python3 tests/disk.py from here. The helper builds only a fixture writer
against the existing internal/store package. It opens a new directory, runs
the original migrations, writes two synthetic accounts with overlapping IDs
using Go mailbox/email/body APIs, records the original results, and closes
the WAL database. No application profiles or command-line paths are accepted.

Two independent Rust test processes each compare 52 complete JSON results:
folder rights/order, pins across pages, FTS5 including quoted body phrases,
short sender/subject matching with literal wildcards, account isolation,
attachments, legacy duplicate plaintext and absent bodies, plus thread
membership and link resolution per account. They restrict the
fixture to a private, marked directory and read-only SQLite URI. The harness
checks byte identity of every file and absence of sidecars after each exit.
This requires a fully checkpointed fixture. Never open a live WAL with
immutable=1: newer committed pages might be missed. The test-only loader is
absent from the application and does not migrate a real cache.

## Existing frontend cutover gates

- Keep the Next API guard, positional argument order, error codes and event
  unsubscribe behavior (frontend/lib/api.ts). Replace desktop Wails imports
  and runtime events through a typed adapter; preserve the separate Capacitor
  native-bridge.ts boot path, callbacks and Android/iOS contracts.
- SearchEmailsScoped now has a local typed dispatch path (folder,
  descendants, account, nojunk, all, unified and smart view filters,
  per-account errors, stable merge and mailboxIds). The Next app itself
  is unchanged, not loaded by this host. Run node --test tests/search-scope.mjs
  with Node 24+ and cargo test --locked --no-default-features --lib --test preview
  to replay the same five synthetic requests using original Next panel logic.
  These tests are not a live WebView session or a Go process differential.
- Restricted smart folders use the host's ordered synthetic sign-in mapping.
  The request never supplies this mapping, and unmatched restrictions return
  no results. No installed login state, tokens, credentials, or live data are
  read. Scoped timestamps use the OS-local UTC offset and merge by epoch.
- bridge/scoped-search.mjs provides the two old Wails search bindings only
  for an explicitly injected synthetic host. The normal Wails and Capacitor
  bootstrap is unchanged. The bridge does not emulate other methods/events
  or load the complete Next UI. SearchEmailsScopedOnServer fails explicitly;
  it does not silently return local-only results.
- Reading a cached body is not fetch/mark-read parity. Attachment metadata
  is not a download, inline image, safe HTML renderer or OS open/save dialog.
  Login/session lifecycle, read/write WAL coordination, sync and outbound
  operations require their own gates before changing the default launcher.

### Existing Next Search API contract test

From desktop/src-tauri, with Node 24+, your original Go SDK and the
Rust lockfile already available:

    cargo build --locked --offline --no-default-features --example scoped_contract
    go build -o /tmp/czlmail-go-time ./tests/testdata/time-oracle.go
    CZLMAIL_SCOPED_HARNESS="$PWD/target/debug/examples/scoped_contract" \
      CZLMAIL_TIME_ORACLE=/tmp/czlmail-go-time node --test tests/next-bridge.mjs

Use the actual CARGO_TARGET_DIR path and executable suffix of your platform.
On Linux the test compares UTC, Eastern US and Nepal offsets with Go
time.Unix JSON. It imports the existing Next api.ts and search panel logic;
only the generated Wails functions absent from the repository are represented
by equivalent test forwarders. Requests pass through the scoped bridge and a
headless Rust process running the real typed dispatch on the compiled memory
fixture. No desktop packaging, installed cache or real sign-in is required.

### Scoped-search timezone compatibility

Scoped timestamps and date bounds use Jiff's OS time-zone rules rather than
SQLite localtime, which extrapolates out-of-range years. Date bounds use
Go time.Date's two-offset lookup and AddDate on the resolved local time for
the inclusive end of a day. Results are still sorted by UTC epoch.

Reuse the Go time oracle build above. Run cargo test --locked --offline
--no-default-features --lib --no-run and use the reported Rust unit-test path:

    CZLMAIL_SCOPED_TIME_TEST="<Rust unit-test executable>" \
      CZLMAIL_TIME_ORACLE=/tmp/czlmail-go-time node --test tests/scoped-time.mjs

The Linux differential sends ten synthetic scoped requests per zone across
UTC, Kathmandu, New York, Sao Paulo, and Apia. It checks timestamps, result
ordering and both date bounds; it includes historical/future rules, the
fall-back fold, a midnight gap and a skipped day. Linux uses the installed
tzdb; same-version tzdb data is required for exact comparisons. Windows maps
the OS zone to IANA rules, which may differ from Go's Windows rule source;
Windows and macOS need native acceptance. A malformed date is ignored, but a
valid date outside Jiff's representable instant range is not supported.

### Existing Next offline startup contract

bridge/startup.mjs is an explicit, isolated offline binding, not the
production bootstrap. Its sample is configured so the original Next
branch can read cached mail, but reports connected=false and uses only
reserved .invalid identities. It cannot sign in or send mail. Startup reads
account order, capabilities, and grouping without modifying the cache.
Page reporting accepts the original arguments but does not retain or
transmit them. The injected event adapter forwards only typed account/mail
change events; it does not generate connected or sign-in-required events.

With the same headless example built above, run
CZLMAIL_SCOPED_HARNESS="<scoped_contract>" node --test tests/next-startup.mjs.
The test imports unchanged Next api.ts and page-report.ts, substitutes only
generated bindings absent from this checkout, and runs their requests
against the Rust memory fixture. It does not render page.tsx, run a
WebView, exercise a real login, implement the desktop watchdog, or provide
a real event producer. The old frontend/bootstrap and upgrade path are
unchanged.

### Go V15 cached accounts and capability differential (Linux)

With the Go and Rust lockfiles' exact dependencies already available, run
python3 tests/disk-accounts.py. This builds only a Go fixture writer. It uses
the unmodified Store to create four populated v15 caches and runs the original
pure account ordering helpers extracted verbatim from legacy source. Each
isolated cache has 18 synthetic accounts. The two Rust processes compare all
72 returned records in their original order, verify every file byte-for-byte,
and reject writes. They never open an installed profile or a live WAL.

The proof covers null and malformed legacy capability arrays; modern objects
with repeated or differently cased fields, Unicode case folding and malformed
UTF-16 JSON escapes; delayed-send bounds; upstream progress merge/reset;
duplicate/unknown/null saved order keys and repeated server IDs across sign-ins.
It does not open a Go Wails window, exercise a real account, validate arbitrary
malformed UTF-8 stored as SQLite TEXT, or authorize cutover.

### Opt-in native home lifecycle

The synthetic desktop binary recognizes --offline-watchdog. Without the flag,
the existing application and route behavior are unchanged. The native adapter
handles Tauri main-window navigation events and the offline document's
page-ready, pagehide, and hidden notices. A missing ready report after 15 s
can navigate to the single packaged home URL, never to the reported or
currently loaded URL. The main window must still be visible, not minimized,
and at its local home. These conditions are re-read on the GUI thread when
the queued callback runs, before claiming a reload. Reports, later navigation,
hide, and close retire or
cancel the pending timer; 60 s of monotonic cooldown separates reload attempts.
Non-home origins, URL decorations, and other pages are not accepted by the
opt-in navigation policy.

The pure policy is exercised by cargo test --locked --offline
--no-default-features --lib page_lifecycle, and node --test tests/ui.mjs
exercises the actual packaged sample document's notifications. The Tauri
adapter was checked against the pinned API sources, not compiled with desktop
features in this stage. Wry page-load payloads have a URL and event but no
document generation: overlapping same-URL events cannot be distinguished
from their payload alone. Real callback ordering, visibility delivery,
platform fallback error pages, and the native loop still need acceptance. This does not
load Next, log in, persist URLs, or ship the old Go window/system behaviors.

### Cached mail reader using the packaged bridge

The isolated sample loads the same typed bridge tested with the existing
Next api.ts. Its reader calls GetEmail and ThreadEmails through mail_preview.
LatestInThread preserves account scope and prefers surviving copies. Thread
expansion is oldest-first, capped at 200, keeps real folder memberships, and
follows the Go rule for discarded anchors and mixed folder memberships. The
member list never opens a sibling account, and a stale response cannot restore
a previous reader. The preview renders text only.

The original Go API routes FetchBody and MarkRead through a connected syncer;
the sample returns the old offline 2002 error and does not write read state
or fetch. The closed-cache differential above uses actual Go Store.Email,
ThreadEmails, FillMailboxIDs and LatestInThread, plus the old facade's
empty-anchor and empty-thread behavior. It is not a test of a connected
provider, external EML handling, OTP extraction, fetching/downloading,
rendering HTML with the original Next UI, or the native WebView. No app
bootstrap or normal launch configuration of the production client changes.
