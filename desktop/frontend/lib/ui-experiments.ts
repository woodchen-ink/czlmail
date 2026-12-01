// 试验开关: 柔和进出场 (globals.css 的 html.motion-soft), 默认关, 界面上没有入口。
// 开发时对比用: URL 参数 ?motion-soft=1|0 写入 localStorage, 之后靠 localStorage 记住。

const UI_EXPERIMENTS = ["motion-soft"];

/** 首帧前执行, 赶在弹窗出现前挂上 class。不能 import 模块。 */
export const uiExperimentsBootScript = `(function(){try{
var q=new URLSearchParams(location.search),e=document.documentElement;
${JSON.stringify(UI_EXPERIMENTS)}.forEach(function(k){
var v=q.get(k);if(v==="1"||v==="0")localStorage.setItem("czlmail.exp."+k,v);
if(localStorage.getItem("czlmail.exp."+k)==="1")e.classList.add(k);});
}catch(_){}})();`;
