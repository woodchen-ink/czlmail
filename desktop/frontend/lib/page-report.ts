import { api, hasRuntime } from "@/lib/api";

/**
 * 向后端报到: 页面加载时记导航类型与地址, 离开时 (pagehide) 记一笔。
 * 后端据此判断窗口里显示的是不是应用本身 (src-tauri/src/watchdog.rs 的主页面看门狗),
 * 主页面被导航走时也能从日志看出是刷新、后退还是跳转。
 */
export function installPageReport(): () => void {
  if (!hasRuntime()) return () => {};
  const entry = performance.getEntriesByType("navigation")[0] as PerformanceNavigationTiming | undefined;
  api.reportPageLoad(entry?.type ?? "unknown", location.href).catch(() => {});
  const onHide = () => {
    api.reportPageLeave(location.href).catch(() => {});
  };
  window.addEventListener("pagehide", onHide);
  return () => window.removeEventListener("pagehide", onHide);
}
