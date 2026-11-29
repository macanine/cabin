import assert from "node:assert/strict";
import { readFileSync } from "node:fs";
import test from "node:test";
import { bundleResources, guestFor } from "../scripts/bundle-resources.mjs";

const config = (name) => JSON.parse(readFileSync(new URL(`../src-tauri/tauri.${name}.conf.json`, import.meta.url), "utf8"));

test("macOS and Windows bundles list exactly the shared resources", () => {
  assert.deepEqual(config("macos").bundle.resources, bundleResources("macos", guestFor("macos")));
  assert.deepEqual(config("windows").bundle.resources, bundleResources("windows", guestFor("windows")));
});

test("Linux packages carry the daemon for their own architecture and the VM files", () => {
  for (const [arch, triple] of [["arm64", "aarch64-unknown-linux-musl"], ["x64", "x86_64-unknown-linux-musl"]]) {
    const resources = bundleResources("linux", guestFor("linux", arch));
    assert.equal(resources[`../core/target/${triple}/release/cabind`], "cabind");
    assert.equal(resources["../vm/config/"], "vm/config/");
    assert.equal(resources["../vm/assets/"], "vm/assets/");
    assert.ok(!Object.values(resources).includes("vendor/"), "Linux uses the distribution's QEMU");
  }
});

test("the launcher passes the Linux resources to Tauri", () => {
  const launcher = readFileSync(new URL("../scripts/tauri.mjs", import.meta.url), "utf8");
  assert.match(launcher, /bundleResources\("linux", host\.guest\)/);
});
