//go:build !ios && !android

package main

import (
	"log/slog"
	"strconv"
	"strings"
	"sync"
	"time"

	"github.com/wailsapp/wails/v2/pkg/runtime"
)

// wailsLogger 把 Wails 自己的日志 (WebView2 进程崩溃等) 写进 czlmail.log; 不接时它只打到 stdout,
// 正式版里看不到, 白屏只能猜原因。Info 及以下按 Debug 记, 默认级别下不落盘。
type wailsLogger struct {
	app *App

	mu         sync.Mutex
	lastReload time.Time
}

func (l *wailsLogger) log() *slog.Logger { return l.app.log.With("from", "wails") }

func (l *wailsLogger) Print(message string)   { l.log().Debug(message) }
func (l *wailsLogger) Trace(message string)   { l.log().Debug(message) }
func (l *wailsLogger) Debug(message string)   { l.log().Debug(message) }
func (l *wailsLogger) Info(message string)    { l.log().Debug(message) }
func (l *wailsLogger) Warning(message string) { l.log().Warn(message) }
func (l *wailsLogger) Fatal(message string)   { l.log().Error(message) }

func (l *wailsLogger) Error(message string) {
	l.log().Error(message)
	if kind, ok := webviewFailedKind(message); ok && kind == webviewRenderProcessExited {
		l.reloadAfterCrash()
	}
}

// Wails 处理 ProcessFailed 时只记这一行 (拼写照抄 Wails v2.17.1 frontend.go), 不给回调。
const webviewFailedPrefix = "WebVie2wProcess failed with kind "

// COREWEBVIEW2_PROCESS_FAILED_KIND_RENDER_PROCESS_EXITED: 页面的渲染进程退出 (多为内存不够被杀)。
// WebView2 自动起新的渲染进程并显示错误页, 界面上是一个 failed 和 Reload 按钮。
// 其它种类不重载: 浏览器进程退出时 Wails 自己弹窗退出; 子框架 (邮件正文 iframe) 崩溃不影响整页;
// 渲染进程卡死时页面里的脚本跑不了, 重载也发不出去。
const webviewRenderProcessExited = 1

func webviewFailedKind(message string) (int, bool) {
	rest, ok := strings.CutPrefix(message, webviewFailedPrefix)
	if !ok {
		return 0, false
	}
	kind, err := strconv.Atoi(strings.TrimSpace(rest))
	return kind, err == nil
}

// reloadAfterCrash 等错误页出来后把窗口导航回应用首页, 不用用户点 Reload。
// 一分钟内再次崩溃说明一加载就崩, 留在错误页, 不来回重载。
func (l *wailsLogger) reloadAfterCrash() {
	l.mu.Lock()
	if time.Since(l.lastReload) < time.Minute {
		l.mu.Unlock()
		l.log().Warn("render process crashed again within a minute, not reloading")
		return
	}
	l.lastReload = time.Now()
	l.mu.Unlock()

	go func() {
		time.Sleep(time.Second)
		if l.app.ctx == nil {
			return
		}
		l.log().Info("reloading after render process crash")
		runtime.WindowReloadApp(l.app.ctx)
	}()
}
