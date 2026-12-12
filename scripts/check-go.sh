#!/usr/bin/env bash
# Run the Go and Rust builds of tk in one networkless sandbox over scratch stores.
set -euo pipefail
if (( $# != 2 )); then
    printf 'Usage: %s /path/to/Go/tk /path/to/ticketz/target/release/tk\n' "$0" >&2
    exit 2
fi
ref=$(realpath -e -- "$1")
rust=$(realpath -e -- "$2")
work=$(mktemp -d)
trap 'rm -rf -- "$work"' EXIT
bwrap --unshare-all --die-with-parent --clearenv \
    --ro-bind /usr /usr --symlink usr/lib /lib --symlink usr/lib /lib64 --symlink usr/bin /bin \
    --proc /proc --dev /dev --tmpfs /tmp --ro-bind "$ref" /reference --ro-bind "$rust" /tk-rust \
    --bind "$work" /work --chdir /work --setenv PATH /usr/bin --setenv HOME /work \
    -- /usr/bin/python3 - <<'PY'
import json
import os
import subprocess as sp

GO = ['/reference']
RUST = ['/tk-rust', '--compat=go']
ENV = dict(os.environ, TICKETS_DIR='/work/tickets', EDITOR='true')
checks = 0


def run(bin, *args, data=None, env=ENV, code=0):
    out = sp.run([*bin, *args], input=data or '', capture_output=True, text=True, env=env, timeout=10)
    assert out.returncode == code, (bin, args, out.returncode, out.stdout, out.stderr)
    return out.stdout


def structured(bin, *args, **kwargs):
    return json.loads(run(bin, *args, **kwargs))


def same(*args, parse=False, **kwargs):
    global checks
    cmd = structured if parse else run
    lhs, rhs = [cmd(bin, *args, **kwargs) for bin in [GO, RUST]]
    assert lhs == rhs, (args, lhs, rhs)
    checks += 1
    return lhs


print('Go reference:', structured(GO, 'version', '--json'))
a = structured(GO, 'create', 'Zebra', '-p', '0', '-a', 'alice', '-t', 'bug', '--pr', '!3', '--tags', 'ui,test', '--json')['ID']
b = structured(RUST, 'create', 'Alpha', '-p', '1', '-a', 'bob', '--parent', a[4:], '-d', 'This spectral description takes several words.', '--json')['ID']
same('show', a[4:], '--json', parse=True)
same('show', b, '--json', parse=True)
run(GO, 'link', a, b)
assert same('show', b, '--json', parse=True)['Links'] == [a]
run(RUST, 'unlink', a, b)
assert same('show', b, '--json', parse=True)['Links'] is None
run(RUST, 'dep', 'add', b, a)
for bin in [GO, RUST]:
    run(bin, 'dep', 'add', a, b, code=1)
    assert 'Zebra' in run(bin, 'dep', 'tree', b)
    run(bin, 'edit', b)
same('dep', 'check', '--json', parse=True)
same('ls', '--status=open', '--type=bug', '-T', 'UI', '--sort=title', '--reverse')
same('ready', '-a', 'alice')
same('blocked')
same('stats', '--json', parse=True)
same('search', 'Spectral', '--json', parse=True)
same('search', 'Spectral', '--case-sensitive', '--json', parse=True)
same('query', '[.[] | select(.Status=="open")]', parse=True)
same('list', env=dict(ENV, TICKET_PAGER='sed s/Zebra/PAGED/'))
run(GO, 'external-ref', b, 'ISSUE-42')
run(RUST, 'pr', b, '!5')
run(GO, 'add-note', a, 'Go note')
run(RUST, 'add-note', b, data='Rust note from stdin\n')
same('export', '--format=csv')
snapshot = same('export', parse=True)
run(GO, 'export', '--output', '/work/export.json')
rust_import = dict(ENV, TICKETS_DIR='/work/rust-import')
run(RUST, 'import', '/work/export.json', env=rust_import)
assert structured(RUST, 'export', env=rust_import) == snapshot
rust_export = run(RUST, 'export')
go_import = dict(ENV, TICKETS_DIR='/work/go-import')
run(GO, 'import', '-', data=rust_export, env=go_import)
assert structured(GO, 'export', env=go_import) == snapshot
same('bulk', 'close', '--dry-run', '--json', parse=True)
assert same('closed', '--json', parse=True) is None
run(RUST, 'bulk', 'close', '--assignee', 'alice')
same('closed', '--limit=1')
run(GO, 'status', a, 'open')
run(RUST, 'dep', 'rm', b, a)
# Race both implementations on the same inode. Exactly one claim can win.
for _ in range(8):
    run(GO, 'reopen', a)
    processes = [sp.Popen([*bin, 'start', a], env=ENV, stdout=sp.PIPE, stderr=sp.PIPE) for bin in [GO, RUST]]
    out = [p.communicate(timeout=10) for p in processes]
    assert sorted(p.returncode for p in processes) == [0, 1], out
same('show', a, '--json', parse=True)
print(f'Passed {checks} differential output checks, bidirectional import, cycle rejection and 8 cross-CLI claim races.')
PY
