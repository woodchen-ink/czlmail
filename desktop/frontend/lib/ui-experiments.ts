// 柔和进出场 (globals.css 的 html.motion-soft): 默认开, 界面上没有入口。
// 开发时对比用: URL 参数 ?motion-soft=0|1 写入 localStorage, 之后靠 localStorage 记住; 没记过就是开。

/** 首帧前执行, 赶在弹窗出现前挂上 class。不能 import 模块。 */
export const uiExperimentsBootScript = `(function(){var e=document.documentElement;try{
var q=new URLSearchParams(location.search),k="czlmail.exp.motion-soft";
var v=q.get("motion-soft");if(v==="1"||v==="0")localStorage.setItem(k,v);
if(localStorage.getItem(k)!=="0")e.classList.add("motion-soft");
}catch(_){e.classList.add("motion-soft")}})();`;
