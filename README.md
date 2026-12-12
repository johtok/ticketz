# ticketz

Rust `tk` CLI for Markdown ticket stores. The default implements the installed shell `tk` wrapper. `--compat=go` implements the CLI of [radutopala/ticket](https://github.com/radutopala/ticket), tested against Go v0.4.2 (`87af05b`). Neither original is needed to run ticketz.

## Download

Get an x86-64 archive and `SHA256SUMS` from [GitHub Releases](https://github.com/johtok/ticketz/releases/latest). Extract it and run `./tk --help` on Linux (glibc 2.35+) or `.\tk.exe --help` in Windows PowerShell. Use an explicit path if a different `tk` is already installed. Only filtered queries need `jq` on `PATH`.

To build from source with Rust 1.89 or newer:

```sh
cargo build --release --locked
./target/release/tk --help
```

Use the explicit path to try ticketz alongside another installed `tk`. Building does not replace the installed command.

To try it without touching an existing store:

```sh
export TICKETS_DIR="$(mktemp -d)"
export TASK_ACTOR=demo
bin=./target/release/tk
id=$("$bin" create 'Try ticketz')
"$bin" claim "$id"
"$bin" close "$id" 'Verified the create/claim/close workflow'
"$bin" show "$id"
unset TICKETS_DIR TASK_ACTOR
```

## Compatibility

- The default mode implements the installed wrapper's command set, including `start`/`claim`, `ls`/`list`, stdin notes, filters, and dependency tree/cycle views.
- Uses `TICKETS_DIR` or the nearest ancestor `.tickets/`. Ticket frontmatter and notes use `tk`'s format. Claim and ownership checks use `TASK_ACTOR`; mutations use full IDs. Mutation writes replace the ticket atomically while holding the store lock.
- Uses a `.lock` file (shared for readers, exclusive for writers, 10-second wait). A read may create `.lock`. On Linux, ticketz and the installed shell wrapper coordinate via `flock` on the same local store. Windows uses native file locks, not shell-wrapper locking.
- `query` emits one JSON object per line. Filters use external `jq`. `create` consults `git config user.name` when Git is available.
- Behavioral compatibility, not byte-for-byte emulation: help, diagnostics, relationship/cycle ordering, and malformed-input handling can differ. The format is the wrapper's line-oriented frontmatter, not arbitrary YAML.

## Go compatibility mode

Put `--compat=go` first, and point it at a separate store from the shell wrapper:

```sh
export TICKETS_DIR="$(mktemp -d)"
bin=./target/release/tk
"$bin" --compat=go create 'Fix login' --type bug --tags ui,urgent --pr '!42'
"$bin" --compat=go list --type bug --sort title --json
"$bin" --compat=go search login
"$bin" --compat=go bulk close --tag urgent --dry-run
```

This mode supports partial IDs, YAML block lists, pager/editor integration, PascalCase JSON, dependency add/remove/tree/check, symmetric links, PR and external-ref updates, search, stats, bulk dry runs, JSON import/export, CSV export, and shell completions. `query` takes a jq expression over the entire JSON array, unlike the default's per-ticket predicate. Run `./target/release/tk --compat=go --help` for the full command list.

Go mode deliberately follows Go's status model: `start` claims an open ticket without `TASK_ACTOR`, and `close` does not require evidence. On Linux it uses the Go fork's per-ticket `flock` for claims, not the default wrapper's `.lock` protocol. The Go fork's non-claim writes don't use that lock, and the Go fork doesn't lock on Windows. Don't run concurrent writes from both clients except Linux claims. Do not mix Go mode with the default wrapper on the same store.

Output and edge cases are not byte-identical. For example, Go-mode tree output includes indentation and stops at cycles, and imports reject unsafe IDs before writing any tickets. The Go library and Claude plugin are not part of the Rust CLI. On Linux, `update --from PATH --sha256 HASH` replaces the running `tk` with a trusted, checksum-verified executable (`sha256sum` required). On Windows, download and extract the new archive and replace `tk.exe` once it is closed. Neither command installs the Go release.

## Tests

`cargo test --locked` uses disposable stores and requires `jq` (plus `flock` and `sha256sum` on Linux). GitHub Actions tests native Linux and Windows builds before publishing a version tag. To also exercise cross-CLI handoffs with an installed shell wrapper, give its absolute path:

```sh
TICKETZ_SHELL_TK="$(command -v tk)" cargo test --locked
```

To compare against a downloaded Go reference binary, run the differential checks with Bubblewrap (isolated home, scratch stores, no network):

```sh
cargo build --release --locked
bash scripts/check-go.sh /path/to/radutopala/tk target/release/tk
```
