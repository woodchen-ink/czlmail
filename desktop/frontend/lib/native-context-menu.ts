/**
 * WebView 自带的右键菜单 (后退、刷新、另存为、打印、更多工具) 对邮件程序没有意义, 还会把网页的另存为、打印
 * 暴露给用户。界面里有自己菜单的地方 (邮件行、文件夹、写信框…) 都会 preventDefault; 其余地方在这里拦下。
 * 输入框、可编辑区与选中的文字仍保留系统菜单 (剪切、复制、粘贴、拼写建议)。
 * 邮件正文在 iframe 里, 是另一个文档, 不受影响。
 */
export function installNativeContextMenuGuard(): () => void {
  const onContextMenu = (e: MouseEvent) => {
    if (e.defaultPrevented) return;
    const target = e.target instanceof Element ? e.target : null;
    if (target?.closest("input, textarea, select, [contenteditable]:not([contenteditable='false'])")) return;
    const selection = window.getSelection();
    if (selection && !selection.isCollapsed && selection.toString().trim() !== "") return;
    e.preventDefault();
  };
  document.addEventListener("contextmenu", onContextMenu);
  return () => document.removeEventListener("contextmenu", onContextMenu);
}
