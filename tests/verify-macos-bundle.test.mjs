import assert from "node:assert/strict";
import test from "node:test";
import { REQUIRED, hasHypervisor, signatureFacts } from "../scripts/verify-macos-bundle.mjs";

test("signature facts read the hardened runtime and the team", () => {
  assert.deepEqual(signatureFacts("CodeDirectory v=20500 size=1 flags=0x10000(runtime) hashes=2\nTeamIdentifier=ABCDE12345"),
    { runtime: true, team: "ABCDE12345", adhoc: false });
  assert.deepEqual(signatureFacts("flags=0x2(adhoc) hashes=2\nSignature=adhoc\nTeamIdentifier=not set"),
    { runtime: false, team: "not", adhoc: true });
});

test("QEMU must carry the hypervisor entitlement", () => {
  assert.ok(hasHypervisor("<key>com.apple.security.hypervisor</key>\n\t<true/>"));
  assert.ok(!hasHypervisor("<key>com.apple.security.cs.allow-jit</key><true/>"));
  assert.ok(REQUIRED.includes("Contents/Resources/cabind"));
});
