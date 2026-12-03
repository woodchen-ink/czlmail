package main

import (
	"io"
	"log/slog"
	"sync/atomic"
	"testing"
	"time"
)

func TestMainFrameWatch(t *testing.T) {
	old := pageLoadTimeout
	pageLoadTimeout = 50 * time.Millisecond
	t.Cleanup(func() { pageLoadTimeout = old })

	newApp := func() (*App, *atomic.Int32) {
		a := &App{log: slog.New(slog.NewTextHandler(io.Discard, nil))}
		var n atomic.Int32
		a.frame.reload = func() { n.Add(1) }
		return a, &n
	}
	wait := func() { time.Sleep(3 * pageLoadTimeout) }

	t.Run("report after navigation", func(t *testing.T) {
		a, n := newApp()
		a.frameNavigated()
		a.ReportPageLoad("navigate", "http://wails.localhost/")
		wait()
		if n.Load() != 0 {
			t.Fatal("reloaded although the app loaded")
		}
	})

	t.Run("report before navigation completes", func(t *testing.T) {
		a, n := newApp()
		a.ReportPageLoad("reload", "http://wails.localhost/")
		a.frameNavigated()
		wait()
		if n.Load() != 0 {
			t.Fatal("reloaded although the app loaded")
		}
	})

	t.Run("navigated to an error page", func(t *testing.T) {
		a, n := newApp()
		a.frame.lastReport = time.Now().Add(-time.Hour)
		a.frameNavigated()
		wait()
		if n.Load() != 1 {
			t.Fatalf("reloads = %d, want 1", n.Load())
		}
		// 一分钟内再跳走不再重载。
		a.frameNavigated()
		wait()
		if n.Load() != 1 {
			t.Fatalf("reloads = %d, want 1 within the cooldown", n.Load())
		}
	})
}
