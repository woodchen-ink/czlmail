import type { ReactNode } from "react";
import "./offline.css";

// This layout is exported separately as an app root. No production providers.
export default function OfflineRoot({ children }: { children: ReactNode }) {
  return (
    <html lang="zh-CN" className="h-full">
      <body className="h-full">{children}</body>
    </html>
  );
}
