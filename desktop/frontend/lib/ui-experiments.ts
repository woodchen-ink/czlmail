// 试验开关 (exp/warm-ui 分支, 不合并 main): 暖灰色板与柔和进出场, 供同一页面来回对比。
// URL 参数 ?theme-warm=1|0、?motion-soft=1|0 优先并写入 localStorage; 之后靠 localStorage 记住。
// 开关以 <html> 上的 class 生效 (globals.css 的 html.theme-warm / html.motion-soft)。

export const UI_EXPERIMENTS = [
  { key: "theme-warm", label: "暖灰" },
  { key: "motion-soft", label: "柔和动效" },
] as const;

export type UiExperiment = (typeof UI_EXPERIMENTS)[number]["key"];

const storageKey = (k: UiExperiment) => `czlmail.exp.${k}`;

export function isExperimentOn(k: UiExperiment): boolean {
  return document.documentElement.classList.contains(k);
}

export function setExperiment(k: UiExperiment, on: boolean) {
  document.documentElement.classList.toggle(k, on);
  try {
    localStorage.setItem(storageKey(k), on ? "1" : "0");
  } catch {}
}

/** 首帧前执行, 避免先画冷灰再跳暖灰。不能 import 模块。 */
export const uiExperimentsBootScript = `(function(){try{
var q=new URLSearchParams(location.search),e=document.documentElement;
${JSON.stringify(UI_EXPERIMENTS.map((x) => x.key))}.forEach(function(k){
var v=q.get(k);if(v==="1"||v==="0")localStorage.setItem("czlmail.exp."+k,v);
if(localStorage.getItem("czlmail.exp."+k)==="1")e.classList.add(k);});
}catch(_){}})();`;
