package main

import (
	"context"
	"database/sql"
	"fmt"
	"slices"
	"strings"
	"testing"
	"time"

	"github.com/woodchen-ink/czlmail/desktop/internal/jmaptest"
	"github.com/woodchen-ink/czlmail/desktop/internal/store"
	"github.com/woodchen-ink/czlmail/desktop/internal/syncer"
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
			{ID: "f-junk", Subject: "Faktura spam", MailboxIDs: []string{"junk"}, ReceivedAt: at(4)},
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
		{"account", SearchScope{Kind: "account", AccountID: "c", MailboxID: "in"}, "c/f-in c/f-proj c/f-26 c/f-arch c/f-junk"},
		{"account without junk and trash", SearchScope{Kind: "nojunk", AccountID: "c", MailboxID: "in"}, "c/f-in c/f-proj c/f-26 c/f-arch"},
		// 正打开着垃圾邮件时搜得到它里面的。
		{"default scope inside junk", SearchScope{Kind: "nojunk", AccountID: "c", MailboxID: "junk"}, "c/f-in c/f-proj c/f-26 c/f-arch c/f-junk"},
		{"default scope inside unified junk", SearchScope{Kind: "nojunk", View: "junk"}, "c/f-in c/f-proj c/f-26 c/f-arch s2~g/f-g c/f-junk"},
		{"all", SearchScope{Kind: "all", AccountID: "c", MailboxID: "in"}, "c/f-in c/f-proj c/f-26 c/f-arch s2~g/f-g c/f-junk"},
		{"unknown kind searches everything", SearchScope{Kind: "x"}, "c/f-in c/f-proj c/f-26 c/f-arch s2~g/f-g c/f-junk"},
		{"unified without junk and trash", SearchScope{Kind: "nojunk", View: "inbox"}, "c/f-in c/f-proj c/f-26 c/f-arch s2~g/f-g"},
		{"folder without a folder = account", SearchScope{Kind: "folder", AccountID: "s2~g"}, "s2~g/f-g"},
		// 统一收件箱: 各账号的收件箱, 含子文件夹时连同 c 的子文件夹。
		{"unified folder", SearchScope{Kind: "folder", View: "inbox"}, "c/f-in s2~g/f-g"},
		{"unified subfolders", SearchScope{Kind: "subfolders", View: "inbox"}, "c/f-in c/f-proj c/f-26 s2~g/f-g"},
		{"unified folder of one account", SearchScope{Kind: "folder", View: "inbox@s2~g"}, "s2~g/f-g"},
		// 统一视图里没有当前邮箱: 搜全部邮箱; 按账号展开的行搜那个账号。
		{"unified account", SearchScope{Kind: "account", View: "inbox"}, "c/f-in c/f-proj c/f-26 c/f-arch s2~g/f-g c/f-junk"},
		{"unified account row", SearchScope{Kind: "account", View: "unread@s2~g"}, "s2~g/f-g"},
		// 「未读」: 只搜它那些文件夹里的未读 (f-in 已读)。
		{"unread folder", SearchScope{Kind: "folder", View: "unread"}, "c/f-proj c/f-26 c/f-arch s2~g/f-g"},
		// 面板条件与文字同时满足。
		{"read only", SearchScope{Kind: "nojunk", AccountID: "c", Read: true}, "c/f-in"},
		{"unread in subfolders", SearchScope{Kind: "subfolders", AccountID: "c", MailboxID: "in", Unread: true}, "c/f-proj c/f-26"},
		{"subject", SearchScope{Kind: "all", Subject: "archiv"}, "c/f-arch"},
	}
	for _, c := range cases {
		if got := search(c.sc); got != c.want {
			t.Errorf("%s: got %q want %q", c.name, got, c.want)
		}
	}
}

