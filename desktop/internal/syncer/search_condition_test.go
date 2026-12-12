package syncer

import (
	"encoding/json"
	"testing"
	"time"
)

// 搜索面板的条件进 Email/query: 正文、大小、已读; 一个条件里只能有一个 hasKeyword, 旗标占用它。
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

// 一个条件放不下的关键字用 AND 接在后面; 放得下时不用 AND。
func TestEmailFilterCombined(t *testing.T) {
	cases := []struct {
		name string
		f    EmailFilter
		want string
	}{
		{"one label", EmailFilter{NotKeywords: []string{"work"}}, `{"notKeyword":"work"}`},
		{"read", EmailFilter{Read: true}, `{"hasKeyword":"$seen"}`},
		{"read and flagged", EmailFilter{Read: true, Flagged: true},
			`{"operator":"AND","conditions":[{"hasKeyword":"$flagged"},{"hasKeyword":"$seen"}]}`},
		{"unread without labels", EmailFilter{Unread: true, NotKeywords: []string{"a", "b"}},
			`{"operator":"AND","conditions":[{"notKeyword":"$seen"},{"notKeyword":"a"},{"notKeyword":"b"}]}`},
		{"cc outside junk", EmailFilter{CC: "eva", NotOnlyIn: []string{"junk", "trash"}},
			`{"inMailboxOtherThan":["junk","trash"],"cc":"eva"}`},
	}
	for _, c := range cases {
		got, err := json.Marshal(c.f.filter())
		if err != nil || string(got) != c.want {
			t.Errorf("%s: got %s (%v), want %s", c.name, got, err, c.want)
		}
	}
}
