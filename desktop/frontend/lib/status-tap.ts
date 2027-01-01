/** iOS 点状态栏回到顶部: 系统只认 WebView 自己的滚动, 各栏是内部滚动, 由 Capacitor 的 statusTap 事件代办。 */
export function installStatusTap(): () => void {
  const onTap = () => {
    // 状态栏正下方那一栏里最高的滚动容器; 取屏幕中部的元素往上找。
    let el: Element | null = document.elementFromPoint(window.innerWidth / 2, window.innerHeight / 2);
    for (; el; el = el.parentElement) {
      if (el.scrollTop > 0 && /auto|scroll/.test(getComputedStyle(el).overflowY)) {
        el.scrollTo({ top: 0, behavior: "smooth" });
        return;
      }
    }
  };
  window.addEventListener("statusTap", onTap);
  return () => window.removeEventListener("statusTap", onTap);
}
