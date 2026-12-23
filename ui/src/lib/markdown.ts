import DOMPurify from "dompurify";
import { marked } from "marked";

const ALLOWED_TAGS = [
  "p",
  "br",
  "strong",
  "b",
  "em",
  "i",
  "del",
  "s",
  "code",
  "pre",
  "ul",
  "ol",
  "li",
  "blockquote",
  "h1",
  "h2",
  "h3",
  "h4",
  "h5",
  "h6",
  "hr",
  "table",
  "thead",
  "tbody",
  "tr",
  "th",
  "td",
  "a",
  "span",
];

const ALLOWED_ATTR = ["href", "title", "target", "rel", "class"];

// Only permit standard web/mail schemes; block javascript:, data:, vbscript:, file:, tauri:, ipc:
const SAFE_URI_RE = /^(?:https?|mailto):/i;

let hookInstalled = false;

function ensurePurifyHook(): void {
  if (hookInstalled || typeof DOMPurify.addHook !== "function") return;
  DOMPurify.addHook("afterSanitizeAttributes", (node) => {
    if (node.tagName === "A") {
      const href = node.getAttribute("href") ?? "";
      if (!SAFE_URI_RE.test(href.trim())) {
        node.removeAttribute("href");
      } else {
        node.setAttribute("target", "_blank");
        node.setAttribute("rel", "noopener noreferrer");
      }
    }
  });
  hookInstalled = true;
}

function escapeHtml(raw: string): string {
  return raw
    .replace(/&/g, "&amp;")
    .replace(/</g, "&lt;")
    .replace(/>/g, "&gt;")
    .replace(/"/g, "&quot;")
    .replace(/'/g, "&#39;");
}

/**
 * Safely renders untrusted Markdown (e.g. LLM output referencing remote server logs) into
 * sanitized HTML. Raw HTML tags are first escaped so diagnostic tokens like `<none>` remain
 * readable as text, then DOMPurify enforces a strict tag/attribute/URI allowlist.
 */
export function renderSafeMarkdown(md: string): string {
  ensurePurifyHook();
  const safeInput = md.replace(/<\/?[a-zA-Z][^>]*>/g, (m) => escapeHtml(m));
  const rawHtml = marked.parse(safeInput, {
    async: false,
    breaks: true,
    gfm: true,
  }) as string;
  return DOMPurify.sanitize(rawHtml, {
    ALLOWED_TAGS,
    ALLOWED_ATTR,
    ALLOWED_URI_REGEXP: SAFE_URI_RE,
    ALLOW_DATA_ATTR: false,
    ALLOW_UNKNOWN_PROTOCOLS: false,
  });
}
