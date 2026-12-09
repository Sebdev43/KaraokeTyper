// Copies ONNX Runtime's CUDA provider libraries from the cargo target directory
// into src-tauri/ort-cuda/, where tauri.linux.conf.json and
// tauri.windows.conf.json pick them up for the bundles. Run by Tauri as
// `beforeBundleCommand`, i.e. after the Rust build that produced them.
//
// ort-sys (`copy-dylibs`) leaves them in <target>/[<triple>/]<profile>/ as
// symlinks into its download cache; copyFileSync follows the links, so the
// bundle gets the real files. ONNX Runtime loads them from the directory of the
// executable, which is why the bundles put them right next to it.
import { copyFileSync, existsSync, mkdirSync, statSync } from "node:fs";
import { dirname, join, resolve } from "node:path";
import { fileURLToPath } from "node:url";

const root = resolve(dirname(fileURLToPath(import.meta.url)), "..");
const windows = process.platform === "win32";
const names = windows
  ? ["onnxruntime_providers_shared.dll", "onnxruntime_providers_cuda.dll"]
  : ["libonnxruntime_providers_shared.so", "libonnxruntime_providers_cuda.so"];

const targetDir = resolve(root, "src-tauri", process.env.CARGO_TARGET_DIR ?? "target");
const triple = process.env.TAURI_ENV_TARGET_TRIPLE;
const profile = process.env.TAURI_ENV_DEBUG === "true" ? "debug" : "release";
const candidates = [
  triple && join(targetDir, triple, profile),
  join(targetDir, profile),
].filter(Boolean);

const from = candidates.find((dir) => names.every((n) => existsSync(join(dir, n))));
if (!from) {
  console.error(
    `stage-ort-cuda: ${names.join(", ")} not found in ${candidates.join(" or ")}. ` +
      "They come from transcribe-rs/ort-cuda + ort/copy-dylibs (src-tauri/Cargo.toml).",
  );
  process.exit(1);
}

const to = join(root, "src-tauri", "ort-cuda");
mkdirSync(to, { recursive: true });
for (const name of names) {
  copyFileSync(join(from, name), join(to, name));
  const mb = (statSync(join(to, name)).size / 1048576).toFixed(1);
  console.log(`stage-ort-cuda: ${name} (${mb} MB) from ${from}`);
}
