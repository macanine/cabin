import assert from "node:assert/strict";
import test from "node:test";
import { acceptCodexSnapshot, activeCodexQuota, codexScope, withCodexQuota } from "../src/lib/codexQuota.ts";

const quota = (accountId, used = 10) => ({
  planType: "plus", ordinaryUsageAllowed: true, spendControlReached: null, rateLimitReachedType: null,
  windows: [{ kind: "fiveHour", label: "5h", usedPercent: used, windowMinutes: 300, resetsAt: 1 }],
  credits: null, resetCreditCount: 0, resetCredits: [], refreshedAt: 1, error: null,
  accountId, observedAt: 1, stale: false,
});
const snapshot = (active, generation, q = null) => ({ accounts: [], activeAccountId: active, quota: q, generation });

test("A's refresh that resolves after switching to B is not published", () => {
  const shownB = snapshot("b", 2);
  // The refresh began at epoch 0; the switch published at epoch 1.
  assert.equal(acceptCodexSnapshot(shownB, snapshot("a", 1, quota("a")), 0, 1), false);
  // Even a response from the same epoch cannot move the identity backwards.
  assert.equal(acceptCodexSnapshot(shownB, snapshot("a", 1, quota("a")), null, 1), false);
  assert.equal(acceptCodexSnapshot(shownB, snapshot("b", 2, quota("b")), 1, 1), true);
});

test("a reading is shown only for the account it was verified for", () => {
  assert.equal(activeCodexQuota(snapshot("b", 2, quota("a"))), null);
  assert.equal(activeCodexQuota(snapshot("b", 2, quota("b")))?.accountId, "b");
  assert.equal(activeCodexQuota(snapshot(null, 3, quota("b"))), null, "signed out shows no quota");
  assert.equal(codexScope(snapshot("b", 2, quota("b"))), "codex:b");
  assert.equal(codexScope(snapshot("b", 2, quota("a"))), "codex:b");
});

test("a reset result for another account does not replace the shown quota", () => {
  const shown = snapshot("b", 2, quota("b", 40));
  assert.equal(withCodexQuota(shown, quota("a", 0)), shown);
  assert.equal(withCodexQuota(shown, quota("b", 0)).quota.windows[0].usedPercent, 0);
});
