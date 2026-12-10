package main

import (
	"context"
	"database/sql"
	"testing"
	"time"

	"github.com/woodchen-ink/czlmail/desktop/internal/store"
)

// 搜索范围: 当前文件夹、含子文件夹、当前邮箱、全部邮箱; 统一视图里「当前文件夹」是视图里各账号的那些文件夹。
func TestSearchEmailsScoped(t *testing.T) {
	a, st := newSmartFolderTestApp(t)
	ctx := context.Background()
	at := func(i int) time.Time { return time.Unix(int64(1700000100+i), 0) }
	err := st.WithTx(ctx, func(tx *sql.Tx) error {
		// c 的收件箱下有两层子文件夹: Projekty/2026。
		if err := store.UpsertMailboxes(ctx, tx, "c", []store.Mailbox{
			{ID: "proj", ParentID: "in", Name: "Projekty"}, {ID: "proj26", ParentID: "proj", Name: "2026"},
		}); err != nil {
			return err
		}
		if err := store.UpsertEmails(ctx, tx, "c", []store.Email{
			{ID: "f-in", Subject: "Faktura doručená", MailboxIDs: []string{"in"}, ReceivedAt: at(9), Keywords: []string{"$seen"}},
			{ID: "f-proj", Subject: "Faktura projekt", MailboxIDs: []string{"proj"}, ReceivedAt: at(8)},
			{ID: "f-26", Subject: "Faktura 2026", MailboxIDs: []string{"proj26"}, ReceivedAt: at(7)},
			{ID: "f-arch", Subject: "Faktura archiv", MailboxIDs: []string{"arch"}, ReceivedAt: at(6)},
		}); err != nil {
			return err
		}
		return store.UpsertEmails(ctx, tx, "s2~g", []store.Email{
			{ID: "f-g", Subject: "Faktura Gmail", MailboxIDs: []string{"in"}, ReceivedAt: at(5)},
		})
	})
	if err != nil {
		t.Fatal(err)
	}

	search := func(sc SearchScope) string {
		t.Helper()
		got, err := a.SearchEmailsScoped(sc, "faktura", 50)
		if err != nil {
			t.Fatal(err)
		}
		return keysOf(got)
	}
	cases := []struct {
		name string
		sc   SearchScope
		want string
	}{
		{"folder", SearchScope{Kind: "folder", AccountID: "c", MailboxID: "in"}, "c/f-in"},
		{"subfolders", SearchScope{Kind: "subfolders", AccountID: "c", MailboxID: "in"}, "c/f-in c/f-proj c/f-26"},
		{"subfolders of a leaf", SearchScope{Kind: "subfolders", AccountID: "c", MailboxID: "proj26"}, "c/f-26"},
		{"account", SearchScope{Kind: "account", AccountID: "c", MailboxID: "in"}, "c/f-in c/f-proj c/f-26 c/f-arch"},
		{"all", SearchScope{Kind: "all", AccountID: "c", MailboxID: "in"}, "c/f-in c/f-proj c/f-26 c/f-arch s2~g/f-g"},
		{"unknown kind searches everything", SearchScope{Kind: "x"}, "c/f-in c/f-proj c/f-26 c/f-arch s2~g/f-g"},
		{"folder without a folder = account", SearchScope{Kind: "folder", AccountID: "s2~g"}, "s2~g/f-g"},
		// 统一收件箱: 各账号的收件箱, 含子文件夹时连同 c 的子文件夹。
		{"unified folder", SearchScope{Kind: "folder", View: "inbox"}, "c/f-in s2~g/f-g"},
		{"unified subfolders", SearchScope{Kind: "subfolders", View: "inbox"}, "c/f-in c/f-proj c/f-26 s2~g/f-g"},
		{"unified folder of one account", SearchScope{Kind: "folder", View: "inbox@s2~g"}, "s2~g/f-g"},
		// 统一视图里没有当前邮箱: 搜全部邮箱; 按账号展开的行搜那个账号。
		{"unified account", SearchScope{Kind: "account", View: "inbox"}, "c/f-in c/f-proj c/f-26 c/f-arch s2~g/f-g"},
		{"unified account row", SearchScope{Kind: "account", View: "unread@s2~g"}, "s2~g/f-g"},
		// 「未读」: 只搜它那些文件夹里的未读 (f-in 已读)。
		{"unread folder", SearchScope{Kind: "folder", View: "unread"}, "c/f-proj c/f-26 c/f-arch s2~g/f-g"},
	}
	for _, c := range cases {
		if got := search(c.sc); got != c.want {
			t.Errorf("%s: got %q want %q", c.name, got, c.want)
		}
	}
}
