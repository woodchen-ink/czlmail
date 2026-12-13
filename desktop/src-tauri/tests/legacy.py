"""Compare safe synthetic rows with the original list query's SQL expressions.

This reads Go source text, never an app profile. Run from any working directory.
"""
from pathlib import Path
import datetime
import json
import sqlite3

base = Path(__file__).resolve().parents[1]
query = (base.parent / "internal/store/query.go").read_text(encoding="utf-8")
quote = chr(96)


def literal(after):
    return query.split(after, 1)[1].split(quote, 2)[1]


flags = query.split("const keywordFlags = ", 1)[1].split("\n\n", 1)[0]
flags = flags.replace(quote + " + labelKeywordSQL + " + quote,
                      literal("const labelKeywordSQL = ")).strip(quote)
discarded = literal("func discardedSQL(")
counts = query.split("var threadCountColumn = ", 1)[1].split("\n\n", 1)[0]
for alias in ("t", "e"):
    counts = counts.replace(quote + f' + discardedSQL("{alias}") + ' + quote,
                            discarded.replace("@", alias))
columns = literal("const summaryColumns = ") + flags + counts.strip(quote)
assert quote not in columns

db = sqlite3.connect(":memory:")
db.executescript((base / "src/sample.sql").read_text(encoding="utf-8"))
db.execute("PRAGMA query_only=ON")
rows = db.execute("SELECT " + columns + " FROM emails e ORDER BY e.account_id, e.id")
results = []
for row in rows:
    (account, uid, thread, subject, from_json, to_json, stamp, preview, attachment, signed,
     size, names, unread, flagged, draft, pinned, completed, labels, total, drafts) = row
    item = dict(accountId=account, id=uid, threadId=thread, subject=subject,
                to=json.loads(to_json), preview=preview, hasAttachment=bool(attachment),
                signed=bool(signed), size=size, isUnread=bool(unread), isFlagged=bool(flagged),
                isDraft=bool(draft), isPinned=bool(pinned), isCompleted=bool(completed),
                labels=sorted(labels.split(chr(31))) if labels else [],
                threadCount=total, draftCount=drafts)
    item["from"] = json.loads(from_json)
    item["receivedAt"] = datetime.datetime.fromtimestamp(
        stamp, datetime.timezone.utc).strftime("%Y-%m-%dT%H:%M:%SZ")
    if attachment and names:
        item["attachmentNames"] = json.loads(names)
    results.append(item)
assert len(results) == 5
print(json.dumps(results, sort_keys=True, indent=2))
