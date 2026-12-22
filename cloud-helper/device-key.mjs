#!/usr/bin/env node
// Print the key for ONE shop. The master key stays in your password manager.
//   MASTER_KEY=... node device-key.mjs zizkov-01
import { createHmac } from "node:crypto";

const id = process.argv[2] ?? "";
const master = process.env.MASTER_KEY ?? "";
if (!/^[A-Za-z0-9._-]{1,64}$/.test(id) || !master) {
  console.error("Usage: MASTER_KEY=<DEVICE_KEY secret> node device-key.mjs <device-id>");
  process.exit(1);
}
console.log(createHmac("sha256", master).update(id).digest("hex"));
