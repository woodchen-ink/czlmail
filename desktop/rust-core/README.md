# CZL Mail: native cache core

This is a library, not a second application or a Go sidecar. Existing desktop
and mobile launches are unchanged. The first migration boundary is local
folder classification and unified mailbox membership. The host supplies a
SQLite snapshot. The library has no path, profile, keyring or network API.

## Reproduce locally

From this directory, with Rust 1.100.1 and the locked crates available:

    cargo test --locked --offline
    cargo fmt --check
    cargo clippy --all-targets --locked --offline -- -D warnings

To independently regenerate the checked-in synthetic corpus while the original
sources are present (Python 3 and Go 1.26, no modules downloaded):

    python3 tests/go_fixture.py > /tmp/czlmail-verified-oracle.json
    cmp tests/oracle.json /tmp/czlmail-verified-oracle.json

The generator compiles selected original Go declarations in a temporary
module, not the full application. Its notice input has only the two string
fields used by the formatter. It never opens a local mailbox. Rust tests run
the 15 original SQL migrations against new in-memory databases and use the
account collisions and ordering in the Go unified mailbox tests. The fixture
references are development-only: no Go runtime or Go code is linked into Rust.

## Compatibility boundary

| Surface | Covered now | Before switching defaults |
| --- | --- | --- |
| Accounts | Primary IDs and prefixed secondary IDs, including the same server ID twice | Original sign-in order, capabilities, session lifetimes, keyring ownership and signed-out state |
| Mailboxes | Ordered rows, nullable rights, declared roles before guessed names, custom folders, subscription flags | RPC empty-list representation, mutations, write permissions and refresh events |
| Unified views | Scoped keys, deduplication, time ordering, paging, exclusions and unread overrides | Full summary wire DTO, smart folders, text search, body/attachment fetch and partial-cache backfill |
| Storage | Query-only operations against exact schema 15; never writes or migrates the supplied connection | Older snapshots, integrity/transaction recovery, trusted profile selection, concurrent access, upgrade and rollback |
| Notifications | Action ID parsing and localized body formatting | Per-platform activation, badges, tray, reminder timing and push callbacks |
| Desktop | Existing Wails and static Next launcher left intact | Tauri 2 adapters, positional method arguments, events, local resource handlers and original icon/installer identity |
| Mobile | No change to Android Capacitor/JNI or mobile callback contracts | Replace shared core behind the original mobile interfaces; verify iOS with its separate native shell |
| Other product surfaces | No live operations | Mail composition, calendar, contacts, tasks, files, notes, templates, settings, sync, S/MIME, AI, MCP and updates need independent coverage |

The existing data root is the OS configuration directory under
`czlmail` (or `czlmail-<instance>`); keep `config.json`, `cache.db`, the
existing keyring namespace and the `net.czl.mail` application identity.
The Rust reader does not discover these locations. A caller must supply an
isolated, consistent snapshot. It rejects unknown schema versions rather
than upgrading them. Database query failures are surfaced without embedding
raw data. Empty query results are vectors and message keys are **not** the
legacy email summary JSON. Invalid unread settings use the documented default
instead of retaining partial fields from malformed JSON. None of these APIs
has replaced a shipping UI route yet.
