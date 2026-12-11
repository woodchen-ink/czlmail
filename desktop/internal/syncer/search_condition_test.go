package syncer

import (
	"testing"
	"time"
)

// 搜索面板的条件进 Email/query: 正文、大小、已读; 一个条件里只能有一个 hasKeyword, 旗标优先于已读。
func TestEmailFilterCondition(t *testing.T) {
	after := time.Date(2026, 12, 1, 0, 0, 0, 0, time.UTC)
	c := EmailFilter{Text: "x", Body: "faktura", MinSize: 1 << 20, MaxSize: 5 << 20, Read: true, After: after, MailboxID: "m"}.condition()
	if c.Body != "faktura" || c.MinSize != 1<<20 || c.MaxSize != 5<<20 || c.HasKeyword != "$seen" ||
		c.After == nil || !c.After.Equal(after) || c.Before != nil || string(c.InMailbox) != "m" || c.Text != "x" {
		t.Fatalf("condition = %+v", c)
	}
	if c := (EmailFilter{Read: true, Flagged: true}).condition(); c.HasKeyword != "$flagged" {
		t.Fatalf("flagged should win over read, got %q", c.HasKeyword)
	}
	if c := (EmailFilter{Unread: true}).condition(); c.NotKeyword != "$seen" || c.HasKeyword != "" {
		t.Fatalf("unread: %+v", c)
	}
}
