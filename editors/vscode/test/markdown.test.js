// `yql` code blocks in Markdown: the injection grammar embeds the YQL grammar in ```yql fences
// (and only there), and the Markdown-preview highlighter turns YQL into highlight.js HTML that
// keeps every character of the source.
// Usage: node test/markdown.test.js (after `npm run compile`)

const assert = require("assert");
const fs = require("fs");
const path = require("path");
const vsctm = require("vscode-textmate");
const oniguruma = require("vscode-oniguruma");
const { highlightYql, extendMarkdownIt } = require("../out/highlight.js");

const root = path.resolve(__dirname, "..", "..", "..");
const grammars = {
  "source.yql": path.resolve(__dirname, "..", "syntaxes", "yql.tmLanguage.json"),
  "markdown.yql.codeblock": path.resolve(__dirname, "..", "syntaxes", "yql.markdown.tmLanguage.json"),
};

async function injection() {
  const wasm = fs.readFileSync(require.resolve("vscode-oniguruma/release/onig.wasm")).buffer;
  await oniguruma.loadWASM(wasm);
  const registry = new vsctm.Registry({
    onigLib: Promise.resolve({
      createOnigScanner: (patterns) => new oniguruma.OnigScanner(patterns),
      createOnigString: (s) => new oniguruma.OnigString(s),
    }),
    loadGrammar: async (scope) => (grammars[scope] ? vsctm.parseRawGrammar(fs.readFileSync(grammars[scope], "utf8"), grammars[scope]) : null),
  });
  // the injection grammar alone stands for Markdown: its fences are what is tested
  return registry.loadGrammar("markdown.yql.codeblock");
}

function scopesOfLines(grammar, text) {
  let state = vsctm.INITIAL;
  return text.split("\n").map((line) => {
    const r = grammar.tokenizeLine(line, state);
    state = r.ruleStack;
    return r.tokens.map((t) => ({ text: line.slice(t.startIndex, t.endIndex), scopes: t.scopes }));
  });
}

async function grammarTest() {
  const g = await injection();
  const md = [
    "Some text with `code`.",
    "```yql error=E0304",
    'Music.Track.where(.TrackId == 1).select(.Name)!; -- a comment',
    "```",
    "",
    "```sql",
    "SELECT 1; -- not yql",
    "```",
    "  ```YQL",
    'let x = date"2024-01-01";',
    "  ```",
  ].join("\n");
  const lines = scopesOfLines(g, md);
  const embedded = (n) => lines[n].some((t) => t.scopes.includes("meta.embedded.block.yql"));
  assert.ok(!embedded(0), "plain text is not YQL");
  assert.ok(lines[1].some((t) => t.text === "yql" && t.scopes.includes("fenced_code.block.language.markdown")), "the fence names the language");
  assert.ok(embedded(2), "the block is YQL");
  const comment = lines[2].find((t) => t.text.includes("a comment"));
  assert.ok(comment && comment.scopes.some((s) => s.startsWith("comment.")), "YQL comments are scoped by the YQL grammar");
  assert.ok(!embedded(3) && !embedded(6), "the fence closes, and a sql block is not YQL");
  assert.ok(embedded(9), "an indented fence, in any letter case, is YQL too");
  const date = lines[9].find((t) => t.text.includes("2024-01-01"));
  assert.ok(date && date.scopes.some((s) => s.startsWith("string.")), "typed literals are strings");
}

function unhtml(s) {
  return s.replace(/<[^>]*>/g, "").replace(/&lt;/g, "<").replace(/&gt;/g, ">").replace(/&quot;/g, '"').replace(/&amp;/g, "&");
}

function highlighterTest() {
  const h = highlightYql('#Music = sqlite("x.db");\nfn f(n: i64) = Music.Track.where(.TrackId < n && !.Composer.is_some()).all_cols()!; -- <b>\n');
  assert.ok(h.includes('<span class="hljs-meta">#Music</span>'), h);
  assert.ok(h.includes('<span class="hljs-keyword">fn</span>'), h);
  assert.ok(h.includes('<span class="hljs-type">i64</span>'), h);
  assert.ok(h.includes('<span class="hljs-string">&quot;x.db&quot;</span>'), h);
  assert.ok(h.includes('<span class="hljs-title function_">where</span>'), h);
  assert.ok(h.includes('<span class="hljs-attr">TrackId</span>'), h);
  assert.ok(h.includes('<span class="hljs-built_in">all_cols</span>'), h);
  assert.ok(h.includes('<span class="hljs-keyword">!</span>;'), "the fire `!` is a keyword");
  assert.ok(h.includes("&amp;&amp; !"), "a logical `!` is not");
  assert.ok(h.includes('<span class="hljs-comment">-- &lt;b&gt;</span>'), "text is escaped");
  assert.ok(highlightYql('x == date"2024-01-01" ?? 18i32').includes('<span class="hljs-string">date&quot;2024-01-01&quot;</span>'));
  assert.ok(highlightYql("0.99d").includes('<span class="hljs-number">0.99d</span>'));
  assert.ok(highlightYql("/* a /* nested */ b */ x").startsWith('<span class="hljs-comment">/* a /* nested */ b */</span>'));
  // every character of every YQL block of the book comes back
  const book = fs.readFileSync(path.join(root, "docs", "BOOK.md"), "utf8");
  const blocks = [...book.matchAll(/```yql[^\n]*\n([\s\S]*?)```/g)].map((m) => m[1]);
  assert.ok(blocks.length > 100, `only ${blocks.length} blocks`);
  for (const b of blocks) {
    assert.strictEqual(unhtml(highlightYql(b)), b);
  }
  // the markdown-it plugin: yql blocks are highlighted, others go to the preview's highlighter
  const md = { options: { highlight: (code, lang) => `other:${lang}` } };
  extendMarkdownIt(md);
  assert.ok(md.options.highlight("x!;", "yql", "error=E0304").startsWith('<pre class="hljs"><code><div>'));
  assert.strictEqual(md.options.highlight("SELECT 1", "sql", ""), "other:sql");
}

(async () => {
  await grammarTest();
  highlighterTest();
  console.log("markdown: ok");
})().catch((e) => {
  console.error(e);
  process.exit(1);
});
