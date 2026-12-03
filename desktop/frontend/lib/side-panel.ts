"use client";

import { useSyncExternalStore } from "react";

import { t, tContext } from "@/lib/i18n";
import type { Module } from "@/lib/app-bus";

/**
 * 应用右侧的侧边面板 (components/side-panel): 开关、宽度、显示哪些部分、哪些部分收起。
 *
 * 只记在本机 (localStorage), 跟分栏宽度一样随这台机器的屏幕走, 不同步到别的设备。
 */

export type PanelSection = "month" | "agenda" | "todo";

/** 面板里从上到下的顺序。 */
export const PANEL_SECTIONS: readonly PanelSection[] = ["month", "agenda", "todo"];

export function sectionLabel(section: PanelSection): string {
  switch (section) {
    case "month":
      return t("小月历");
    case "agenda":
      return t("议程");
    case "todo":
      return tContext("module", "待办");
  }
}

/** 与所在模块重复的部分不显示: 日历模块里不放议程, 待办模块里不放待办。 */
const REDUNDANT: Partial<Record<Module, PanelSection[]>> = { calendar: ["agenda"], todo: ["todo"] };

export const PANEL_MIN_WIDTH = 260;
export const PANEL_MAX_WIDTH = 480;
const PANEL_DEFAULT_WIDTH = 300;

export interface SidePanelPrefs {
  open: boolean;
  /** 列模式的宽度 (像素)。 */
  width: number;
  sections: Record<PanelSection, boolean>;
  /** 收起的部分 (只剩标题行)。 */
  collapsed: Partial<Record<PanelSection, boolean>>;
}

const KEY = "czlmail.sidePanel";

const DEFAULTS: SidePanelPrefs = {
  open: false,
  width: PANEL_DEFAULT_WIDTH,
  sections: { month: true, agenda: true, todo: true },
  collapsed: {},
};

function clampWidth(px: number): number {
  return Math.round(Math.min(PANEL_MAX_WIDTH, Math.max(PANEL_MIN_WIDTH, px)));
}

function read(): SidePanelPrefs {
  try {
    const raw = localStorage.getItem(KEY);
    if (!raw) return DEFAULTS;
    const v = JSON.parse(raw) as Partial<SidePanelPrefs> | null;
    if (!v || typeof v !== "object") return DEFAULTS;
    const sections = { ...DEFAULTS.sections };
    const collapsed: SidePanelPrefs["collapsed"] = {};
    for (const s of PANEL_SECTIONS) {
      if (typeof v.sections?.[s] === "boolean") sections[s] = v.sections[s];
      if (v.collapsed?.[s] === true) collapsed[s] = true;
    }
    return {
      open: v.open === true,
      width: typeof v.width === "number" && Number.isFinite(v.width) ? clampWidth(v.width) : PANEL_DEFAULT_WIDTH,
      sections,
      collapsed,
    };
  } catch {
    return DEFAULTS;
  }
}

let current: SidePanelPrefs | null = null;
const listeners = new Set<() => void>();

export function sidePanelPrefs(): SidePanelPrefs {
  if (!current) current = read();
  return current;
}

/** 改设置并通知所有订阅者; 全部部分都关掉时面板一并关上。 */
export function updateSidePanel(change: (prev: SidePanelPrefs) => Partial<SidePanelPrefs>) {
  const prev = sidePanelPrefs();
  const next = { ...prev, ...change(prev) };
  next.width = clampWidth(next.width);
  if (!PANEL_SECTIONS.some((s) => next.sections[s])) next.open = false;
  current = next;
  try {
    localStorage.setItem(KEY, JSON.stringify(next));
  } catch {
    // 存不下只影响下次启动。
  }
  for (const fn of listeners) fn();
}

export function setSectionShown(section: PanelSection, shown: boolean) {
  updateSidePanel((p) => ({ sections: { ...p.sections, [section]: shown } }));
}

export function setSectionCollapsed(section: PanelSection, collapsed: boolean) {
  updateSidePanel((p) => ({ collapsed: { ...p.collapsed, [section]: collapsed } }));
}

function subscribe(fn: () => void) {
  listeners.add(fn);
  return () => listeners.delete(fn);
}

export function useSidePanel(): SidePanelPrefs {
  return useSyncExternalStore(subscribe, sidePanelPrefs, () => DEFAULTS);
}

/**
 * 在这个模块里实际显示的部分: 用户勾选的、账号支持的 (available), 去掉与模块重复的。
 * 结果为空时模块栏里的开关也隐藏。
 */
export function visibleSections(prefs: SidePanelPrefs, module: Module, available: ReadonlySet<PanelSection>): PanelSection[] {
  const redundant = REDUNDANT[module] ?? [];
  return PANEL_SECTIONS.filter((s) => prefs.sections[s] && available.has(s) && !redundant.includes(s));
}
