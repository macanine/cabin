import assert from "node:assert/strict";
import test from "node:test";
import { recoveryStep, recoveryView } from "../src/lib/chromeRecovery.ts";

const base = { kind: "install", phase: "mutating", startedAt: 1, updatedAt: 2, error: null, committed: false, running: false };

test("a running transaction shows progress, not a recovery notice", () => {
  assert.equal(recoveryView({ ...base, running: true }), null);
  assert.equal(recoveryView(null), null);
  assert.equal(recoveryStep("committing"), "Committing the verified changes");
});

test("before the commit, recovery restores; after it, recovery finishes", () => {
  const before = recoveryView({ ...base, kind: "repair" });
  assert.equal(before.action, "Restore previous state");
  assert.match(before.detail, /previous Chrome setup/);
  assert.equal(before.failed, false);
  const after = recoveryView({ ...base, phase: "committing", committed: true });
  assert.equal(after.action, "Finish setup");
  assert.match(after.title, /Chrome setup was interrupted/);
});

test("a failed recovery is called out", () => {
  const view = recoveryView({ ...base, error: "Recovery failed: the saved copy is damaged" });
  assert.equal(view.failed, true);
  assert.match(view.title, /could not be recovered/);
});
