package main

import "testing"

// 写信时借用签名: 列出所有登录里已设签名的发件身份, 没设签名的不列, 本机账号 id 带登录前缀。
func TestListSignaturesAcrossSignIns(t *testing.T) {
	ts := newTwoServers(t)
	ta := newTestApp(t)
	s2 := ts.signIn(ta)
	local2 := s2 + "~a"
	a := ta.a

	if got, err := a.ListSignatures(); err != nil || len(got) != 0 {
		t.Fatalf("no signatures yet: %+v %v", got, err)
	}

	groups, err := a.ListComposeIdentities(local2)
	if err != nil || len(groups) == 0 || len(groups[0].Identities) == 0 {
		t.Fatalf("identities of the second sign-in: %+v %v", groups, err)
	}
	carol := groups[0].Identities[0]
	if err := a.UpdateSignatureHTML(local2, carol.ID, "<p>Carol</p>", "Carol"); err != nil {
		t.Fatal(err)
	}

	got, err := a.ListSignatures()
	if err != nil {
		t.Fatal(err)
	}
	if len(got) != 1 || got[0].AccountID != local2 || got[0].IdentityID != carol.ID || got[0].HTMLSignature != "<p>Carol</p>" || got[0].Email != carol.Email {
		t.Fatalf("signatures = %+v", got)
	}
}
