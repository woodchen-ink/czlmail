"use client";

// CZL 吉祥物 Mu (像素边牧)。帧数据取自 czl-skill frontend-design/mascot/frames.json, 不手抄像素;
// 时序按 7-mascot.md §7.4: 170ms 一拍、逐帧硬切, 无视「减少动效」。
// 只用两种状态: 待命 idle (每 18 拍眨一次眼) 与点击彩蛋 catch (接飞盘, 16 拍后回待命)。
// 同一视口最多一只, 只作点缀: 不放 Logo 位, 不替代骨架屏与错误态。

import { useEffect, useState } from "react";

import data from "./mu-frames.json";

type Frame = keyof typeof data.frames;

const BEAT = 170;
// 画布: 角色 16×16, 接飞盘向上预留 2 格、向右预留 6 格 (§7.5)。
const PAD_TOP = 2;
const COLS = 22;
const ROWS = 18;

// 接飞盘 16 拍: [角色帧, 角色 y 偏移, 飞盘位置 (null = 叼在嘴里, 随角色移动)]。
const CATCH: [Frame, number, [number, number] | null][] = [
  ["perk", 0, [17, -2]],
  ["perk", 0, [15, 0]],
  ["look-right", -1, [12, 3]],
  ["look-right", -2, [9, 6]],
  ["happy", -2, null],
  ["happy", -1, null],
  ["happy", 0, null],
  ["happy", 0, null],
  ["happy", 0, null],
  ["happy", 0, null],
  ["happy", -1, null],
  ["happy", 0, null],
  ["happy", 0, null],
  ["happy", 0, null],
  ["happy", 0, null],
  ["happy", 0, null],
];
const MOUTH: [number, number] = [5, 9];

function cells(rows: string[], dx: number, dy: number) {
  const out: React.ReactNode[] = [];
  rows.forEach((row, y) => {
    for (let x = 0; x < row.length; x++) {
      const c = row[x];
      if (c === ".") continue;
      out.push(<rect key={`${dx}:${dy}:${x}:${y}`} x={x + dx} y={y + dy + PAD_TOP} width={1} height={1} fill={data.palette[c as keyof typeof data.palette]} />);
    }
  });
  return out;
}

/** scale: 整数倍, 每格的像素数 (2-4 倍用于常规界面)。 */
export function Mu({ scale = 3, className }: { scale?: number; className?: string }) {
  const [beat, setBeat] = useState(0);
  // 接飞盘开始的拍号; 播完后的拍子按待命画, 下次点击覆盖它。
  const [catchStart, setCatchStart] = useState<number | null>(null);

  useEffect(() => {
    const id = window.setInterval(() => setBeat((b) => b + 1), BEAT);
    return () => window.clearInterval(id);
  }, []);

  let frame: Frame = beat % 18 === 17 ? "blink" : "idle";
  let dy = 0;
  let disc: [number, number] | null = null;
  const i = catchStart === null ? -1 : beat - catchStart;
  const catching = i >= 0 && i < CATCH.length;
  if (catching) {
    const [f, y, pos] = CATCH[i];
    frame = f;
    dy = y;
    disc = pos ?? [MOUTH[0], MOUTH[1] + y];
  }

  return (
    <div className={className} style={{ position: "relative", width: COLS * scale, height: ROWS * scale }}>
      <svg
        viewBox={`0 0 ${COLS} ${ROWS}`}
        width={COLS * scale}
        height={ROWS * scale}
        shapeRendering="crispEdges"
        aria-hidden
        style={{ display: "block", pointerEvents: "none" }}
      >
        {cells(data.frames[frame], 0, dy)}
        {disc && cells(data.props.frisbee, disc[0], disc[1])}
      </svg>
      {/* 只有角色 16×16 范围可点; 外扩画布不拦截点击 (§7.3-ter)。播放中重复点击不重来。 */}
      <div
        aria-hidden
        onClick={() => {
          if (!catching && !(catchStart !== null && catchStart > beat)) setCatchStart(beat + 1);
        }}
        style={{ position: "absolute", left: 0, top: PAD_TOP * scale, width: 16 * scale, height: 16 * scale, cursor: "pointer" }}
      />
    </div>
  );
}
