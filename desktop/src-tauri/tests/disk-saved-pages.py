"""Linux: compare an actual, closed Go cache with two fresh Rust processes."""
import hashlib
import json
import os
from pathlib import Path
import subprocess
import tempfile

if not __debug__:
    raise RuntimeError("Assertions must be enabled for this differential test")

base = Path(__file__).resolve().parents[1]
env = dict(os.environ, GOPROXY="off", GOTOOLCHAIN="local", GOWORK="off", TZ="UTC")


def run(*cmd, cwd=base):
    return subprocess.check_output(cmd, cwd=cwd, env=env, text=True)


def snapshot(directory):
    files = {}
    for child in directory.iterdir():
        assert not child.is_symlink() and child.is_file() and child.stat().st_nlink == 1
        files[child.name] = child.read_bytes()
    assert files.keys() == {".synthetic", "synthetic.db", "oracle.json"}
    assert files[".synthetic"] == b"czlmail-saved-pages-v15"
    return files


with tempfile.TemporaryDirectory(dir="/tmp", prefix="czlmail-saved-v15-") as tmp:
    root = Path(tmp)
    run("go", "build", "-p=1", "-mod=readonly", "-o", root / "create",
        "./src-tauri/tests/testdata/saved_pages.go", cwd=base.parent)
    run(root / "create", cwd=root)
    folder = root / "snapshot"
    assert folder.resolve() == folder
    original = snapshot(folder)
    output = run("cargo", "test", "--offline", "--locked", "--no-default-features",
                 "--lib", "-j1", "--no-run", "--message-format=json")
    (binary,) = [m["executable"] for m in map(json.loads, output.splitlines())
                 if m.get("executable") and m["profile"]["test"]]
    for restart in (1, 2):
        log = run(binary, "--ignored", "--exact", "disk_test::saved_pages_restart", cwd=folder)
        assert "1 passed" in log and original == snapshot(folder)
        print("process", restart, "16 saved page cases; unchanged SHA256:",
              hashlib.sha256(original["synthetic.db"]).hexdigest())
