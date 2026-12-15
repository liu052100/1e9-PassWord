import { readFileSync, statSync, writeFileSync } from "node:fs";
import { basename } from "node:path";

const [version, tag, notes, exe, exeSig, deb, debSig] = process.argv.slice(2);
if (process.argv.length !== 9 || tag !== "v" + version) {
  throw new Error("Usage: make-latest-json.mjs VERSION vVERSION NOTES EXE EXE.sig DEB DEB.sig");
}

function platform(file, sig) {
  if (statSync(file).size > 200 * 1024 * 1024) throw new Error(file + " exceeds 200 MiB");
  const signature = readFileSync(sig, "utf8").trim();
  if (!signature) throw new Error("Empty signature: " + sig);
  const url = "https://github.com/liu052100/1e9-PassWord/releases/download/" +
    encodeURIComponent(tag) + "/" + encodeURIComponent(basename(file));
  return { url, signature };
}

const json = JSON.stringify({
  version,
  notes: readFileSync(notes, "utf8"),
  pub_date: new Date().toISOString().replace(/\.\d{3}Z$/, "Z"),
  platforms: {
    "windows-x86_64": platform(exe, exeSig),
    "linux-x86_64-deb": platform(deb, debSig)
  }
}, null, 2);
if (Buffer.byteLength(json) > 65536) throw new Error("latest.json exceeds 64 KiB");
writeFileSync("latest.json", json);
