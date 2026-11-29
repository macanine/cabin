#!/usr/bin/env node
// Check a built Cabin.app before release: its resources, its code signature,
// QEMU's hypervisor entitlement, and (with --signed) a Developer ID
// signature with the hardened runtime, Gatekeeper acceptance and a stapled
// notarization ticket.
// Run: node scripts/verify-macos-bundle.mjs <Cabin.app> [--signed]
import { spawnSync } from "node:child_process";
import { existsSync, statSync } from "node:fs";
import { join } from "node:path";

export const REQUIRED = [
  "Contents/Resources/cabind",
  "Contents/Resources/vm/config",
  "Contents/Resources/vm/assets",
  "Contents/Resources/vendor/manifest.json",
  "Contents/Resources/vendor/qemu/bin/qemu-system-aarch64",
  "Contents/Resources/vendor/qemu/bin/qemu-img",
  "Contents/Resources/vendor/qemu/share/qemu/edk2-aarch64-code.fd",
];

/** `codesign -dv` output: the hardened runtime flag and the team. */
export function signatureFacts(text) {
  const flags = /flags=0x([0-9a-f]+)/i.exec(text);
  return {
    runtime: flags != null && (parseInt(flags[1], 16) & 0x10000) !== 0,
    team: /TeamIdentifier=(\S+)/.exec(text)?.[1] ?? null,
    adhoc: /Signature=adhoc/.test(text),
  };
}

/** `codesign -d --entitlements` output includes the hypervisor entitlement. */
export function hasHypervisor(text) {
  return /com\.apple\.security\.hypervisor[\s\S]{0,80}?(true|<true\s*\/>)/.test(text);
}

function run(tool, args) {
  const result = spawnSync(tool, args, { encoding: "utf8" });
  return { ok: result.status === 0, text: `${result.stdout ?? ""}${result.stderr ?? ""}` };
}

function main() {
  const app = process.argv[2];
  const signed = process.argv.includes("--signed");
  const problems = [];
  if (!app || !existsSync(app)) {
    console.error("usage: verify-macos-bundle.mjs <Cabin.app> [--signed]");
    process.exit(2);
  }
  for (const rel of REQUIRED) if (!existsSync(join(app, rel))) problems.push(`missing ${rel}`);
  const daemon = join(app, "Contents/Resources/cabind");
  if (existsSync(daemon) && (statSync(daemon).mode & 0o111) === 0) problems.push("cabind is not executable");
  const deep = run("codesign", ["--verify", "--deep", "--strict", "--verbose=2", app]);
  if (!deep.ok) problems.push(`codesign --verify failed: ${deep.text.trim()}`);
  for (const tool of ["qemu-system-aarch64", "qemu-img"]) {
    const entitlements = run("codesign", ["-d", "--entitlements", "-", "--xml", join(app, "Contents/Resources/vendor/qemu/bin", tool)]);
    if (!hasHypervisor(entitlements.text)) problems.push(`${tool} lacks com.apple.security.hypervisor`);
  }
  if (signed) {
    for (const target of [app, join(app, "Contents/Resources/vendor/qemu/bin/qemu-system-aarch64")]) {
      const facts = signatureFacts(run("codesign", ["-dv", "--verbose=4", target]).text);
      if (facts.adhoc || !facts.team || facts.team === "not") problems.push(`${target} is not Developer ID signed`);
      if (!facts.runtime) problems.push(`${target} does not use the hardened runtime`);
    }
    const gatekeeper = run("spctl", ["--assess", "--type", "execute", "--verbose=2", app]);
    if (!gatekeeper.ok) problems.push(`Gatekeeper rejects the app: ${gatekeeper.text.trim()}`);
    const stapled = run("xcrun", ["stapler", "validate", app]);
    if (!stapled.ok) problems.push(`no stapled notarization ticket: ${stapled.text.trim()}`);
  }
  if (problems.length) {
    console.error(problems.map((problem) => `- ${problem}`).join("\n"));
    process.exit(1);
  }
  console.log(`${app}: ${signed ? "signed, notarized and complete" : "complete (unsigned check)"}`);
}

if (import.meta.url === `file://${process.argv[1]}`) main();
