// Builds mcpu.pages.dev into site-pub/ at the repo root.
// The site is plain static files today, so the build copies site/ minus its scripts.
import Fs from "node:fs";
import Path from "node:path";

const SITE = import.meta.dirname;
const OUT = Path.join(SITE, "..", "site-pub");
const SKIP = new Set(["build.mjs", "publish.mjs"]);

Fs.rmSync(OUT, { recursive: true, force: true });
Fs.cpSync(SITE, OUT, { recursive: true, filter: src => !SKIP.has(Path.relative(SITE, src)) });
console.log(`site: built ${Path.relative(process.cwd(), OUT) || OUT}`);
