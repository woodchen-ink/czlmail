"""Emit an offline oracle from unmodified Go source declarations, without the app."""
from pathlib import Path
import os
import subprocess
import tempfile

desktop = Path(__file__).resolve().parents[2]
store = desktop / "internal/store"


def declaration(path, start):
    source = path.read_text(encoding="utf-8")
    index = source.index(start)
    return source[index:source.index("\n}", index) + 2] + "\n"


with tempfile.TemporaryDirectory() as tmp:
    root = Path(tmp)
    # Preserve the original package for role classification and account IDs.
    (root / "go.mod").write_text("module oracle\n\ngo 1.26.0\n")
    (root / "store").mkdir()
    (root / "accountid").mkdir()
    (root / "accountid/accountid.go").write_bytes(
        (desktop / "internal/accountid/accountid.go").read_bytes()
    )
    (root / "store/kind.go").write_bytes((store / "mailbox_kind.go").read_bytes())
    (root / "store/mailboxes.go").write_text(
        'package store\nimport "strings"\n'
        + declaration(store / "mailbox.go", "type Mailbox struct")
        + declaration(store / "mailbox.go", "func assignKinds(")
        + "func Assign(b []Mailbox) { assignKinds(b) }\n"
    )
    unread = desktop / "unread_folders.go"
    skip = next(line for line in (desktop / "api_unified.go").read_text().splitlines()
                if line.startswith("var unreadSkipKinds = "))
    lines = [
        'package main\nimport ("os"; "encoding/json"; "strings"; "slices"; "oracle/store"; "oracle/accountid")',
        skip,
        declaration(unread, "type UnreadFolders struct"),
        declaration(unread, "func unreadFolderKey("),
        declaration(unread, "func unreadByDefault("),
        declaration(unread, "func (u UnreadFolders) has("),
        declaration(unread, "func normalizeUnreadFolders("),
        "type newMailNotice struct { Subject, Preview string }",
        declaration(desktop / "notifications.go", "func notificationBody("),
        r'''
func main() {
    account := accountid.Join("s2", "c")
    boxes := []store.Mailbox{
        {ID:"a", Name:"Inbox"}, {ID:"b", Name:"Inbox", Role:"ARchive"},
        {ID:"c", Name:"[Gmail]/Spam"}, {ID:"d", Name:"Junk Mail"},
        {ID:"e", Name:"Entwürfe"}, {ID:"f", Name:"INBOX.Trash"},
        {ID:"g", Name:"回收站", Role:"trash"}, {ID:"h", Name:"Sent to accountant"},
        {ID:"i", Name:"已发送"}, {ID:"j", Name:"已计划"}, {ID:"k", Name:"已发送", Role:"X-Project"},
    }
    store.Assign(boxes)
    u := normalizeUnreadFolders(UnreadFolders{
        Include: []string{" s2~c/c ", "s2~c/c", "s2~c/a", "invalid", "/only", "c/"},
        Exclude: []string{"s2~c/a", "s2~c/d", " s2~c/d "},
    })
    selected := []string{}
    for _, b := range boxes {
        if u.has(account,b) { selected = append(selected, b.ID) }
    }
    body := notificationBody(newMailNotice{" ", "  第一行  "}, "(无主题)")
    if err := json.NewEncoder(os.Stdout).Encode(map[string]any{
        "account":account, "mailboxes":boxes, "settings":u, "selected":selected, "body":body,
    }); err != nil { panic(err) }
}
''',
    ]
    (root / "main.go").write_text("\n".join(lines), encoding="utf-8")
    env = dict(os.environ, GOPROXY="off", GOSUMDB="off", GOWORK="off", GOTOOLCHAIN="local",
               GOMAXPROCS="1", GOFLAGS="-p=1")
    subprocess.run(["go", "run", "."], cwd=root, env=env, check=True)
