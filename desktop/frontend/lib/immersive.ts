"use client";

import { createContext, useContext, useEffect, useSyncExternalStore } from "react";

/**
 * 手机上让出底部模块栏: 多选时底部换成批量操作栏, 两条叠在一起既占高度又容易点错。
 * 推入的页面 (阅读、写信) 本身盖住整屏, 不用它。
 * 模块常驻挂载, 只有前台模块的要求算数: ModuleActive 由 app-shell 的 Pane 给出。
 */
export const ModuleActive = createContext(true);

let holders = 0;
const subs = new Set<() => void>();

function change(delta: number) {
  holders += delta;
  subs.forEach((f) => f());
}

/** on 为真且所在模块在前台时隐藏底部模块栏。 */
export function useImmersive(on: boolean) {
  const active = useContext(ModuleActive);
  const held = on && active;
  useEffect(() => {
    if (!held) return;
    change(1);
    return () => change(-1);
  }, [held]);
}

export function useImmersiveHeld(): boolean {
  return useSyncExternalStore(
    (f) => {
      subs.add(f);
      return () => subs.delete(f);
    },
    () => holders > 0,
    () => false,
  );
}
