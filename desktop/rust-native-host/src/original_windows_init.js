/* Candidate WebView2 direct original Wails projection; original Next stays unchanged. */
(function () {
  "use strict";
  if (window.top !== window || location.origin !== "https://czl-original.localhost") return;
  var native = window.chrome && window.chrome.webview;
  if (!native || typeof native.postMessage !== "function" || window.go || window.runtime) return;
  var nonce = "__CZL_ORIGINAL_LEASE__";
  var live = true;
  var next = 0;
  var pending = new Map();
  var events = new Map();
  var poll = false;
  function call(method,args) {
    if (!live || next >= 9007199254740991 || pending.size >= 32) return Promise.reject("native document unavailable");
    return new Promise(function (resolve,reject) {
      var id = String(++next);
      var packet = { czlOriginal: true, nonce: nonce, id: id, method: method, args: JSON.stringify(args) };
      var timeout = setTimeout(function () {
        pending.delete(id);
        reject("native response unavailable; do not repeat a write");
      }, 600000);
      pending.set(id,{resolve:resolve,reject:reject,packet:packet,tries:0,timeout:timeout});
      try { native.postMessage(packet); }
      catch (_) { clearTimeout(timeout); pending.delete(id); reject("native bridge unavailable"); }
    });
  }
  function reply(event) {
    var msg=event.data;
    if (!live || !msg || msg.czlOriginal !== true || typeof msg.id !== "string") return;
    var item=pending.get(msg.id);
    if (!item) return;
    if (msg.loading === true && item.tries++ < 100) {
      setTimeout(function () { if (live && pending.has(msg.id)) native.postMessage(item.packet); },100);
      return;
    }
    clearTimeout(item.timeout);
    pending.delete(msg.id);
    if (msg.loading === true) item.reject("original WebView2 did not finish loading");
    else if (typeof msg.error === "string") item.reject(msg.error);
    else item.resolve(msg.result);
  }
  native.addEventListener("message",reply);
  var app = new Proxy(Object.create(null), {
    get:function(_,name) {
      if (typeof name !== "string" || name === "then" || name.startsWith("__")) return undefined;
      return function () { return call(name,Array.prototype.slice.call(arguments)); };
    }
  });
  function register(name,fn,left) {
    if (typeof name !== "string" || typeof fn !== "function") return function () {};
    var item={fn:fn,left:left};
    if (!events.has(name)) events.set(name,new Set());
    events.get(name).add(item);
    return function () { if (events.has(name)) events.get(name).delete(item); };
  }
  Object.defineProperty(window,"go",{value:Object.freeze({main:Object.freeze({App:app})})});
  Object.defineProperty(window,"runtime",{value:Object.freeze({
    EventsOnMultiple:register,
    EventsOn:function(name,fn){return register(name,fn,-1);},
    EventsOnce:function(name,fn){return register(name,fn,1);},
    EventsOff:function(){Array.prototype.forEach.call(arguments,function(name){events.delete(name);});},
    EventsOffAll:function(){events.clear();},
    Environment:function(){return call("Environment",[]);},
    OnFileDrop:function(){},OnFileDropOff:function(){}
  })});
  var timer=setInterval(function(){
    if (!live || !events.size || poll) return;
    poll=true;
    call("__original_events",[]).then(function(rows){
      if (!live || !Array.isArray(rows)) return;
      rows.forEach(function(row){
        if (!row || !Array.isArray(row.args) || !events.has(row.name)) return;
        var selected=events.get(row.name);
        Array.from(selected).forEach(function(item){
          if (!item.left) return;
          if (item.left>0 && --item.left===0) selected.delete(item);
          try { item.fn.apply(null,row.args); } catch (_) {}
        });
      });
    },function(){}).finally(function(){poll=false;});
  },250);
  addEventListener("pagehide",function(){
    live=false;nonce="";clearInterval(timer);events.clear();
    native.removeEventListener("message",reply);
    pending.forEach(function(item){clearTimeout(item.timeout);item.reject("native document retired; do not repeat a write");});
    pending.clear();
  },{once:true});
})();

