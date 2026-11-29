# Third-party notices

Cabin is MIT licensed ([LICENSE](LICENSE)). It bundles, vendors or ports the following.
Library dependencies and their declared licenses are listed in
[THIRD_PARTY_LICENSES.md](THIRD_PARTY_LICENSES.md), regenerated with
`node scripts/third-party-licenses.mjs`.

## Bundled programs

| Component | License | Where | Source |
|---|---|---|---|
| QEMU (macOS arm64 build) | GPL-2.0-or-later | `vendor/qemu` in the macOS app, `npm run vendor` | Pinned in [scripts/vendor.json](scripts/vendor.json) (`sourceUrl`, `upstreamSourceUrl`); `COPYING` ships beside the binaries |
| QEMU for Windows (Stefan Weil's build) | GPL-2.0-or-later | `vendor/qemu` in the Windows installer | Same file; `SOURCES.txt` in the vendored tree names the exact sources |
| Win32-OpenSSH | BSD-2-Clause AND BSD-3-Clause AND ISC AND MIT | `vendor/openssh` in the Windows installer | Same file |
| noVNC | MPL-2.0 | npm `@novnc/novnc`, unmodified | <https://github.com/novnc/noVNC> |

QEMU and OpenSSH run as separate programs; Cabin does not link them. `npm run vendor` copies
each component's license files into the vendored tree and the app bundle.

## Vendored source

- **shoes 0.3.2** (MIT, © 2021-2023 Alex Lau) in [third_party/shoes](third_party/shoes),
  with local changes listed in [VENDORED.txt](third_party/shoes/VENDORED.txt) and its
  [LICENSE](third_party/shoes/LICENSE).

## Ported code

- **Orca** (MIT, © 2026 Lovecast Inc.), revision `aa7691f73aa8a758b11a862f4bfc41e8213ff783`:
  - ACP provider rules: [core/src/agent_runtime/acp/provider_rules.rs](core/src/agent_runtime/acp/provider_rules.rs)
    and its tests.
  - Port forward choice, restore and backoff: [vm/src/port_forward.rs](vm/src/port_forward.rs).
  The license text is kept in `provider_rules.rs`.
- **Magpie** (MIT, © 2026 yetone), revision `33dc51a3d2c68769cd3b7fad6b85126b9f5d17ad`:
  quota read ordering and last-good-reading rules in
  [core/src/agents/codex/consistency.rs](core/src/agents/codex/consistency.rs).

## MPL-2.0 libraries

`cssparser`, `cssparser-macros`, `dtoa-short`, `option-ext` and `selectors` (Rust) and
`@novnc/novnc` (npm) are used unmodified; their source is available from crates.io and npm at
the versions in the lockfiles.
