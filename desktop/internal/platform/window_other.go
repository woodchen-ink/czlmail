//go:build !windows

package platform

// CloseMainWindow 只有 Windows 需要: 其它系统保留原生的窗口按钮, 界面不自绘关闭按钮。
func CloseMainWindow() {}
