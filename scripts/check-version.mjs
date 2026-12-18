// Checks that every place Pulpo's version lives says the same (and, with an argument, that
// it is the version being released). Usage: node scripts/check-version.mjs [X.Y.Z]
import { readFileSync } from "node:fs";

const read = (path) => readFileSync(new URL(`../${path}`, import.meta.url), "utf8");
const cargo = /\[workspace\.package\][^[]*?\nversion\s*=\s*"([^"]+)"/.exec(read("Cargo.toml"))?.[1];
const found = {
  "Cargo.toml": cargo,
  "apps/desktop/src-tauri/tauri.conf.json": JSON.parse(read("apps/desktop/src-tauri/tauri.conf.json")).version,
  "apps/desktop/package.json": JSON.parse(read("apps/desktop/package.json")).version,
};
const wanted = process.argv[2] ?? cargo;
const wrong = Object.entries(found).filter(([, v]) => v !== wanted);
if (wrong.length) {
  for (const [file, v] of wrong) console.error(`${file} says ${v ?? "nothing"}, expected ${wanted}`);
  process.exit(1);
}
console.log(`version ${wanted} everywhere`);
