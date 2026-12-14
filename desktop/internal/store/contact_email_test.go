package store

import (
	"context"
	"database/sql"
	"testing"
)

// 邮件里点开地址时按邮箱找联系人: 任一邮箱完全相同才算 (不是子串), 不分大小写,
// 只在信任发件人通讯录里的卡片不算联系人。
func TestContactsWithEmail(t *testing.T) {
	ctx := context.Background()
	s := openTemp(t)
	books := []AddressBook{{ID: "b1", Name: "Personal", IsDefault: true}, {ID: "bt", Name: TrustedSendersBook}}
	contacts := []ContactRow{
		{ID: "c1", AddressBookIDs: []string{"b1"}, DisplayName: "Jan Novák", SortName: "novak",
			Emails: []ContactEmailRow{{Email: "jan@firma.cz"}, {Email: "Jan.Novak@Example.com"}}},
		{ID: "c2", AddressBookIDs: []string{"b1"}, DisplayName: "Robert", SortName: "robert",
			Emails: []ContactEmailRow{{Email: "rob.novak@example.com"}}},
		{ID: "t1", AddressBookIDs: []string{"bt"}, Emails: []ContactEmailRow{{Email: "jan.novak@example.com"}}},
	}
	if err := s.WithTx(ctx, func(tx *sql.Tx) error {
		if err := ReplaceAddressBooks(ctx, tx, "a", books); err != nil {
			return err
		}
		return UpsertContacts(ctx, tx, "a", contacts)
	}); err != nil {
		t.Fatalf("seed: %v", err)
	}

	got, err := s.ContactsWithEmail(ctx, " JAN.NOVAK@example.com ")
	if err != nil {
		t.Fatalf("contacts with email: %v", err)
	}
	if len(got) != 1 || got[0].ID != "c1" {
		t.Fatalf("contacts with email = %+v, want only c1 (second address, trusted card skipped)", got)
	}

	if got, _ := s.ContactsWithEmail(ctx, "novak@example.com"); len(got) != 0 {
		t.Fatalf("substring matched: %+v", got)
	}
	if got, _ := s.ContactsWithEmail(ctx, ""); len(got) != 0 {
		t.Fatalf("empty address matched: %+v", got)
	}
}
