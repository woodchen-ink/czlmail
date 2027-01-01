/**
 * 手机壳里软键盘弹起时: 给 <html> 打 keyboard-open (底部模块栏让位, 见 app-shell), 并把可视高度写进 --visual-height,
 * 让整个界面缩到键盘上方 (globals.css), 输入框与写信工具条不被盖住。
 *
 * WKWebView 弹键盘不缩布局视口, 只缩 visualViewport; 高度比布局视口少过 120px 才算键盘 (地址栏之类的小变化不算)。
 */
export function installKeyboardInset(): () => void {
  const vv = window.visualViewport;
  if (!vv || !document.documentElement.classList.contains("native")) return () => {};
  const root = document.documentElement;
  const update = () => {
    const open = window.innerHeight - vv.height > 120;
    root.classList.toggle("keyboard-open", open);
    if (open) {
      root.style.setProperty("--visual-height", `${Math.round(vv.height)}px`);
      // 固定定位的提示 (ui/sonner.tsx) 靠它让到键盘上方。
      root.style.setProperty("--keyboard-inset", `${Math.round(window.innerHeight - vv.height)}px`);
    } else {
      root.style.removeProperty("--visual-height");
      root.style.removeProperty("--keyboard-inset");
    }
  };
  vv.addEventListener("resize", update);
  update();
  return () => {
    vv.removeEventListener("resize", update);
    root.classList.remove("keyboard-open");
    root.style.removeProperty("--visual-height");
    root.style.removeProperty("--keyboard-inset");
  };
}
