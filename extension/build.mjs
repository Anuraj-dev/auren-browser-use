import { build } from "esbuild";
import { copyFileSync, mkdirSync } from "node:fs";

mkdirSync("dist", { recursive: true });
await build({
  entryPoints: ["src/background.ts"],
  bundle: true,
  format: "iife",
  target: "chrome125",
  outfile: "dist/background.js",
  logLevel: "warning",
});
copyFileSync("manifest.json", "dist/manifest.json");
