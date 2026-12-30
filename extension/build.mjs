import { cp, rm } from "node:fs/promises";
import * as esbuild from "esbuild";

await rm("dist", { recursive: true, force: true });
await cp("static", "dist", { recursive: true });

const options = {
  entryPoints: ["src/background.ts", "src/content.ts", "src/popup.ts", "src/capture.ts"],
  outdir: "dist",
  bundle: true,
  // Content scripts can't be ES modules, so every entry is a self-contained script.
  format: "iife",
  target: "chrome120",
};

if (process.argv.includes("--watch")) {
  const context = await esbuild.context({ ...options, logLevel: "info" });
  await context.watch();
} else {
  await esbuild.build(options);
}
