/** 跟手动画共用的曲线与时长: 开头快、收尾慢, 接近 iOS 导航栈与底部弹层。 */
export const MOVE_MS = 320;
export const MOVE_EASE = "cubic-bezier(0.2, 0.8, 0.2, 1)";

export function reducedMotion(): boolean {
  return window.matchMedia("(prefers-reduced-motion: reduce)").matches;
}

/** 松手后剩下的路程用多久: 按松手时的速度走完, 甩得快就短, 不低于 120ms 也不超过 MOVE_MS。 */
export function settleMs(distance: number, velocity: number): number {
  return Math.round(Math.min(MOVE_MS, Math.max(120, Math.abs(distance) / Math.max(0.6, Math.abs(velocity)))));
}

/** 最近约 80ms 的速度 (px/ms): 用整段手势的平均值时, 先慢拖再快甩会判成没甩。 */
export class Velocity {
  private points: { at: number; t: number }[] = [];
  reset() {
    this.points = [];
  }
  add(at: number, t: number) {
    this.points.push({ at, t });
    while (this.points.length > 2 && t - this.points[0].t > 80) this.points.shift();
  }
  get value(): number {
    const first = this.points[0];
    const last = this.points[this.points.length - 1];
    return first && last && last.t > first.t ? (last.at - first.at) / (last.t - first.t) : 0;
  }
}
