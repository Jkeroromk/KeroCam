// Usage: node scripts/bump-version.mjs <next | 2.5 | 2.5.0>
// Writes the new version into package.json, tauri.conf.json, Cargo.toml and
// Cargo.lock, and prints it (X.Y.Z). "next" turns 2.4.0 into 2.5.0.
import { readFileSync, writeFileSync } from "node:fs";

const arg = (process.argv[2] || "next").trim().replace(/^v/, "");
const pkgPath = "package.json";
const current = JSON.parse(readFileSync(pkgPath, "utf8")).version;

let next;
if (arg === "next") {
  const [major, minor] = current.split(".").map(Number);
  next = `${major}.${minor + 1}.0`;
} else if (/^\d+\.\d+(\.\d+)?$/.test(arg)) {
  next = arg.split(".").length === 2 ? `${arg}.0` : arg;
} else {
  console.error(`版本号格式：2.5 或 2.5.0（收到 "${arg}"）`);
  process.exit(1);
}

function edit(path, re, replacement) {
  const text = readFileSync(path, "utf8");
  if (!re.test(text)) throw new Error(`version not found in ${path}`);
  writeFileSync(path, text.replace(re, replacement));
}

edit(pkgPath, /"version":\s*"[^"]+"/, `"version": "${next}"`);
edit("src-tauri/tauri.conf.json", /"version":\s*"[^"]+"/, `"version": "${next}"`);
edit("src-tauri/Cargo.toml", /^version\s*=\s*"[^"]+"/m, `version = "${next}"`);
edit("src-tauri/Cargo.lock", /(name = "kerocam"\r?\nversion = )"[^"]+"/, `$1"${next}"`);

console.log(next);
