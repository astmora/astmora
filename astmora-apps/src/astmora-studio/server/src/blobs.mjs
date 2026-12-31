import crypto from "node:crypto";
import fs from "node:fs";
import path from "node:path";

export class LocalFsBlobStore {
  constructor(dataDir) {
    this.root = path.join(dataDir, "blobs");
    fs.mkdirSync(this.root, { recursive: true });
  }

  backendName() {
    return "local-fs";
  }

  _pathFor(sha256) {
    const clean = String(sha256 || "").trim().toLowerCase();
    if (!/^[0-9a-f]{64}$/.test(clean)) {
      throw new Error(`Invalid blob sha256: ${sha256}`);
    }
    return path.join(this.root, clean.slice(0, 2), clean);
  }

  put(bytes, mimeType = "application/octet-stream") {
    const buf = Buffer.isBuffer(bytes) ? bytes : Buffer.from(bytes);
    const sha256 = crypto.createHash("sha256").update(buf).digest("hex");
    const target = this._pathFor(sha256);
    fs.mkdirSync(path.dirname(target), { recursive: true });
    if (!fs.existsSync(target)) {
      fs.writeFileSync(target, buf, { mode: 0o600 });
    }
    const mimeFile = `${target}.mime`;
    if (!fs.existsSync(mimeFile)) {
      fs.writeFileSync(mimeFile, String(mimeType || "application/octet-stream"), "utf8");
    }
    return { sha256, sizeBytes: buf.length, mimeType: String(mimeType || "application/octet-stream") };
  }

  get(sha256) {
    const target = this._pathFor(sha256);
    if (!fs.existsSync(target)) return null;
    const bytes = fs.readFileSync(target);
    const mimeFile = `${target}.mime`;
    let mimeType = "application/octet-stream";
    if (fs.existsSync(mimeFile)) {
      mimeType = fs.readFileSync(mimeFile, "utf8").trim() || mimeType;
    }
    return { bytes, mimeType };
  }

  getUtf8(sha256) {
    if (!sha256) return null;
    try {
      const item = this.get(sha256);
      return item ? item.bytes.toString("utf8") : null;
    } catch {
      return null;
    }
  }
}
