import { installOfflineStartupBindings } from "./bridge/startup.mjs";

// This installed runtime belongs only to the compiled synthetic asset window.
const core = window.__TAURI__?.core;
if (typeof core?.invoke === "function") {
  installOfflineStartupBindings(window, (command, input) => core.invoke(command, input), () => () => {});
}
await import("./mail.js");
