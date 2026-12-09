// Builds hxd and hx in release mode and copies them where Tauri bundles
// sidecars from: src-tauri/binaries/<name>-<target triple>[.exe].
// The installers then put them next to the Studio executable, where Studio
// looks for hxd (and where users find the hx CLI).
//
//   node scripts/sidecars.mjs            host target
//   node scripts/sidecars.mjs <triple>   another target (rustup target add it first)
import { execFileSync } from "node:child_process";
import { copyFileSync, mkdirSync } from "node:fs";
import { dirname, join } from "node:path";
import { fileURLToPath } from "node:url";

const studio = join(dirname(fileURLToPath(import.meta.url)), "..");
const root = join(studio, "..");
const host = execFileSync("rustc", ["-vV"], { encoding: "utf8" }).match(/^host: (\S+)$/m)[1];
const target = process.argv[2] || host;
const ext = target.includes("windows") ? ".exe" : "";

const args = ["build", "--release", "--locked", "-p", "hxd", "-p", "hx-cli"];
if (target !== host) args.push("--target", target);
execFileSync("cargo", args, { cwd: root, stdio: "inherit" });

const built = target === host ? join(root, "target", "release") : join(root, "target", target, "release");
const out = join(studio, "src-tauri", "binaries");
mkdirSync(out, { recursive: true });
for (const name of ["hxd", "hx"]) {
  copyFileSync(join(built, name + ext), join(out, `${name}-${target}${ext}`));
  console.log(`sidecar: binaries/${name}-${target}${ext}`);
}
