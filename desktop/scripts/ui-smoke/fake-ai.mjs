// 假的 OpenAI Responses API (POST /v1/responses, 流式), 只给冒烟测试用。
// 翻译 (输入里有编号片段的 JSON 对象) 按原编号回 "[EN] 原文"; 其它任务回一句固定的总结。

import http from "node:http";

export const TRANSLATED_PREFIX = "[EN] ";
export const SUMMARY = "Smoke summary: the email asks for nothing.";

function reply(input) {
  // 输入里第一个形如 {"1":"…"} 的 JSON 对象是要翻译的片段。
  const start = input.indexOf('{"');
  if (start >= 0) {
    for (let end = input.lastIndexOf("}"); end > start; end = input.lastIndexOf("}", end - 1)) {
      try {
        const segs = JSON.parse(input.slice(start, end + 1));
        if (segs && typeof segs === "object" && Object.keys(segs).every((k) => /^\d+$/.test(k))) {
          const out = Object.fromEntries(Object.entries(segs).map(([k, v]) => [k, TRANSLATED_PREFIX + v]));
          return JSON.stringify(out);
        }
      } catch {}
    }
  }
  return SUMMARY;
}

export function startFakeAI() {
  const requests = [];
  const server = http.createServer((req, res) => {
    let body = "";
    req.on("data", (d) => (body += d));
    req.on("end", () => {
      if (req.method !== "POST" || !req.url.endsWith("/responses")) {
        res.writeHead(404).end();
        return;
      }
      let payload = {};
      try {
        payload = JSON.parse(body);
      } catch {}
      requests.push({ auth: req.headers.authorization, model: payload.model, reasoning: payload.reasoning });
      const text = reply(String(payload.input || ""));
      res.writeHead(200, { "content-type": "text/event-stream", "cache-control": "no-cache" });
      // 分几段推, 让界面走边收边显示的路径。
      const parts = text.match(/[\s\S]{1,12}/g) || [];
      for (const delta of parts) {
        res.write(`event: response.output_text.delta\ndata: ${JSON.stringify({ type: "response.output_text.delta", delta })}\n\n`);
      }
      res.write(`event: response.completed\ndata: ${JSON.stringify({ type: "response.completed" })}\n\n`);
      res.end();
    });
  });
  return new Promise((resolve) => {
    server.listen(0, "127.0.0.1", () => {
      resolve({ url: `http://127.0.0.1:${server.address().port}`, requests, close: () => server.close() });
    });
  });
}
