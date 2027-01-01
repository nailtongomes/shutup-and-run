// The parts of the monitor's page (src/monitor/page/) have no build step, so
// a name used and not imported fails only when a person clicks. This reads
// them as text: what is imported exists, and no part uses a name that
// another one exports without importing it. Seconds, in scripts/lint-config.sh.
import { readdirSync, readFileSync } from "node:fs";

const root = new URL("../../src/monitor/", import.meta.url);
const files = { "/app.js": "app.js" };
for (const dir of ["page", "ui"]) for (const name of readdirSync(new URL(dir, root))) if (name.endsWith(".js")) files[`/${dir}/${name}`] = `${dir}/${name}`;

// Comments, plain strings and what a template says around its `${}` are not code.
function code(text) {
  let out = "", i = 0;
  const open = []; // the braces open inside each `${`
  const template = () => {
    while (i < text.length && text[i] !== "`") {
      if (text[i] === "\\") i++;
      else if (text[i] === "$" && text[i + 1] === "{") { i += 2; open.push(0); out += " ("; return; }
      i++;
    }
    i++; out += " ``";
  };
  while (i < text.length) {
    const c = text[i], two = text.slice(i, i + 2);
    if (two === "//") { while (i < text.length && text[i] !== "\n") i++; }
    else if (two === "/*") i = text.indexOf("*/", i) + 2;
    else if (c === '"' || c === "'") { for (i++; text[i] !== c; i++) if (text[i] === "\\") i++; i++; out += '""'; }
    else if (c === "`") { i++; template(); }
    else if (c === "/" && /[(,=:[!&|?{};+\n]\s*$|\breturn\s*$/.test(out.slice(-12))) {
      for (i++; text[i] !== "/"; i++) { if (text[i] === "\\") i++; else if (text[i] === "[") while (text[i] !== "]") i += text[i] === "\\" ? 2 : 1; }
      i++; out += "/x/";
    }
    else if (open.length && c === "{") { open[open.length - 1]++; out += c; i++; }
    else if (open.length && c === "}") { i++; if (open[open.length - 1]-- === 0) { open.pop(); out += ") "; template(); } else out += c; }
    else { out += c; i++; }
  }
  return out;
}

const parts = {}, wrong = [];
for (const [url, file] of Object.entries(files)) {
  const text = readFileSync(new URL(file, root), "utf8"), imports = [];
  const body = text.replace(/^import (?:(\w+)|\{([^}]*)\}) from "([^"]+)";/gm, (_, one, many, from) => {
    for (const name of one ? ["default"] : many.split(",").map((n) => n.trim()).filter(Boolean)) imports.push([name, from]);
    return "";
  });
  const clean = code(body);
  const exports = new Set([...clean.matchAll(/^export (?:async )?(?:function|const|let|class) (\w+|\$)/gm)].map((m) => m[1]));
  parts[url] = { imports, clean, exports };
}
const owner = {};
for (const [url, { exports }] of Object.entries(parts)) if (url.startsWith("/page/")) for (const name of exports) {
  if (owner[name]) wrong.push(`${url} and ${owner[name]} both export ${name}`);
  owner[name] = url;
}
for (const [url, { imports, clean }] of Object.entries(parts)) {
  for (const [name, from] of imports) if (from !== "/ui/i18n.js" && !parts[from]?.exports.has(name)) wrong.push(`${url} imports ${name}, which ${from} does not export`);
  if (url.startsWith("/ui/")) continue;
  const known = new Set(imports.map(([name]) => name));
  for (const [name, from] of Object.entries(owner)) {
    if (from === url || known.has(name)) continue;
    // A name of its own (a variable, a parameter) hides the other part's.
    const own = [
      `\\b(?:const|let|function)\\s+(?:[\\w$]+\\s*(?:=[^;,\\n]*)?,\\s*)*${name}\\b(?!\\s*[.(?)[])`,
      `\\b(?:const|let)\\s*[{[][^=;]*(?<![.\\w$])${name}\\b[^=;]*[}\\]]\\s*(?:=|of\\b)`,
      `\\bfunction\\s*\\w*\\([^()]*(?<![.\\w$])${name}\\b[^()]*\\)\\s*\\{`,
      `\\([^()]*(?<![.\\w$])${name}\\b[^()]*\\)\\s*=>`,
      `(?<![.\\w$])${name}\\s*=>`,
    ];
    if (own.some((pattern) => new RegExp(pattern).test(clean))) continue;
    if (new RegExp(`(?<![.\\w$])${name}\\b(?!\\s*:)`).test(clean)) wrong.push(`${url} uses ${name}, of ${from}, and does not import it`);
  }
}
if (wrong.length) { console.error(wrong.join("\n")); process.exit(1); }
