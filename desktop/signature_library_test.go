package main

import (
	"context"
	"encoding/json"
	"io"
	"log/slog"
	"path/filepath"
	"strings"
	"testing"
	"time"

	"github.com/woodchen-ink/czlmail/desktop/internal/store"
)

// 签名库: 新建拿到 id, 修改按 id, 名字必填, 单个签名有大小上限, 删除留墓碑。
func TestSaveLibrarySignature(t *testing.T) {
	ctx := context.Background()
	st, err := store.Open(ctx, filepath.Join(t.TempDir(), "cache.db"))
	if err != nil {
		t.Fatal(err)
	}
	defer st.Close()
	a := &App{ctx: ctx, store: st, log: slog.New(slog.NewTextHandler(io.Discard, nil))}
	a.tap = func(string, ...any) {}

	ext, err := a.SaveLibrarySignature(LibrarySignature{Name: "  External  ", HTML: "<p>Martin</p>"})
	if err != nil {
		t.Fatal(err)
	}
	if ext.ID == "" || ext.Name != "External" {
		t.Fatalf("new signature = %+v", ext)
	}
	if _, err := a.SaveLibrarySignature(LibrarySignature{Name: "Internal", HTML: "<p>Martin, +420 …</p>"}); err != nil {
		t.Fatal(err)
	}
	if _, err := a.SaveLibrarySignature(LibrarySignature{ID: ext.ID, Name: "Customers", HTML: "<p>M.</p>"}); err != nil {
		t.Fatal(err)
	}
	if _, err := a.SaveLibrarySignature(LibrarySignature{Name: " ", HTML: "<p>x</p>"}); err == nil || !strings.HasPrefix(err.Error(), "2178") {
		t.Fatalf("empty name: err = %v", err)
	}
	big := "<p>" + strings.Repeat("x", maxLibrarySignatureBytes) + "</p>"
	if _, err := a.SaveLibrarySignature(LibrarySignature{Name: "Big", HTML: big}); err == nil || !strings.HasPrefix(err.Error(), "2177") {
		t.Fatalf("too large: err = %v", err)
	}

	list, err := a.ListLibrarySignatures()
	if err != nil {
		t.Fatal(err)
	}
	if len(list) != 2 || list[0].Name != "Customers" || list[0].ID != ext.ID || list[1].Name != "Internal" {
		t.Fatalf("list = %+v", list)
	}

	if err := a.DeleteLibrarySignature(ext.ID); err != nil {
		t.Fatal(err)
	}
	list, _ = a.ListLibrarySignatures()
	if len(list) != 1 || list[0].Name != "Internal" {
		t.Fatalf("after delete list = %+v", list)
	}
	rows, _ := st.TimedSettingsWithPrefix(ctx, librarySignaturePrefix)
	if r, ok := rows[ext.ID]; !ok || r.Value != "" {
		t.Fatalf("deleted signature must leave a tombstone, rows = %+v", rows)
	}
}

// 同步文件: 逐条最后修改者胜, 墓碑写成 deletedAt 并传到别的设备, 过期的墓碑不再写进文件。
func TestSignaturesFileMerge(t *testing.T) {
	now := time.Date(2026, 12, 3, 12, 0, 0, 0, time.UTC)
	ts := func(d time.Duration) int64 { return now.Add(d).Unix() }
	val := func(name, html string) string {
		return encodeSignatureValue(librarySignatureValue{Name: name, HTML: html})
	}

	local := map[string]store.TimedSetting{
		"a": {Value: val("Local newer", "<p>a2</p>"), UpdatedAt: ts(-time.Hour)},
		"b": {Value: val("Local older", "<p>b1</p>"), UpdatedAt: ts(-3 * time.Hour)},
		"c": {Value: "", UpdatedAt: ts(-time.Hour)},                  // 本机删了
		"d": {Value: "", UpdatedAt: ts(-100 * 24 * time.Hour)},       // 过期的墓碑
		"e": {Value: val("Only here", "<p>e</p>"), UpdatedAt: ts(0)}, // 还没传上去
	}
	file := signaturesFile{Version: 1, Type: signaturesFileType, Signatures: map[string]signatureFile{
		"a": {Name: "Remote older", HTML: "<p>a1</p>", UpdatedAt: isoTime(ts(-2 * time.Hour))},
		"b": {Name: "Remote newer", HTML: "<p>b2</p>", UpdatedAt: isoTime(ts(-2 * time.Hour))},
		"c": {Name: "Still there", HTML: "<p>c</p>", UpdatedAt: isoTime(ts(-2 * time.Hour))},
		"f": {UpdatedAt: isoTime(ts(-120 * 24 * time.Hour)), DeletedAt: isoTime(ts(-120 * 24 * time.Hour))},
	}}
	// 走一遍 JSON, 与真实的文件一样。
	raw, _ := json.Marshal(file)
	var parsed signaturesFile
	if err := json.Unmarshal(raw, &parsed); err != nil {
		t.Fatal(err)
	}
	remote := signaturesFromFile(parsed)

	dropped := dropExpiredSignatureTombstones(local, remote, now)
	if !dropped {
		t.Fatal("the expired tombstone in the file must be dropped")
	}
	merged, changes, remoteChanged := mergeTimed(local, remote, nil)
	if !remoteChanged {
		t.Fatal("local changes must be written to the file")
	}
	if len(changes) != 1 || decodeSignatureValue(changes["b"].Value).Name != "Remote newer" {
		t.Fatalf("local changes = %+v", changes)
	}
	out := signaturesToFile(merged, now)
	if got := out.Signatures["a"]; got.Name != "Local newer" || got.DeletedAt != "" {
		t.Fatalf("a = %+v", got)
	}
	if got := out.Signatures["c"]; got.DeletedAt == "" || got.Name != "" || got.HTML != "" {
		t.Fatalf("c must be a tombstone, got %+v", got)
	}
	if _, ok := out.Signatures["d"]; ok {
		t.Fatal("expired local tombstone must not be written")
	}
	if _, ok := out.Signatures["f"]; ok {
		t.Fatal("expired remote tombstone must not be written back")
	}
	if got := out.Signatures["e"]; got.Name != "Only here" {
		t.Fatalf("e = %+v", got)
	}
	// 墓碑读回来仍是墓碑。
	back := signaturesFromFile(out)
	if back["c"].Value != "" || back["c"].UpdatedAt != ts(-time.Hour) {
		t.Fatalf("tombstone round trip = %+v", back["c"])
	}
}
