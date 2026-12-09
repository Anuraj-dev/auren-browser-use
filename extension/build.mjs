import { build } from "esbuild";
import { createHash } from "node:crypto";
import { mkdirSync, readFileSync, writeFileSync } from "node:fs";

mkdirSync("dist", { recursive: true });
await build({
  entryPoints: ["src/background.ts"],
  bundle: true,
  format: "iife",
  target: "chrome125",
  outfile: "dist/background.js",
  logLevel: "warning",
});
// The build is stamped into version_name, so abu can tell a browser still running an older build.
const manifest = JSON.parse(readFileSync("manifest.json", "utf8"));
const hash = createHash("sha256").update(readFileSync("dist/background.js")).digest("hex").slice(0, 12);
manifest.version_name = `${manifest.version} build ${hash}`;
writeFileSync("dist/manifest.json", JSON.stringify(manifest, null, 2) + "\n");
