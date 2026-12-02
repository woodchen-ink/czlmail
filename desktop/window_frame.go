//go:build !ios && !android

package main

import (
	"runtime"

	"github.com/woodchen-ink/czlmail/desktop/internal/platform"
)

// Windows 上去掉系统标题栏: 最小化、最大化、关闭按钮由界面画在顶行最右侧,
// 拖动窗口靠各栏顶行的空白处 (前端 lib/window-frame.ts)。
// macOS 保留原生红绿灯, 只隐藏标题栏 (main.go 的 TitleBarHidden); Linux 照旧用系统标题栏。
var framelessWindow = runtime.GOOS == "windows"

// CloseWindow 是界面自绘的关闭按钮: 与点系统标题栏的关闭按钮相同 (缩到托盘还是退出由 HideWindowOnClose 决定)。
func (a *App) CloseWindow() {
	platform.CloseMainWindow()
}