// 搜索面板: 没有文字时按条件列出; 发件人、收件人、日期 (含截止日)、大小、星标、附件、无标签。
func TestSearchEmailsScopedConditions(t *testing.T) {
	a, st := newSmartFolderTestApp(t)
	ctx := context.Background()
	day := func(d int) time.Time { return time.Date(2026, 12, d, 12, 0, 0, 0, time.Local) }
	err := st.WithTx(ctx, func(tx *sql.Tx) error {
		return store.UpsertEmails(ctx, tx, "c", []store.Email{
			{ID: "a", Subject: "Objednávka", From: []store.Address{{Name: "Eva", Email: "eva@shop.example"}}, To: []store.Address{{Email: "me@example"}},
				MailboxIDs: []string{"in"}, ReceivedAt: day(1), Size: 2 << 20, HasAttachment: true, Keywords: []string{"$flagged", "prace"}},
			{ID: "b", Subject: "Schůzka", From: []store.Address{{Email: "petr@firma.example"}}, CC: []store.Address{{Email: "eva@shop.example"}},
				MailboxIDs: []string{"in"}, ReceivedAt: day(5), Size: 10 << 10},
			{ID: "c", Subject: "Spam", From: []store.Address{{Email: "eva@shop.example"}}, MailboxIDs: []string{"junk"}, ReceivedAt: day(6)},
		})
	})
	if err != nil {
		t.Fatal(err)
	}
	search := func(sc SearchScope, query string) string {
		t.Helper()
		sc.AccountID, sc.MailboxID = "c", "in"
		if sc.Kind == "" {
			sc.Kind = "nojunk"
		}
		got, err := a.SearchEmailsScoped(sc, query, 50)
		if err != nil {
			t.Fatal(err)
		}
		var ids []string
		for _, e := range got {
			if e.ID == "a" || e.ID == "b" || e.ID == "c" {
				ids = append(ids, e.ID)
			}
		}
		return strings.Join(ids, " ")
	}
	cases := []struct {
		name  string
		sc    SearchScope
		query string
		want  string
	}{
		{"nothing to search", SearchScope{}, "", ""},
		{"from", SearchScope{From: "eva@"}, "", "a"},
		{"from with junk", SearchScope{Kind: "account", From: "eva@"}, "", "c a"},
		{"to includes cc", SearchScope{To: "eva@"}, "", "b"},
		{"date range includes the last day", SearchScope{After: "2026-12-01", Before: "2026-12-05"}, "", "b a"},
		{"date after", SearchScope{After: "2026-12-02"}, "", "b"},
		{"larger than 1 MB", SearchScope{MinSize: 1 << 20}, "", "a"},
		{"smaller than 1 MB", SearchScope{MaxSize: 1 << 20}, "", "b"},
		{"starred", SearchScope{Flagged: true}, "", "a"},
		{"attachment", SearchScope{Attachment: true}, "", "a"},
		{"no tags", SearchScope{NotKeywords: []string{"prace", " "}}, "", "b"},
		{"conditions and text", SearchScope{To: "me@"}, "objed", "a"},
		{"text that does not match", SearchScope{To: "me@"}, "schůzka", ""},
	}
	for _, c := range cases {
		if got := search(c.sc, c.query); got != c.want {
			t.Errorf("%s: got %q want %q", c.name, got, c.want)
		}
	}
}

// 筛选文件夹自己的条件与面板的条件同时满足, 面板不能把它的发件人、旗标换掉。
func TestSearchInSmartFolderKeepsItsConditions(t *testing.T) {
	a, st := newSmartFolderTestApp(t)
	ctx := context.Background()
	at := time.Unix(1800000000, 0)
	from := func(addr string) []store.Address { return []store.Address{{Email: addr}} }
	if err := st.WithTx(ctx, func(tx *sql.Tx) error {
		return store.UpsertEmails(ctx, tx, "c", []store.Email{
			{ID: "boss", Subject: "zz", From: from("boss@firma.example"), MailboxIDs: []string{"in"}, ReceivedAt: at, Keywords: []string{"$flagged"}},
			{ID: "eva", Subject: "zz", From: from("eva@firma.example"), MailboxIDs: []string{"in"}, ReceivedAt: at},
		})
	}); err != nil {
		t.Fatal(err)
	}
	f, err := a.SaveSmartFolder(SmartFolder{Name: "Boss", From: "boss", Scope: "all"})
	if err != nil {
		t.Fatal(err)
	}
	for _, c := range []struct {
		sc   SearchScope
		want string
	}{
		{SearchScope{From: "firma"}, "c/boss"},
		{SearchScope{From: "eva"}, ""},
		{SearchScope{Flagged: true}, "c/boss"},
	} {
		c.sc.Kind, c.sc.View = "folder", smartViewPrefix+f.ID
		got, err := a.SearchEmailsScoped(c.sc, "", 50)
		if err != nil || keysOf(got) != c.want {
			t.Errorf("%+v: got %q (%v), want %q", c.sc, keysOf(got), err, c.want)
		}
	}
}

