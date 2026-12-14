// Synthetic offline saved-folder oracle; does not start the legacy application.
package main

import (
	"context"
	"database/sql"
	"encoding/json"
	"fmt"
	"os"
	"time"

	"github.com/woodchen-ink/czlmail/desktop/internal/store"
)

func require(err error) {
	if err != nil {
		panic(err)
	}
}

func checked[T any](v T, err error) T {
	require(err)
	return v
}

func main() {
	const folderID = "0123456789abcdef"
	ctx := context.Background()
	time.Local = time.UTC
	require(os.Mkdir("snapshot", 0700))
	db := checked(store.Open(ctx, "snapshot/synthetic.db"))
	var schema int
	require(db.DB().QueryRow("PRAGMA user_version").Scan(&schema))
	if schema != 15 {
		panic("fixture must use the original v15 store")
	}
	accounts := []string{"local", "s2~local"}
	boxes := make([]store.MailboxRef, 0, len(accounts))
	require(db.WithTx(ctx, func(tx *sql.Tx) error {
		for group, account := range accounts {
			_, err := tx.ExecContext(ctx,
				"INSERT INTO accounts(id,name,updated_at) VALUES(?,?,0)", account, "Synthetic "+account)
			require(err)
			require(store.UpsertMailboxes(ctx, tx, account, []store.Mailbox{
				{ID: "in", Name: "Inbox", Role: "inbox", IsSubscribed: true},
				{ID: "junk", Name: "Junk", Role: "junk", IsSubscribed: true},
			}))
			boxes = append(boxes, store.MailboxRef{AccountID: account, MailboxID: "in"})
			messages := make([]store.Email, 0, 125)
			for index := 0; index < 125; index++ {
				subject, mailbox := "Fixture note", "in"
				if index%2 == 0 {
					subject = "Fixture archive"
				}
				if index%21 == 0 {
					mailbox = "junk"
				}
				keywords := []string{"blue"}
				if index%11 == 0 {
					keywords = append(keywords, "$seen")
				}
				messages = append(messages, store.Email{
					ID: fmt.Sprintf("m%03d", index), Subject: subject,
					ReceivedAt: time.Unix(1735689600+int64(2*index+group), 0),
					MailboxIDs: []string{mailbox}, Keywords: keywords,
				})
			}
			require(store.UpsertEmails(ctx, tx, account, messages))
		}
		_, err := tx.ExecContext(ctx, "INSERT INTO app_settings(key,value) VALUES(?,?)",
			"smartFolder:"+folderID, "{\"name\":\"Saved blue\",\"scope\":\"inbox\",\"tags\":[\"blue\"],\"unread\":true}")
		return err
	}))
	filter := store.EmailFilter{Unread: true, Keywords: []string{"blue"}}
	searched := checked(db.SearchFiltered(ctx, "", boxes, []store.EmailFilter{filter},
		store.SearchText{Text: "archive"}, 201))
	cases := make([]map[string]any, 0, 16)
	write := func(rows []store.EmailSummary, offset int, query string) {
		extra := len(rows) > 25
		if extra {
			rows = rows[:25]
		}
		pairs := make([][2]string, 0, len(rows))
		for _, row := range rows {
			pairs = append(pairs, [2]string{row.AccountID, row.ID})
		}
		cases = append(cases, map[string]any{
			"request": map[string]any{"method": "PageOfflineSaved", "args": map[string]any{
				"id": folderID, "offset": offset, "query": query,
			}},
			"pairs": pairs, "more": extra && offset+25 < 200, "capped": extra && offset+25 == 200,
		})
	}
	for offset := 0; offset < 200; offset += 25 {
		write(checked(db.FilteredEmails(ctx, boxes, filter, 26, offset)), offset, "")
		start, end := min(offset, len(searched)), min(offset+26, len(searched))
		write(searched[start:end], offset, "archive")
	}
	require(db.Close())
	require(os.WriteFile("snapshot/oracle.json", checked(json.Marshal(cases)), 0600))
	require(os.WriteFile("snapshot/.synthetic", []byte("czlmail-saved-pages-v15"), 0600))
}
