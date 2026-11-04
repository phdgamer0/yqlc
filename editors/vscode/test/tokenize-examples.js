// Tokenizes every .yql file in ../../examples and ../../docs (or the files given as arguments)
// with the real VS Code TextMate engine and fails if:
//   - the grammar does not load, or a regex does not compile;
//   - a file ends inside a multi-line construct (an unclosed comment, string or region);
//   - a token gets an `invalid.*` scope;
//   - a line has text that no rule scoped (other than whitespace and plain identifiers).
// Usage: node test/tokenize-examples.js [--dump] [file.yql ...]

const fs = require("fs");
const path = require("path");
const vsctm = require("vscode-textmate");
const oniguruma = require("vscode-oniguruma");

const root = path.resolve(__dirname, "..", "..", "..");
const grammarPath = path.resolve(__dirname, "..", "syntaxes", "yql.tmLanguage.json");

async function loadGrammar() {
  const wasm = fs.readFileSync(require.resolve("vscode-oniguruma/release/onig.wasm")).buffer;
  await oniguruma.loadWASM(wasm);
  const registry = new vsctm.Registry({
    onigLib: Promise.resolve({
      createOnigScanner: (patterns) => new oniguruma.OnigScanner(patterns),
      createOnigString: (s) => new oniguruma.OnigString(s),
    }),
    loadGrammar: async (scopeName) => {
      if (scopeName !== "source.yql") return null;
      const text = fs.readFileSync(grammarPath, "utf8");
      return vsctm.parseRawGrammar(text, grammarPath);
    },
  });
  return registry.loadGrammar("source.yql");
}

// Compiles every regex in the grammar on its own, so a broken one is reported by name.
function checkRegexes(node, where, errors) {
  if (Array.isArray(node)) {
    node.forEach((n, i) => checkRegexes(n, `${where}[${i}]`, errors));
    return;
  }
  if (!node || typeof node !== "object") return;
  for (const [key, value] of Object.entries(node)) {
    if (["match", "begin", "end", "while"].includes(key) && typeof value === "string") {
      // `end` may contain back-references to `begin`; none do in this grammar.
      try {
        new oniguruma.OnigScanner([value]).dispose?.();
      } catch (e) {
        errors.push(`${where}.${key}: ${e.message} in /${value}/`);
      }
    } else {
      checkRegexes(value, `${where}.${key}`, errors);
    }
  }
}

function listFiles(args) {
  if (args.length) return args.map((a) => path.resolve(a));
  const out = [];
  for (const dir of ["examples", "docs"]) {
    const full = path.join(root, dir);
    if (!fs.existsSync(full)) continue;
    for (const f of fs.readdirSync(full).sort()) {
      if (f.endsWith(".yql")) out.push(path.join(full, f));
    }
  }
  return out;
}

async function main() {
  const argv = process.argv.slice(2);
  const dump = argv.includes("--dump");
  const files = listFiles(argv.filter((a) => a !== "--dump"));
  const grammar = await loadGrammar();
  if (!grammar) throw new Error("grammar did not load");

  const errors = [];
  checkRegexes(JSON.parse(fs.readFileSync(grammarPath, "utf8")), "grammar", errors);

  let lines = 0;
  for (const file of files) {
    const rel = path.relative(root, file);
    const text = fs.readFileSync(file, "utf8").split(/\r?\n/);
    let state = vsctm.INITIAL;
    text.forEach((line, i) => {
      const r = grammar.tokenizeLine(line, state);
      lines++;
      for (const t of r.tokens) {
        const s = line.slice(t.startIndex, t.endIndex);
        const scopes = t.scopes.slice(1);
        if (dump) console.log(`${rel}:${i + 1}\t${JSON.stringify(s)}\t${scopes.join(" ")}`);
        if (scopes.some((sc) => sc.startsWith("invalid"))) {
          errors.push(`${rel}:${i + 1}:${t.startIndex + 1}: invalid token ${JSON.stringify(s)} (${scopes.join(" ")})`);
        }
        if (scopes.length === 0 && !/^\s*$/.test(s) && !/^[\sA-Za-z_0-9]*$/.test(s)) {
          errors.push(`${rel}:${i + 1}:${t.startIndex + 1}: unscoped text ${JSON.stringify(s)}`);
        }
      }
      state = r.ruleStack;
    });
    if (state.depth > 1) {
      errors.push(`${rel}: file ends inside an open region (rule stack depth ${state.depth})`);
    }
  }

  if (errors.length) {
    console.error(errors.join("\n"));
    console.error(`\n${errors.length} problem(s) in ${files.length} file(s)`);
    process.exit(1);
  }
  console.log(`ok: ${files.length} file(s), ${lines} line(s) tokenized without problems`);
}

main().catch((e) => {
  console.error(e);
  process.exit(1);
});
