#!/usr/bin/env node
import fs from "node:fs";
import http from "node:http";
import path from "node:path";
import { fileURLToPath } from "node:url";
import { StudioRepo } from "./repo.mjs";
import { attachRepoExtensions } from "./repo_ext.mjs";
import { createRequestHandler } from "./routes.mjs";
import { attachAstmoraWorkflowBridge } from "./workflow_bridge.mjs";

function parseArgs(argv) {
  const out = {};
  for (let i = 0; i < argv.length; i++) {
    const a = argv[i];
    if (a.startsWith("--")) {
      const eq = a.indexOf("=");
      if (eq > 0) {
        out[a.slice(2, eq)] = a.slice(eq + 1);
      } else {
        const next = argv[i + 1];
        if (next !== undefined && !next.startsWith("--")) {
          out[a.slice(2)] = next;
          i++;
        } else {
          out[a.slice(2)] = "true";
        }
      }
    }
  }
  return out;
}

const args = parseArgs(process.argv.slice(2));
const host = args.host || process.env.HOST || "127.0.0.1";
const port = Number(args.port || process.env.ASTMORA_PLUGIN_PORT || process.env.PORT || 3740);
const pluginDir = process.env.ASTMORA_PLUGIN_DIR || path.resolve(path.dirname(fileURLToPath(import.meta.url)), "..");
const dataDir = path.resolve(
  args["data-dir"] ||
    process.env.ASTMORA_PLUGIN_DATA_DIR ||
    process.env.ASTMORA_STUDIO_DATA_DIR ||
    path.join(pluginDir, ".studio-data")
);
const staticDir =
  args["static-dir"] ||
  process.env.ASTMORA_STUDIO_STATIC_DIR ||
  [path.join(pluginDir, "ui"), path.join(pluginDir, "web/dist")].find((d) => fs.existsSync(path.join(d, "index.html"))) ||
  null;

const seedDemoEnv = args["seed-demo"] ?? process.env.ASTMORA_PLUGIN_CFG_SEED_DEMO ?? "false";
const shouldSeedDemo = String(seedDemoEnv).toLowerCase() === "true" || String(seedDemoEnv) === "1";

fs.mkdirSync(dataDir, { recursive: true });

const repo = new StudioRepo(dataDir);
let boundPort = port;
attachRepoExtensions(repo, () => boundPort);
attachAstmoraWorkflowBridge(repo);

if (shouldSeedDemo) {
  const seeded = repo.seedDemoIfEmpty(repo.localActor());
  if (seeded > 0) {
    console.log(`[astmora-studio] seeded ${seeded} demo project(s) into ${repo.dbPath}`);
  }
}

const handler = createRequestHandler({ repo, staticDir, pluginDir });
const server = http.createServer(handler);

server.listen(port, host, () => {
  const addr = server.address();
  boundPort = typeof addr === "object" && addr ? addr.port : port;
  console.log(
    `[astmora-studio] v5.0.1 (multi-user SSO · Skill+CLI, zero-dep) listening on http://${host}:${boundPort} | db=${repo.dbPath} | ui=${staticDir || "none"}`
  );
});

function shutdown() {
  server.close(() => {
    try {
      repo.db.close();
    } catch {
      // ignore
    }
    process.exit(0);
  });
  setTimeout(() => process.exit(0), 2000).unref();
}

process.on("SIGTERM", shutdown);
process.on("SIGINT", shutdown);
