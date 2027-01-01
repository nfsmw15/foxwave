// Writes latest.json, which the client reads to find new versions, and prints
// the release notes. Every package must already be signed (<file>.sig).
//
//   node scripts/update-manifest.mjs <version> <folder with the packages> [base URL]
import { readFileSync, readdirSync, writeFileSync } from "node:fs";
import { join } from "node:path";

const [version, dir, base = `https://github.com/nfsmw15/foxwave/releases/download/v${version}`] = process.argv.slice(2);
if (!version || !dir) throw new Error("usage: update-manifest.mjs <version> <folder> [base URL]");

const changelog = readFileSync(new URL("../CHANGELOG.md", import.meta.url), "utf8");
const section = changelog.split(/^## /m).find((s) => s.split(/\s/, 1)[0] === version);
if (!section) throw new Error(`CHANGELOG.md has no section for ${version}`);
if (/noch nicht veröffentlicht/.test(section.split("\n", 1)[0])) throw new Error(`CHANGELOG.md: ${version} still has no date`);
const notes = section.slice(section.indexOf("\n") + 1).split(/^---$|^# /m)[0].trim();

const files = readdirSync(dir);
const entry = (suffix) => {
  const found = files.filter((f) => f.endsWith(suffix));
  if (found.length !== 1) throw new Error(`expected one *${suffix}, found ${found.length}`);
  return {
    url: `${base}/${encodeURIComponent(found[0])}`,
    signature: readFileSync(join(dir, `${found[0]}.sig`), "utf8").trim(),
  };
};
writeFileSync(
  join(dir, "latest.json"),
  JSON.stringify(
    {
      version,
      // Shown as plain text in the client.
      notes: notes.replace(/\*\*|`/g, "").replace(/\[([^\]]+)\]\([^)]+\)/g, "$1"),
      pub_date: new Date().toISOString(),
      platforms: { "linux-x86_64-deb": entry("_amd64.deb"), "windows-x86_64-nsis": entry("-setup.exe") },
    },
    null,
    2,
  ) + "\n",
);
console.log(notes);
