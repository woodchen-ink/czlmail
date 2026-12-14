package main

import (
	"bytes"
	"encoding/base64"
	"io"
	"strings"
	"testing"
)

// 正文里粘贴的图片上传到发件账号, 发信时作为 cid: 内嵌部件; 只收图片, 坏数据在本地就拒绝。
func TestUploadInlineImage(t *testing.T) {
	ts := newTwoServers(t)
	ta := newTestApp(t)
	ts.signIn(ta)
	a := ta.a

	png := []byte("\x89PNG\r\n\x1a\nfake image bytes")
	up, err := a.UploadInlineImage("a", "image-1.png", "image/PNG; name=x", base64.StdEncoding.EncodeToString(png))
	if err != nil {
		t.Fatal(err)
	}
	if up.Type != "image/png" || up.Name != "image-1.png" || up.Size != int64(len(png)) || up.BlobID == "" {
		t.Fatalf("uploaded = %+v", up)
	}
	s, err := a.syncerFor("a")
	if err != nil {
		t.Fatal(err)
	}
	rc, err := s.DownloadBlob(ta.ctx, "a", up.BlobID)
	if err != nil {
		t.Fatalf("blob not on server: %v", err)
	}
	got, _ := io.ReadAll(rc)
	rc.Close()
	if !bytes.Equal(got, png) {
		t.Fatalf("blob content = %q", got)
	}

	if _, err := a.UploadInlineImage("a", "x.svg", "image/svg+xml", base64.StdEncoding.EncodeToString([]byte("<svg/>"))); err == nil {
		t.Fatal("svg accepted as inline image")
	}
	if _, err := a.UploadInlineImage("a", "x.png", "image/png", "not base64!"); err == nil || !strings.HasPrefix(err.Error(), "2074") {
		t.Fatalf("bad base64: err = %v", err)
	}
}
