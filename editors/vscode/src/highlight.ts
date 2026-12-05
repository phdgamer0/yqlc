// Highlights YQL as HTML for the Markdown preview, which renders code with markdown-it and
// highlight.js rather than with TextMate grammars. The classes are highlight.js's, so the
// preview's theme colors them like any other language.

const KEYWORDS = new Set([
  "fn", "let", "alias", "rec", "use", "if", "else", "match", "tx", "create", "table", "as", "and", "or", "not",
  "type", "view", "temp", "trigger", "enum",
]);
const LITERALS = new Set(["true", "false", "null"]);
const TYPES = new Set(["i32", "i64", "f64", "bool", "String", "Decimal", "Date", "Time", "DateTime", "DateTimeTz", "Bytes", "Uuid", "Json", "Query"]);
const MARKERS = new Set(["all_rows", "all_cols"]);
const PREFIXES = new Set(["date", "time", "datetime", "uuid", "b"]);

function escapeHtml(s: string): string {
  return s.replace(/&/g, "&amp;").replace(/</g, "&lt;").replace(/>/g, "&gt;").replace(/"/g, "&quot;");
}

function span(cls: string, text: string): string {
  return `<span class="${cls}">${escapeHtml(text)}</span>`;
}

const isIdentStart = (c: string) => /[\p{L}_]/u.test(c);
const isIdent = (c: string) => /[\p{L}\p{N}_]/u.test(c);

/** The end of a string literal that starts at `i` (its quote), past escapes. */
function stringEnd(src: string, i: number): number {
  const quote = src[i];
  let j = i + 1;
  while (j < src.length && src[j] !== quote && src[j] !== "\n") {
    j += src[j] === "\\" ? 2 : 1;
  }
  return Math.min(j + 1, src.length);
}

/** The end of a block comment that starts at `i`; block comments nest. */
function blockCommentEnd(src: string, i: number): number {
  let depth = 0;
  let j = i;
  while (j < src.length) {
    if (src.startsWith("/*", j)) {
      depth++;
      j += 2;
    } else if (src.startsWith("*/", j)) {
      depth--;
      j += 2;
      if (depth === 0) {
        return j;
      }
    } else {
      j++;
    }
  }
  return src.length;
}

/** YQL source as HTML with highlight.js classes. Text outside tokens is only escaped. */
export function highlightYql(src: string): string {
  let out = "";
  let i = 0;
  // the last token that was not whitespace, for `.name` and `!`
  let prev = "";
  while (i < src.length) {
    const c = src[i];
    const rest = src.slice(i);
    let j: number;
    if (rest.startsWith("--")) {
      j = src.indexOf("\n", i);
      j = j < 0 ? src.length : j;
      out += span("hljs-comment", src.slice(i, j));
    } else if (rest.startsWith("/*")) {
      j = blockCommentEnd(src, i);
      out += span("hljs-comment", src.slice(i, j));
    } else if (c === '"' || c === "'") {
      j = stringEnd(src, i);
      out += span("hljs-string", src.slice(i, j));
    } else if (/[0-9]/.test(c) && !isIdent(prev.slice(-1))) {
      const m = /^[0-9][0-9_]*(\.[0-9][0-9_]*)?(i32|i64|f64|d)?/.exec(rest);
      j = i + (m ? m[0].length : 1);
      out += span("hljs-number", src.slice(i, j));
    } else if (isIdentStart(c)) {
      j = i + 1;
      while (j < src.length && isIdent(src[j])) {
        j++;
      }
      const word = src.slice(i, j);
      const afterDot = prev === ".";
      if (PREFIXES.has(word) && (src[j] === '"' || src[j] === "'") && !afterDot) {
        // a typed literal: date"2024-01-01", b"…"
        j = stringEnd(src, j);
        out += span("hljs-string", src.slice(i, j));
      } else if (afterDot && MARKERS.has(word)) {
        out += span("hljs-built_in", word);
      } else if (afterDot && /^\s*\(/.test(src.slice(j))) {
        out += span("hljs-title function_", word);
      } else if (afterDot) {
        // a column or a table
        out += span("hljs-attr", word);
      } else if (KEYWORDS.has(word)) {
        out += span("hljs-keyword", word);
      } else if (LITERALS.has(word)) {
        out += span("hljs-literal", word);
      } else if (TYPES.has(word)) {
        out += span("hljs-type", word);
      } else if (/^\s*\(/.test(src.slice(j))) {
        out += span("hljs-title function_", word);
      } else {
        out += escapeHtml(word);
      }
    } else if ((c === "#" || c === "@") && i + 1 < src.length && isIdentStart(src[i + 1])) {
      // `#Music`, `#allow`, `@pk`
      j = i + 1;
      while (j < src.length && isIdent(src[j])) {
        j++;
      }
      out += span("hljs-meta", src.slice(i, j));
    } else if (c === "!" && /^!\s*(;|\}|\)|$|--)/.test(rest) && prev !== "" && prev !== "(" && prev !== ",") {
      // the `!` that fires a statement (not a logical not)
      j = i + 1;
      out += span("hljs-keyword", "!");
    } else {
      j = i + 1;
      out += escapeHtml(c);
    }
    const tok = src.slice(i, j);
    if (tok.trim() !== "") {
      prev = tok.trim();
    }
    i = j;
  }
  return out;
}

/** A markdown-it plugin: `yql` fenced code blocks (also `yql error=…`) are highlighted. */
// eslint-disable-next-line @typescript-eslint/no-explicit-any
export function extendMarkdownIt(md: any): any {
  const original = md.options.highlight;
  md.options.highlight = (code: string, lang: string, attrs: string): string => {
    if (/^yql$/i.test((lang ?? "").trim())) {
      return `<pre class="hljs"><code><div>${highlightYql(code)}</div></code></pre>`;
    }
    return original ? original(code, lang, attrs) : "";
  };
  return md;
}
