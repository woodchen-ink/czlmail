/**
 * 触感反馈, 只用在手势「到位」的那一下: 长按进多选、横滑与下拉过了松手即生效的位置。
 * 由原生壳的插件方法 haptic 执行 (iOS UIImpactFeedbackGenerator, Android performHapticFeedback);
 * 浏览器、桌面与没有这个方法的旧壳静默跳过。
 */
export function haptic(kind: "light" | "medium" = "light") {
  const cap = (window as unknown as { Capacitor?: { nativePromise?: (plugin: string, method: string, options: object) => Promise<unknown> } }).Capacitor;
  cap?.nativePromise?.("CzlCore", "haptic", { kind }).catch(() => {});
}
