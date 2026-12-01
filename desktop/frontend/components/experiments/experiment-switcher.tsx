"use client";

// 试验对比面板 (exp/warm-ui 分支专用, 不合并): Wails 窗口没有地址栏, 用它在同一页面来回切换。
// 快捷键 Ctrl+Alt+W 暖灰、Ctrl+Alt+M 柔和动效、Ctrl+Alt+E 显示 / 隐藏面板。

import { useEffect, useState } from "react";

import { isExperimentOn, setExperiment, UI_EXPERIMENTS, type UiExperiment } from "@/lib/ui-experiments";
import { cn } from "@/lib/utils";

const HOTKEYS: Record<string, UiExperiment> = { w: "theme-warm", m: "motion-soft" };

export function ExperimentSwitcher() {
  const [state, setState] = useState<Record<UiExperiment, boolean> | null>(null);
  const [hidden, setHidden] = useState(false);

  useEffect(() => {
    const read = () =>
      setState(Object.fromEntries(UI_EXPERIMENTS.map((x) => [x.key, isExperimentOn(x.key)])) as Record<UiExperiment, boolean>);
    read();
    const onKey = (e: KeyboardEvent) => {
      if (!e.ctrlKey || !e.altKey) return;
      const k = e.key.toLowerCase();
      if (k === "e") {
        setHidden((h) => !h);
      } else if (HOTKEYS[k]) {
        setExperiment(HOTKEYS[k], !isExperimentOn(HOTKEYS[k]));
        read();
      } else return;
      e.preventDefault();
    };
    window.addEventListener("keydown", onKey);
    return () => window.removeEventListener("keydown", onKey);
  }, []);

  if (!state || hidden) return null;
  return (
    <div className="bg-popover text-popover-foreground fixed right-3 bottom-3 z-50 flex items-center gap-1 rounded-lg border p-1 text-xs shadow-md select-none">
      <span className="text-muted-foreground px-1.5">试验</span>
      {UI_EXPERIMENTS.map((x) => (
        <button
          key={x.key}
          type="button"
          onClick={() => {
            setExperiment(x.key, !state[x.key]);
            setState({ ...state, [x.key]: !state[x.key] });
          }}
          className={cn(
            "rounded-md px-2 py-1 transition-colors duration-75",
            state[x.key] ? "bg-primary text-primary-foreground" : "hover:bg-secondary",
          )}
        >
          {x.label}
        </button>
      ))}
    </div>
  );
}
