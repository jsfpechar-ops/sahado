// Serves the real Worker over HTTP with in-memory D1/R2, for the POS integration tests.
//   node test/loopback.mjs  -> prints {"url": "...", "device": "...", "key": "..."} on stdout, then serves.
import { createServer } from "node:http";
import worker from "../src/index.js";
import { deviceKey, fakeBucket, fakeEnv } from "./fake-env.mjs";

const device = process.env.LOOPBACK_DEVICE ?? "shop-01";
const bindingName = "BACKUPS_" + device.toUpperCase().replace(/[^A-Z0-9]/g, "_");
const env = fakeEnv({ [bindingName]: fakeBucket() });
const key = deviceKey(env, device);
const ctx = { waitUntil() {} };
const dropped = new Set(["host", "connection", "transfer-encoding", "keep-alive"]);

const server = createServer(async (req, res) => {
  const chunks = [];
  for await (const chunk of req) chunks.push(chunk);
  const headers = Object.fromEntries(Object.entries(req.headers).filter(([k]) => !dropped.has(k)));
  const hasBody = !["GET", "HEAD"].includes(req.method);
  const request = new Request(`http://127.0.0.1${req.url}`, {
    method: req.method,
    headers,
    body: hasBody ? Buffer.concat(chunks) : undefined,
  });
  try {
    const response = await worker.fetch(request, env, ctx);
    const bytes = Buffer.from(await response.arrayBuffer());
    res.writeHead(response.status, Object.fromEntries(response.headers));
    res.end(bytes);
  } catch (error) {
    res.writeHead(500, { "Content-Type": "text/plain" });
    res.end(String(error?.message ?? error));
  }
});

server.listen(0, "127.0.0.1", () => {
  const { port } = server.address();
  process.stdout.write(JSON.stringify({ url: `http://127.0.0.1:${port}`, device, key }) + "\n");
});
