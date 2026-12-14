// Fixture generator only. No application startup, settings, accounts or paths.
package main

import (
	"context"
	"database/sql"
	"encoding/json"
	"os"
	"strconv"
	"strings"
	"time"

	"github.com/woodchen-ink/czlmail/desktop/internal/store"
)

func check(err error) {
	if err != nil {
		panic(err)
	}
}
func result[T any](v T, err error) T { check(err); return v }

func main() {
	time.Local = time.UTC
	// Never reopen anything under cwd, including an existing fixture.
	check(os.Mkdir("snapshot", 0700))
	ctx := context.Background()
	db := result(store.Open(ctx, "snapshot/synthetic.db"))
	var version int
	check(db.DB().QueryRow("PRAGMA user_version").Scan(&version))
	if version != 15 {
		panic("expected version 15")
	}
	check(db.WithTx(ctx, func(tx *sql.Tx) error {
		for _, id := range []string{"local", "s2~local"} {
			_, err := tx.ExecContext(ctx, "INSERT INTO accounts(id,name,updated_at) VALUES(?,?,0)", id, "Synthetic "+id)
			check(err)
			check(store.UpsertMailboxes(ctx, tx, id, []store.Mailbox{
				{ID: "in", Role: "inbox", Name: "收件箱", IsSubscribed: true, TotalEmails: 3, UnreadEmails: 2, MyRights: map[string]bool{"mayReadItems": true}},
				{ID: "draft", Role: "drafts", Name: "草稿", SortOrder: 1, MyRights: map[string]bool{}},
				{ID: "deleted", Role: "trash", Name: "已删除", SortOrder: 2, MyRights: map[string]bool{}},
				{ID: "junk", Role: "junk", Name: "隔离", SortOrder: 3, MyRights: map[string]bool{}},
			}))
			msgs := []store.Email{
				{ID: "1", ThreadID: "ship", Subject: "报价 20%_A\\B", Preview: "预计抵达上海", MessageID: "a@example.invalid",
					From: []store.Address{{Name: "物流", Email: "a@example.invalid"}}, To: []store.Address{{Email: "b@example.invalid"}},
					MailboxIDs: []string{"in"}, Keywords: []string{"$flagged", "$mdnsent", "blue", "Junk", "alpha"},
					HasAttachment: true, Signed: true, AttachmentNames: []string{"报价.pdf"}},
				{ID: "2", ThreadID: "old", Subject: "旧版纯文本", MailboxIDs: []string{"in"}, Keywords: []string{"$pinned", "$seen"}},
				{ID: "3", ThreadID: "ship", Subject: "回复草稿", MailboxIDs: []string{"draft"}, Keywords: []string{"$draft"}},
				{ID: "4", ThreadID: "ship", Subject: "退回的回复", MailboxIDs: []string{"deleted"}},
				{ID: "5", ThreadID: "new", Subject: "未缓存正文", MailboxIDs: []string{"in"}, Preview: "预计抵达杭州"},
				{ID: "dual", ThreadID: "ship", Subject: "双重归属", MailboxIDs: []string{"junk", "in"}},
				{ID: "unfiled", ThreadID: "ship", Subject: "无文件夹"},
				{ID: "junk", ThreadID: "ship", Subject: "仅隔离", MailboxIDs: []string{"junk"}},
			}
			for i := range msgs {
				msgs[i].ReceivedAt = time.Unix(1700000000+int64(i), 0)
				msgs[i].BlobID = "synthetic-" + id + "-" + msgs[i].ID
				msgs[i].Size = 123 + int64(i)
			}
			check(store.UpsertEmails(ctx, tx, id, msgs))
			body := "下周核对清单 \"A\""
			if id != "local" {
				body = "另一个账户的内容"
			}
			visible := store.Attachment{BlobID: "sample", PartID: "2", Name: "报价.pdf", Type: "application/pdf", Size: 80}
			if id != "local" {
				visible = store.Attachment{BlobID: "shared", PartID: "3", Name: "共享.csv", Type: "text/csv", Size: 9007199254740993, CID: "standalone-cid"}
			}
			inline := store.Attachment{BlobID: "inline", Name: "内嵌.png", Type: "image/png", CID: "inline-cid", Inline: true}
			check(store.SetEmailContent(ctx, tx, id, "1", body, "<p>"+body+"</p>", "{}", []store.Attachment{visible, inline}))
			check(store.SetEmailUnsubscribe(ctx, tx, id, "1", store.Unsubscribe{ReceiptTo: "a@example.invalid"}))
			text := "旧版缓存\n第二行"
			check(store.SetEmailBody(ctx, tx, id, "2", text, text, "{}"))
		}
		return nil
	}))
	var cases []map[string]any
	record := func(method string, expected any, args ...any) {
		cases = append(cases, map[string]any{"request": map[string]any{"method": method, "args": args}, "expected": expected})
	}
	for _, id := range []string{"local", "s2~local"} {
		record("ListMailboxes", result(db.Mailboxes(ctx, id)), id)
		for _, offset := range []int{0, 2, 4} {
			record("ListEmails", result(db.EmailsByMailbox(ctx, id, "in", 2, offset)), id, "in", 2, offset)
		}
		for _, q := range []string{"预计抵达", " 清单 \"A\" ", "物流", "%", "_", "\\", "下周", "另一个", "x OR *", " "} {
			record("SearchEmails", result(db.SearchEmails(ctx, id, q, 50)), id, q, 50)
		}
		for _, uid := range []string{"1", "2", "5"} {
			detail := result(db.Email(ctx, id, uid))
			record("GetEmail", detail, id, uid)
			senders := []string{}
			for _, addr := range detail.From {
				label := addr.Name
				if label == "" {
					label = addr.Email
				}
				senders = append(senders, label)
			}
			attachments := []map[string]string{}
			for _, att := range detail.Attachments {
				// Original desktop AttachmentList filters by inline, not by CID.
				if detail.BodyFetched && !att.Inline {
					attachments = append(attachments, map[string]string{
						"name": att.Name, "mime": att.Type, "sizeBytes": strconv.FormatInt(att.Size, 10),
					})
				}
			}
			record("GetOfflineEmail", map[string]any{
				"accountId": detail.AccountID, "id": detail.ID, "threadId": detail.ThreadID,
				"subject": detail.Subject, "sender": strings.Join(senders, "、"),
				"preview": detail.Preview, "bodyText": detail.BodyText, "bodyFetched": detail.BodyFetched,
				"attachments": attachments,
			}, id, uid)
		}
		for _, anchor := range []string{"1", "3", "4", "5", "missing", ""} {
			var members []store.EmailSummary
			if anchor != "" {
				members = result(db.ThreadEmails(ctx, id, anchor, 200))
				check(db.FillMailboxIDs(ctx, id, members))
			}
			record("ThreadEmails", members, id, anchor)
		}
		for _, thread := range []string{"ship", "missing", ""} {
			var latest string
			if thread != "" {
				latest = result(db.LatestInThread(ctx, id, thread))
			}
			record("LatestInThread", latest, id, thread)
		}
	}
	check(db.Close())
	check(os.WriteFile("snapshot/oracle.json", result(json.Marshal(cases)), 0600))
	check(os.WriteFile("snapshot/.synthetic", []byte("czlmail-fixture-v15"), 0600))
}
