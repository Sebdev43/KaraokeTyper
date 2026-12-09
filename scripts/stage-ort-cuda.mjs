// Copies ONNX Runtime's CUDA provider libraries into src-tauri/ort-cuda/, where
// tauri.linux.conf.json and tauri.windows.conf.json pick them up for the
// bundles. Run by Tauri as `beforeBundleCommand`, i.e. after the Rust build.
//
// ort-sys downloads the CUDA build of ONNX Runtime into its cache and records
// that directory in its build script output (`cargo:rustc-link-search=...`);
// the provider libraries sit there next to the static library. ONNX Runtime
// loads them from the executable's directory, which is why the bundles put them
// right next to it. (ort's `copy-dylibs` also symlinks them into target/, but
// with CARGO_TARGET_DIR, a target triple or a cleaned tree the cache is the one
// place that is always right.)
import { copyFileSync, existsSync, mkdirSync, readdirSync, readFileSync, statSync } from "node:fs";
import { dirname, join, resolve } from "node:path";
import { fileURLToPath } from "node:url";

const root = resolve(dirname(fileURLToPath(import.meta.url)), "..");
const names =
  process.platform === "win32"
    ? ["onnxruntime_providers_shared.dll", "onnxruntime_providers_cuda.dll"]
    : ["libonnxruntime_providers_shared.so", "libonnxruntime_providers_cuda.so"];

const targetDir = resolve(root, "src-tauri", process.env.CARGO_TARGET_DIR ?? "target");
const triple = process.env.TAURI_ENV_TARGET_TRIPLE;
const profile = process.env.TAURI_ENV_DEBUG === "true" ? "debug" : "release";
const buildDirs = [triple && join(targetDir, triple, profile, "build"), join(targetDir, profile, "build")]
  .filter((d) => d && existsSync(d));

// Most recent ort-sys build output first: an older one may point at the CPU build.
// Two layouts: build/ort-sys-<hash>/output, and cargo's newer
// build/ort-sys/<hash>/output.
const outputs = buildDirs
  .flatMap((d) =>
    readdirSync(d).flatMap((n) => {
      if (n.startsWith("ort-sys-")) return [join(d, n, "output")];
      if (n === "ort-sys") return readdirSync(join(d, n)).map((h) => join(d, n, h, "output"));
      return [];
    }),
  )
  .filter((f) => existsSync(f))
  .sort((a, b) => statSync(b).mtimeMs - statSync(a).mtimeMs);

const from = outputs
  .flatMap((f) =>
    readFileSync(f, "utf8")
      .split(/\r?\n/)
      .filter((l) => l.startsWith("cargo:rustc-link-search=native="))
      .map((l) => l.slice("cargo:rustc-link-search=native=".length)),
  )
  .find((dir) => names.every((n) => existsSync(join(dir, n))));

if (!from) {
  console.error(
    `stage-ort-cuda: ${names.join(", ")} not found through ${outputs.length} ort-sys build output(s) ` +
      `under ${buildDirs.join(", ") || targetDir}. They come with transcribe-rs/ort-cuda (src-tauri/Cargo.toml).`,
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
