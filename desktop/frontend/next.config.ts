import type { NextConfig } from "next";

const nextConfig: NextConfig = {
  // 桌面壳把前端当静态资源嵌进二进制 (tauri.conf.json 的 frontendDist), 运行时没有 Node, 必须走静态导出。
  output: "export",
  trailingSlash: true,

  // 静态导出下没有服务端, next/image 的优化管线不可用。
  images: { unoptimized: true },
};

export default nextConfig;
