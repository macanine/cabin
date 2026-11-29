import assert from "node:assert/strict";
import test from "node:test";
import { forwardStatus, forwardUrl, parsePort, portRows, reverseForwards } from "../src/lib/ports.ts";

const forward = (patch) => ({ id: "f", direction: "local", guestPort: 3000, hostPort: 3000, label: null,
  state: "active", address: "127.0.0.1:3000", conflict: null, error: null, retryAt: null, ...patch });

test("listeners and saved forwards share one row per guest port", () => {
  const rows = portRows(
    [forward({}), forward({ id: "g", guestPort: 9000, state: "stopped", address: null }), forward({ id: "r", direction: "reverse", guestPort: 5432 })],
    [{ port: 3000, address: "127.0.0.1", process: "node", forwardId: "f" }, { port: 8080, address: "::", process: null, forwardId: null }],
  );
  assert.deepEqual(rows.map((row) => [row.guestPort, row.forward?.id ?? null]), [[3000, "f"], [8080, null], [9000, "g"]]);
  assert.deepEqual(reverseForwards([forward({ id: "r", direction: "reverse" })]).map((item) => item.id), ["r"]);
});

test("a collision shows the actual address and why", () => {
  const moved = forward({ address: "127.0.0.1:3001", conflict: "127.0.0.1:3000 is in use on this computer, so it listens on 3001" });
  assert.equal(forwardUrl(moved), "http://127.0.0.1:3001/");
  assert.equal(forwardStatus(moved).tone, "warn");
  assert.equal(forwardStatus(forward({})), null, "a healthy forward needs no words");
  assert.equal(forwardStatus(forward({ state: "failed", error: "connection refused" })).text, "connection refused");
  assert.equal(forwardUrl(forward({ state: "stopped" })), null);
});

test("ports are whole numbers in range", () => {
  assert.equal(parsePort("3000"), 3000);
  for (const bad of ["", "0", "65536", "30.5", "web"]) assert.equal(parsePort(bad), null);
});
