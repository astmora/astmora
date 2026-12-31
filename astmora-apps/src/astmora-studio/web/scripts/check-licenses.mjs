import fs from "node:fs";
import path from "node:path";

const ALLOWED_LICENSES = new Set([
  "MIT",
  "Apache-2.0",
  "BSD-2-Clause",
  "BSD-3-Clause",
  "ISC",
  "0BSD",
  "BlueOak-1.0.0",
  "CC0-1.0",
]);

const FORBIDDEN_PATTERNS = [/AGPL/i, /\bGPL/i, /LGPL/i, /SSPL/i, /BUSL/i, /EPL/i];

const root = process.cwd();
const pkg = JSON.parse(fs.readFileSync(path.join(root, "package.json"), "utf8"));
const deps = Object.keys({
  ...(pkg.dependencies ?? {}),
  ...(pkg.devDependencies ?? {}),
});

const issues = [];
const summary = [];

for (const name of deps) {
  const depPkgPath = path.join(root, "node_modules", ...name.split("/"), "package.json");
  if (!fs.existsSync(depPkgPath)) {
    issues.push(`${name}: package.json not found (run pnpm install first)`);
    continue;
  }
  const depPkg = JSON.parse(fs.readFileSync(depPkgPath, "utf8"));
  const license =
    typeof depPkg.license === "string"
      ? depPkg.license
      : depPkg.license?.type ?? "UNKNOWN";
  summary.push({ name, version: depPkg.version, license });

  if (FORBIDDEN_PATTERNS.some((re) => re.test(license))) {
    issues.push(`${name}@${depPkg.version}: forbidden copyleft/epl license (${license})`);
  } else if (!ALLOWED_LICENSES.has(license)) {
    issues.push(`${name}@${depPkg.version}: license needs manual review (${license})`);
  }
}

console.log("Web direct dependency license report:");
for (const item of summary) {
  console.log(`  - ${item.name}@${item.version}: ${item.license}`);
}

if (issues.length > 0) {
  console.error("\nWeb license check failed:");
  for (const issue of issues) console.error(`  ! ${issue}`);
  process.exit(1);
}

console.log("\nAll web direct dependencies passed commercial-safe license check.");
