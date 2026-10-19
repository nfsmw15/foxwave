// Collects the licenses of everything shipped with the client (Rust crates
// via cargo-about, npm runtime packages from node_modules) into
// apps/client/public/third-party-licenses.json, which the "Hilfe" menu shows,
// and copies the project's own LICENSE next to it.
import { execFileSync } from "node:child_process";
import { copyFileSync, existsSync, mkdirSync, readdirSync, readFileSync, writeFileSync } from "node:fs";
import { dirname, join } from "node:path";
import { fileURLToPath } from "node:url";

const root = join(dirname(fileURLToPath(import.meta.url)), "..");
const client = join(root, "apps/client");
const out = join(client, "public");
mkdirSync(out, { recursive: true });

/** license id -> { id, name, text, packages: Set<"name version"> } keyed by id + text */
const groups = new Map();
function add(id, name, text, pkg) {
  const key = `${id}\n${text}`;
  if (!groups.has(key)) groups.set(key, { id, name, text, packages: new Set() });
  groups.get(key).packages.add(pkg);
}

// Rust: the client crate and everything it links.
const about = JSON.parse(
  execFileSync("cargo", ["about", "generate", "--format", "json", "-m", join(client, "src-tauri/Cargo.toml")], {
    cwd: root,
    maxBuffer: 256 * 1024 * 1024,
    stdio: ["ignore", "pipe", "inherit"],
  }),
);
for (const lic of about.licenses) {
  for (const used of lic.used_by) {
    const c = used.crate;
    if (c.name.startsWith("voicechat")) continue;
    add(lic.id, lic.name, lic.text, `${c.name} ${c.version}`);
  }
}

// npm: runtime dependencies bundled into the web UI.
const npmList = execFileSync("npm", ["ls", "--omit=dev", "--all", "--parseable"], { cwd: client })
  .toString()
  .split("\n")
  .filter((p) => p.includes("node_modules"));
for (const dir of new Set(npmList)) {
  const pkg = JSON.parse(readFileSync(join(dir, "package.json"), "utf8"));
  const file = readdirSync(dir).find((f) => /^(licen[cs]e|copying)/i.test(f));
  const text = file ? readFileSync(join(dir, file), "utf8") : `${pkg.license} (kein Lizenztext im Paket)`;
  add(pkg.license, pkg.license, text, `${pkg.name} ${pkg.version} (npm)`);
}

const licenses = [...groups.values()]
  .map((g) => ({ id: g.id, name: g.name, text: g.text, packages: [...g.packages].sort() }))
  .sort((a, b) => a.id.localeCompare(b.id) || b.packages.length - a.packages.length);
writeFileSync(join(out, "third-party-licenses.json"), JSON.stringify(licenses));

// Plain-text version for people reading the repository or a server install.
const plain = licenses
  .map((l) => `${"=".repeat(78)}\n${l.name}\nVerwendet von: ${l.packages.join(", ")}\n${"-".repeat(78)}\n${l.text.trim()}\n`)
  .join("\n");
writeFileSync(join(root, "THIRD-PARTY-LICENSES.txt"), `Lizenzen der verwendeten Bibliotheken (VoiceChat-Client)\n\n${plain}`);

if (existsSync(join(root, "LICENSE"))) copyFileSync(join(root, "LICENSE"), join(out, "LICENSE.txt"));
const count = licenses.reduce((n, l) => n + l.packages.length, 0);
console.log(`${count} Pakete, ${licenses.length} Lizenztexte -> public/third-party-licenses.json`);
