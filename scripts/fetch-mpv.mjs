// Downloads the pinned official mpv Windows build into src-tauri/binaries/mpv/ so the
// installer can bundle it (Noctane does not assume mpv is installed on the user's PC).
// The download is checked against a pinned SHA-256 before anything is extracted.
//
//   npm run setup:mpv
//
// mpv is GPL-2.0-or-later software. It runs as a separate program that Noctane talks to
// over IPC; see THIRD-PARTY.md for the notices that accompany a distributed build.

import { createHash } from "node:crypto";
import { execFileSync } from "node:child_process";
import { existsSync, mkdirSync, readFileSync, rmSync, writeFileSync } from "node:fs";
import { dirname, join } from "node:path";
import { fileURLToPath } from "node:url";

const VERSION = "v0.42.0";
const ASSET = `mpv-${VERSION}-x86_64-pc-windows-msvc.zip`;
const URL = `https://github.com/mpv-player/mpv/releases/download/${VERSION}/${ASSET}`;
const SHA256 = "8dd69cbab079086765fa5d873c09513b2834b85d146c1301718a757e8c0595ef";

const root = join(dirname(fileURLToPath(import.meta.url)), "..");
const outDir = join(root, "src-tauri", "binaries", "mpv");
const exe = join(outDir, "mpv.exe");
const stamp = join(outDir, "VERSION");

if (process.platform !== "win32") {
  console.error("setup:mpv fetches the Windows build; run it on Windows.");
  process.exit(1);
}
if (existsSync(exe) && existsSync(stamp) && readFileSync(stamp, "utf8").trim() === VERSION) {
  console.log(`mpv ${VERSION} is already in place.`);
  process.exit(0);
}

mkdirSync(outDir, { recursive: true });
const zip = join(outDir, ASSET);
console.log(`Downloading ${URL}`);
const response = await fetch(URL, { redirect: "follow" });
if (!response.ok) throw new Error(`Download failed: HTTP ${response.status}`);
const bytes = Buffer.from(await response.arrayBuffer());

const actual = createHash("sha256").update(bytes).digest("hex");
if (actual !== SHA256) {
  throw new Error(`Checksum mismatch for ${ASSET}\n  expected ${SHA256}\n  got      ${actual}\nNothing was installed.`);
}
writeFileSync(zip, bytes);

// Windows ships bsdtar, which reads zip archives. Only mpv.exe is needed.
execFileSync("tar", ["-xf", zip, "-C", outDir, "mpv.exe"], { stdio: "inherit" });
rmSync(zip);
writeFileSync(stamp, `${VERSION}\n`);
console.log(`Installed mpv ${VERSION} to ${outDir}`);
