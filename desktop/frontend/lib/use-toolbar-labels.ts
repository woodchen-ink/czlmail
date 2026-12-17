"use client";

import { useLayoutEffect, useRef } from "react";

/**
 * 工具条按钮的文字随可用宽度一个个收起 (同 Outlook 的简化功能区), 放得下几个就留几个。
 * 带 data-collapse-order 的文字按序号从小到大先收起 (序号小 = 不太重要), 收起的加 data-collapsed,
 * 按钮只剩图标, 名称在提示里。看的是工具条自己的宽度而不是窗口宽度, 三栏布局里阅读栏窄时也会收起。
 * 直接改 DOM 而不走 state: 在 ResizeObserver 回调里 (绘制前) 一次量完, 不闪, 也不会一级级跳。
 * key 变化 (语言、按钮组合) 时重新量。
 */
export function useToolbarLabels(key: string) {
  const ref = useRef<HTMLDivElement>(null);

  useLayoutEffect(() => {
    const el = ref.current;
    if (!el) return;
    const fit = () => {
      const labels = Array.from(el.querySelectorAll<HTMLElement>("[data-collapse-order]")).sort(
        (a, b) => Number(a.dataset.collapseOrder) - Number(b.dataset.collapseOrder),
      );
      for (const label of labels) label.removeAttribute("data-collapsed");
      for (const label of labels) {
        if (el.scrollWidth <= el.clientWidth + 1) break;
        label.setAttribute("data-collapsed", "");
      }
    };
    fit();
    const observer = new ResizeObserver(fit);
    observer.observe(el);
    return () => observer.disconnect();
  }, [key]);

  return ref;
}
