// Synthetic account fixtures only; compiled with the unmodified Go Store and sortAccounts.
package main

import (
	"context"
	"database/sql"
	"encoding/json"
	"fmt"
	"os"

	"github.com/woodchen-ink/czlmail/desktop/internal/accountid"
	"github.com/woodchen-ink/czlmail/desktop/internal/store"
)

type accountSeed struct {
	id, name, caps    string
	personal, primary int
}

var tests = []accountSeed{
	{"c", "A Primary", "[]", 1, 1},
	{"p", "B Personal", "null", 1, 0},
	{"old", "C Null slot", "[null]", 0, 1},
	{"legacy", "D Legacy mixed", "[null,\"urn:ietf:params:jmap:submission\",\"urn:ietf:params:jmap:contacts\"]", 0, 0},
	{"badtype", "E Bad legacy type", "[3,\"urn:ietf:params:jmap:submission\"]", 0, 0},
	{"s2~c", "F Same upstream ID", "{}", 1, 1},
	{"s2~clock", "G Modern flags", "{\"urn:ietf:params:jmap:submission\":{\"maxDelayedSend\":42,\"MAXDELAYEDSEND\":90,\"maxDelayedSend\":null},\"urn:ietf:params:jmap:calendars:parse\":{}}", 0, 0},
	{"s2~limit", "H Malformed delay", "{\"urn:ietf:params:jmap:submission\":{\"maxDelayedSend\":\"bad\",\"MaxDelayedSend\":90}}", 0, 0},
	{"s2~neg", "I Negative delay", "{\"urn:ietf:params:jmap:submission\":{\"maxDelayedSend\":-1}}", 0, 0},
	{"s2~overflow", "J Overflow delay", "{\"urn:ietf:params:jmap:submission\":{\"maxDelayedSend\":9223372036854775808}}", 0, 0},
	{"s2~case", "K Unicode case", "{\"urn:ietf:params:jmap:submission\":{\"maxDelayedſend\":39}}", 0, 0},
	{"s2~repeat", "L Repeated URI", "{\"urn:ietf:params:jmap:submission\":{\"maxDelayedSend\":1},\"urn:ietf:params:jmap:submission\":{\"maxDelayedSend\":2}}", 0, 0},
	{"oldprefix~a", "M Removed sign-in", "{\"https://czl.net/jmap/upstream\":null}", 1, 1},
	{"u", "N Upstream merge", "{\"https://czl.net/jmap/upstream\":{\"Kind\":\"imap\",\"STATUS\":\"syncing\",\"status\":null,\"initialSync\":{\"Done\":12,\"Total\":24},\"INITIALSYNC\":{\"done\":14},\"initialSync\":{\"total\":null}}}", 0, 0},
	{"uv", "O Upstream reset", "{\"https://czl.net/jmap/upstream\":{\"initialSync\":{\"done\":12},\"initialSync\":null,\"initialSync\":{\"TOTAL\":40},\"code\":-7,\"code\":null}}", 0, 0},
	{"ubad", "P Bad upstream", "{\"https://czl.net/jmap/upstream\":{\"status\":\"syncing\",\"initialSync\":{\"done\":\"oops\"},\"code\":23}}", 0, 0},
	{"ulegacy", "Q Legacy no upstream value", "[\"https://czl.net/jmap/upstream\"]", 0, 0},
	{"uescape", "R UTF-16 upstream escape", "{\"https://czl.net/jmap/upstream\":{\"kind\":\"\\ud83d\\ude00 | \\ud800 | \\udc00 | \\\\ud800\"}}", 0, 0},
}

func check(err error) {
	if err != nil {
		panic(err)
	}
}

func main() {
	check(os.Mkdir("snapshot", 0700))
	ctx := context.Background()
	signIns := []lookSignIn{
		{id: "", endpoint: "https://primary.example.invalid/jmap", user: "offline-fixture@primary.example.invalid"},
		{id: "s2", endpoint: "https://shared.example.invalid/jmap", user: "offline-fixture@shared.example.invalid"},
	}
	hosts := map[string]string{"": "primary.example.invalid", "s2": "shared.example.invalid"}
	rank := map[string]int{"": 0, "s2": 1}
	byID := map[string]lookSignIn{"": signIns[0], "s2": signIns[1]}
	orderKeys := []string{
		"",
		"[\"https://shared.example.invalid/jmap#@offline-fixture@shared.example.invalid\",null,\"https://shared.example.invalid/jmap#c\",\"https://primary.example.invalid/jmap#p\",\"https://primary.example.invalid/jmap#p\",\"https://primary.example.invalid/jmap#legacy\"]",
		"[false,\"https://primary.example.invalid/jmap#p\",null,\"https://primary.example.invalid/jmap#old\",\"https://shared.example.invalid/jmap#neg\"]",
		"{\"not\":\"an array\"}",
	}
	for i, keys := range orderKeys {
		db, err := store.Open(ctx, fmt.Sprintf("snapshot/account-%d.db", i))
		check(err)
		var version int
		check(db.DB().QueryRow("PRAGMA user_version").Scan(&version))
		if version != 15 {
			panic("wrong Go Store schema")
		}
		check(db.WithTx(ctx, func(tx *sql.Tx) error {
			for _, a := range tests {
				if _, err := tx.ExecContext(ctx, "INSERT INTO accounts (id,name,is_personal,is_primary,account_capabilities,updated_at) VALUES(?,?,?,?,?,0)", a.id, a.name, a.personal, a.primary, a.caps); err != nil {
					return err
				}
			}
			return nil
		}))
		if keys != "" {
			check(db.SetStringSetting(ctx, "accountOrder:list", keys))
		}
		accounts, err := db.Accounts(ctx)
		check(err)
		for j := range accounts {
			accounts[j].SignIn, _ = accountid.Split(accounts[j].ID)
			accounts[j].SignInHost = hosts[accounts[j].SignIn]
		}
		sortAccounts(accounts, decodeAccountOrder(keys), byID, rank)
		b, err := json.Marshal(accounts)
		check(err)
		check(db.Close())
		check(os.WriteFile(fmt.Sprintf("snapshot/account-%d.json", i), b, 0600))
	}
	check(os.WriteFile("snapshot/.synthetic", []byte("czlmail-accounts-v15"), 0600))
}
