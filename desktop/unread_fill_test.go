package main

import (
	"fmt"
	"slices"
	"testing"
	"time"

	"github.com/woodchen-ink/czlmail/desktop/internal/jmaptest"
	"github.com/woodchen-ink/czlmail/desktop/internal/store"
)

// 「未读」里引导窗口之外的旧未读邮件: 角标按服务端 unreadEmails 算, 列表翻页时也要从服务端补进来。
func TestUnreadFillsBeyondBootstrapWindow(t *testing.T) {
	srv := jmaptest.New(t)
	acc := srv.AddAccount("a", "alice@one.test")
	srv.AddUser("alice@one.test", "pw-alice").Grant(acc, true)
	base := time.Now().Add(-48 * time.Hour)
	// 三封很旧的未读在归档里, 后面压着超过引导窗口的已读邮件, 最新一封未读在收件箱。
	for i := range 3 {
		acc.AddEmail(jmaptest.Email{Subject: fmt.Sprintf("old unread %d", i), Mailbox: "archive", ReceivedAt: base.Add(time.Duration(i) * time.Minute)})
	}
	for i := range 505 {
		acc.AddEmail(jmaptest.Email{Subject: "read", Seen: true, ReceivedAt: base.Add(time.Hour + time.Duration(i)*time.Minute)})
	}
	acc.AddEmail(jmaptest.Email{Subject: "fresh", ReceivedAt: time.Now()})

	ta := newTestApp(t)
	ta.signInPrimary(srv, "alice@one.test", "pw-alice")
	st := ta.store()
	local := func(box string) []string {
		list, err := st.EmailsInMailboxes(ta.ctx, []store.MailboxRef{{AccountID: "a", MailboxID: box}}, true, 50, 0)
		if err != nil {
			t.Fatal(err)
		}
		var out []string
		for _, e := range list {
			out = append(out, e.Subject)
		}
		return out
	}
	waitFor(t, "bootstrap", func() bool { return slices.Contains(local("inbox"), "fresh") })
	if got := local("archive"); len(got) != 0 {
		t.Fatalf("old unread should be outside the bootstrap window, cached: %v", got)
	}

	list, err := ta.a.ListUnified("unread", 50, 0)
	if err != nil {
		t.Fatal(err)
	}
	var got []string
	for _, e := range list {
		got = append(got, e.Subject)
	}
	if want := []string{"fresh", "old unread 2", "old unread 1", "old unread 0"}; !slices.Equal(got, want) {
		t.Fatalf("unread = %v, want %v", got, want)
	}
}
