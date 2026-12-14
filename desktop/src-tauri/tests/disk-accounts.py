"""Linux: actual Go V15 account-cache and sortAccounts differential."""
import hashlib
import json
import os
from pathlib import Path
import subprocess
import tempfile

if not __debug__:
    raise RuntimeError("Assertions must be enabled")

base = Path(__file__).resolve().parents[1]
desktop = base.parent
env = dict(os.environ, GOPROXY="off", GOTOOLCHAIN="local", GOWORK="off", TZ="UTC")


def run(*cmd, cwd=base):
    return subprocess.check_output(cmd, cwd=cwd, env=env, text=True)


def original_go(source, prefix):
    # The exact unmodified functions/types are moved into the isolated fixture
    # package so the unrelated Wails/native dependencies are not compiled.
    text = (desktop / source).read_text()
    assert text.count("\n" + prefix) == 1, prefix
    start = text.index("\n" + prefix) + 1
    return text[start:text.index("\n}", start) + 2]


def snapshot(directory):
    expected = {".synthetic"} | {f"account-{i}.{ext}" for i in range(4) for ext in ("db", "json")}
    files = {}
    for child in directory.iterdir():
        meta = child.lstat()
        assert not child.is_symlink() and child.is_file() and meta.st_nlink == 1
        assert meta.st_size < 4 * 1024 * 1024
        files[child.name] = child.read_bytes()
    assert files.keys() == expected
    assert files[".synthetic"] == b"czlmail-accounts-v15"
    return files


with tempfile.TemporaryDirectory(dir="/tmp", prefix="czlmail-accounts-") as tmp:
    root = Path(tmp)
    with tempfile.TemporaryDirectory(prefix="go-accounts-", dir=base / "tests/testdata") as build:
        src = Path(build)
        (src / "main.go").write_bytes((base / "tests/testdata/v15_accounts.go").read_bytes())
        (src / "legacy.go").write_text(
            'package main\nimport ("cmp"; "encoding/json"; "slices"; "strings";'
            '"github.com/woodchen-ink/czlmail/desktop/internal/store";'
            '"github.com/woodchen-ink/czlmail/desktop/internal/accountid")\n'
            + "\n".join((
                original_go("account_order.go", "func sortAccounts("),
                original_go("account_order.go", "func decodeAccountOrder("),
                original_go("account_settings_sync.go", "type lookSignIn struct"),
                original_go("account_settings_sync.go", "func (s lookSignIn) syncKey("),
            )) + "\n"
        )
        run("go", "build", "-p=1", "-mod=readonly", "-o", root / "writer",
            "./" + str(src.relative_to(desktop)), cwd=desktop)
    run(root / "writer", cwd=root)
    folder = root / "snapshot"
    assert folder.resolve() == folder
    before = snapshot(folder)
    output = run("cargo", "test", "--offline", "--locked", "--no-default-features",
                 "--lib", "-j1", "--no-run", "--message-format=json")
    (binary,) = [m["executable"] for m in map(json.loads, output.splitlines())
                 if m.get("executable") and m["profile"]["test"]]
    for restart in (1, 2):
        log = run(binary, "--ignored", "--exact", "disk_test::accounts_restart", cwd=folder)
        assert "1 passed" in log and before == snapshot(folder)
        print(f"Rust process {restart}: 4 Go V15 caches, 72 rows, all fields identical; "
              f"four DBs unchanged ({hashlib.sha256(b''.join(before[f'account-{i}.db'] for i in range(4))).hexdigest()})")