// 服务端检索: 命中而本地没有的邮件按服务器的判断列出, 条件都交给服务器, 不被排除的邮件不占名额。
func TestSearchEmailsScopedOnServer(t *testing.T) {
	srv := jmaptest.New(t)
	user := srv.AddUser("alice@one.test", "pw-alice")
	acc := srv.AddAccount("a", "alice@one.test")
	user.Grant(acc, true)
	old := time.Now().Add(-48 * time.Hour)
	acc.AddEmail(jmaptest.Email{ID: "first", Subject: "first", From: "x@ext.test", ReceivedAt: old})
	ta := newTestApp(t)
	ta.signInPrimary(srv, "alice@one.test", "pw-alice")
	ta.waitSubjects("a", "inbox", "first")

	// 以下只在服务器上, 本地还不知道。
	srv.SetAutoPush(false)
	acc.AddEmail(jmaptest.Email{ID: "ru", Subject: "Привет мир", From: "x@ext.test", ReceivedAt: old})
	acc.AddEmail(jmaptest.Email{ID: "cc", Subject: "copy", From: "x@ext.test", CC: []string{"eva@ext.test"}, ReceivedAt: old})
	acc.AddEmail(jmaptest.Email{ID: "plain", Subject: "report plain", From: "x@ext.test", ReceivedAt: old})
	// 更新的垃圾邮件与带标签的邮件, 比一次取的多。
	for i := range 6 {
		at := time.Now().Add(-time.Duration(i) * time.Minute)
		acc.AddEmail(jmaptest.Email{ID: fmt.Sprintf("junk%d", i), Subject: "report junk", From: "x@ext.test", Mailbox: "junk", ReceivedAt: at})
		id := acc.AddEmail(jmaptest.Email{ID: fmt.Sprintf("tag%d", i), Subject: "report tagged", From: "x@ext.test", ReceivedAt: at})
		acc.SetKeyword(id, "work", true)
	}

	for _, c := range []struct {
		name  string
		sc    SearchScope
		query string
		want  string
	}{
		{"subject in another case", SearchScope{Subject: "привет"}, "", "a/ru"},
		{"to includes cc", SearchScope{To: "eva@"}, "", "a/cc"},
		{"no labels, junk not counted", SearchScope{NotKeywords: []string{"work", "home"}}, "report", "a/plain"},
	} {
		c.sc.Kind, c.sc.AccountID, c.sc.MailboxID = "nojunk", "a", "inbox"
		got, err := ta.a.SearchEmailsScopedOnServer(c.sc, c.query, 3)
		if err != nil || keysOf(got) != c.want {
			t.Errorf("%s: got %q (%v), want %q", c.name, keysOf(got), err, c.want)
		}
	}

	// 文件夹比一个请求放得下的多: 分成几个请求, 一个都不漏。
	s, err := ta.a.syncerFor("a")
	if err != nil {
		t.Fatal(err)
	}
	boxes := make([]string, 0, 41)
	for i := range 40 {
		boxes = append(boxes, fmt.Sprintf("none%d", i))
	}
	ids, err := s.SearchServer(ta.ctx, "a", []syncer.EmailFilter{{Text: "привет"}}, append(boxes, "inbox"), 3)
	if err != nil || !slices.Equal(ids, []string{"ru"}) {
		t.Errorf("many folders: %v, %v", ids, err)
	}
}
