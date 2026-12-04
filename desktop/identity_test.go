package main

import (
	"context"
	"database/sql"
	"io"
	"log/slog"
	"path/filepath"
	"testing"

	"git.sr.ht/~rockorager/go-jmap"

	"github.com/woodchen-ink/czlmail/desktop/internal/config"
	"github.com/woodchen-ink/czlmail/desktop/internal/store"
)

func sessionWith(ids ...string) *jmap.Client {
	accs := map[jmap.ID]jmap.Account{}
	for _, id := range ids {
		accs[jmap.ID(id)] = jmap.Account{}
	}
	return &jmap.Client{Session: &jmap.Session{Accounts: accs}}
}

func cachedEmails(t *testing.T, st *store.Store) int {
	t.Helper()
	var n int
	if err := st.DB().QueryRow(`SELECT COUNT(*) FROM emails`).Scan(&n); err != nil {
		t.Fatal(err)
	}
	return n
}

// 首次登录 (没有归属记录) 不清、同一人重新登录不清、换人登录清空。
func TestEnsureCacheOwner(t *testing.T) {
	ctx := context.Background()
	st, err := store.Open(ctx, filepath.Join(t.TempDir(), "cache.db"))
	if err != nil {
		t.Fatal(err)
	}
	defer st.Close()
	a := &App{log: slog.New(slog.NewTextHandler(io.Discard, nil))}
	if err := st.WithTx(ctx, func(tx *sql.Tx) error {
		if err := store.UpsertAccounts(ctx, tx, []store.Account{{ID: "c", Name: "wood"}}, nil); err != nil {
			return err
		}
		return store.UpsertEmails(ctx, tx, "c", []store.Email{{ID: "m1", Subject: "mine"}})
	}); err != nil {
		t.Fatal(err)
	}
	wood := config.Config{SessionEndpoint: "https://mail.example/jmap/session", Username: "wood@example"}
	other := config.Config{SessionEndpoint: wood.SessionEndpoint, Username: "appreview@example"}

	if err := a.ensureCacheOwner(ctx, st, wood, sessionWith("c")); err != nil {
		t.Fatalf("first sign-in: %v", err)
	}
	if cachedEmails(t, st) != 1 {
		t.Fatal("first sign-in of the cache's own user must keep the cache")
	}
	if err := a.ensureCacheOwner(ctx, st, wood, sessionWith("c")); err != nil || cachedEmails(t, st) != 1 {
		t.Fatalf("same user again: err=%v emails=%d", err, cachedEmails(t, st))
	}
	if err := a.ensureCacheOwner(ctx, st, other, sessionWith("u")); err != nil {
		t.Fatalf("different user: %v", err)
	}
	if cachedEmails(t, st) != 0 {
		t.Fatal("a different user must not see the previous user's cache")
	}
}

// 换人登录时, 上一个人的「我的签名」与标签定义 (同步自主登录的网盘) 要清掉, 不然会被同步进新人的网盘;
// 有附加登录与没有附加登录两条路径都要清。
func TestEnsureCacheOwnerClearsSignaturesAndTags(t *testing.T) {
	for _, withExtra := range []bool{false, true} {
		ctx := context.Background()
		st, err := store.Open(ctx, filepath.Join(t.TempDir(), "cache.db"))
		if err != nil {
			t.Fatal(err)
		}
		a := &App{ctx: ctx, log: slog.New(slog.NewTextHandler(io.Discard, nil))}
		if withExtra {
			a.extra = []*signIn{{id: "s1"}}
		}
		wood := config.Config{SessionEndpoint: "https://mail.example/jmap/session", Username: "wood@example"}
		other := config.Config{SessionEndpoint: wood.SessionEndpoint, Username: "someone@example"}
		if err := a.ensureCacheOwner(ctx, st, wood, sessionWith("c")); err != nil {
			t.Fatal(err)
		}
		for _, key := range []string{librarySignaturePrefix + "sig1", messageTagPrefix + "$work"} {
			if err := st.SetStringSetting(ctx, key, `{"name":"x"}`); err != nil {
				t.Fatal(err)
			}
		}
		if err := a.ensureCacheOwner(ctx, st, other, sessionWith("u")); err != nil {
			t.Fatalf("withExtra=%v: %v", withExtra, err)
		}
		for _, prefix := range []string{librarySignaturePrefix, messageTagPrefix} {
			rows, err := st.TimedSettingsWithPrefix(ctx, prefix)
			if err != nil {
				t.Fatal(err)
			}
			if len(rows) != 0 {
				t.Errorf("withExtra=%v: %q settings of the previous user survived: %v", withExtra, prefix, rows)
			}
		}
		st.Close()
	}
}
