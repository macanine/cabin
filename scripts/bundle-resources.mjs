// The files every Cabin bundle carries, per platform. macOS and Windows list
// them in their tauri.<platform>.conf.json; Linux packages get them from
// scripts/tauri.mjs, because the daemon's architecture follows the host.

/** Tauri `bundle.resources` for a platform and its guest target triple. */
export function bundleResources(platform, guest) {
  const resources = {
    [`../core/target/${guest}/release/cabind`]: "cabind",
    "../vm/config/": "vm/config/",
    "../vm/assets/": "vm/assets/",
  };
  // Linux development hosts use the distribution's QEMU; nothing is vendored.
  if (platform === "macos") resources["../build/vendor/macos-arm64/"] = "vendor/";
  if (platform === "windows") resources["../build/vendor/windows-x64/"] = "vendor/";
  return resources;
}

export function guestFor(platform, arch) {
  if (platform === "macos") return "aarch64-unknown-linux-musl";
  if (platform === "windows") return "x86_64-unknown-linux-musl";
  return arch === "arm64" ? "aarch64-unknown-linux-musl" : "x86_64-unknown-linux-musl";
}
