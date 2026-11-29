package main

import (
	"context"
	"reflect"
	"testing"
)

// 「未读」逐个文件夹改: 去掉默认算的归档、加进默认不算的垃圾邮件; 默认范围的筛选文件夹跟着; 退出登录时清掉那个登录的文件夹。
func TestUnreadFolders(t *testing.T) {
	a, st := newSmartFolderTestApp(t)
	ctx := context.Background()

	unread := func(view string) string {
		t.Helper()
		got, err := a.ListUnified(view, 50, 0)
		if err != nil {
			t.Fatal(err)
		}
		return keysOf(got)
	}
	if got, want := unread("unread"), "c/1 c/5"; got != want {
		t.Fatalf("default: got %q want %q", got, want)
	}

	todo, err := a.SaveSmartFolder(SmartFolder{Name: "Ke zpracování", Flag: "flagged"})
	if err != nil {
		t.Fatal(err)
	}

	if err := a.SetUnreadFolders(UnreadFolders{
		// c/gone 是已删掉的文件夹, zz 是已不在的账号: 保存时去掉。
		Include: []string{"c/junk", "c/junk", "", "bez-lomitka", "c/gone"},
		Exclude: []string{"c/in", "s2~g/arch", "zz/in"},
	}); err != nil {
		t.Fatal(err)
	}
	got, err := a.GetUnreadFolders()
	if err != nil {
		t.Fatal(err)
	}
	if want := (UnreadFolders{Include: []string{"c/junk"}, Exclude: []string{"c/in", "s2~g/arch"}}); !reflect.DeepEqual(got, want) {
		t.Errorf("GetUnreadFolders = %+v, want %+v", got, want)
	}
	if got, want := unread("unread"), "c/4"; got != want {
		t.Errorf("picked folders: got %q want %q", got, want)
	}
	if got, want := unread("unread@s2~g"), ""; got != want {
		t.Errorf("one account: got %q want %q", got, want)
	}
	// 默认范围的筛选文件夹同「未读」: c 的归档算、收件箱不算、垃圾邮件算。
	if got, want := unread(smartViewPrefix+todo.ID), "c/2 c/4 s2~g/1"; got != want {
		t.Errorf("smart folder with the default scope: got %q want %q", got, want)
	}

	// 退出第二个登录只去掉它的文件夹。
	if err := a.forgetAccountSettings(st, func(acc string) bool { return acc == "s2~g" }); err != nil {
		t.Fatal(err)
	}
	if got, _ := a.GetUnreadFolders(); !reflect.DeepEqual(got.Exclude, []string{"c/in"}) || !reflect.DeepEqual(got.Include, []string{"c/junk"}) {
		t.Errorf("after forgetting s2: %+v", got)
	}

	// 两边都空即恢复默认, 设置清空。
	if err := a.SetUnreadFolders(UnreadFolders{}); err != nil {
		t.Fatal(err)
	}
	if v, _ := st.StringSetting(ctx, settingUnreadFolders); v != "" {
		t.Errorf("reset should clear the setting, got %q", v)
	}
	if got, want := unread("unread"), "c/1 c/5"; got != want {
		t.Errorf("after reset: got %q want %q", got, want)
	}
}

func TestNormalizeUnreadFolders(t *testing.T) {
	got := normalizeUnreadFolders(UnreadFolders{Include: []string{"b/2", "a/1", "a/1"}, Exclude: []string{"a/1", " c/3 "}})
	want := UnreadFolders{Include: []string{"b/2"}, Exclude: []string{"a/1", "c/3"}}
	if !reflect.DeepEqual(got, want) {
		t.Errorf("got %+v want %+v", got, want)
	}
}
