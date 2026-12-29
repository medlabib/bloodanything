// Legacy TypeScript Markdown parser with Fs & Clock effects (Phase 2 demo for blood-anything).
import fs from "node:fs";

export function renderMarkdown(markdown: string, configPath: string): string {
  const cfgRaw = fs.readFileSync(configPath, "utf8");
  const cfg = JSON.parse(cfgRaw) as { wrap?: boolean; prefix?: string };
  const ts = Date.now();
  const lines = markdown.split("\n");
  const parts: string[] = [];

  for (const rawLine of lines) {
    const line = rawLine.trim();
    if (!line) continue;
    if (line.startsWith("# ")) {
      parts.push(`<h1>${escapeHtml(line.slice(2).trim())}</h1>`);
    } else if (line.startsWith("## ")) {
      parts.push(`<h2>${escapeHtml(line.slice(3).trim())}</h2>`);
    } else {
      parts.push(`<p>${escapeHtml(line)}</p>`);
    }
  }

  const body = parts.join("");
  const prefix = cfg.prefix ? `${cfg.prefix}:` : "";
  if (cfg.wrap) {
    return `<article data-ts="${ts > 0 ? "set" : "zero"}">${prefix}${body}</article>`;
  }
  return `${prefix}${body}`;
}

function escapeHtml(s: string): string {
  return s
    .replaceAll("&", "&amp;")
    .replaceAll("<", "&lt;")
    .replaceAll(">", "&gt;");
}
