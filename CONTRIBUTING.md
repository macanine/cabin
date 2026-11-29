# Contributing to Cabin

Thanks for helping. Start with [README.md](README.md) for setup and the
[development commands](README.md#development), [AGENTS.md](AGENTS.md) for where code lives
and the contracts a change must keep, and [PLAN.md](PLAN.md) for architecture and open work.

## Before you open a pull request

Keep each pull request to one reviewable change, and run what CI runs:

```bash
npm run check            # ESLint, tsc and the frontend tests
for crate in core vm src-tauri diagnostics usage ip-detection; do
  cargo fmt --manifest-path $crate/Cargo.toml --check
  cargo clippy --manifest-path $crate/Cargo.toml --all-targets -- -D warnings
  cargo test --manifest-path $crate/Cargo.toml
done
```

- Add a regression test next to the code you change. Unit tests use temp directories,
  in-memory SQLite, loopback listeners and `system::fake::FakeSystem`; they never touch a
  real VM, a real account or the network.
- Production library and binary code does not use `unwrap` or `expect`. Explain any lint
  allowance in a comment.
- After changing Rust wire types or Tauri commands, regenerate the
  [IPC bindings](README.md#ipc-bindings) and commit the result.
- After changing dependencies, run `node scripts/third-party-licenses.mjs` and commit
  `THIRD_PARTY_LICENSES.md`.
- Behavior that only the live VM suites cover (`vm/tests/*_live.rs`, `core/tests/live_*.rs`)
  needs a note in the pull request saying what you ran and on which host.
- Keep Claude Code and the Claude Agent SDK out of automated runs; the adapters have stub CLIs.
- Never commit credentials, agent auth files, tokens or real account captures. Fixtures are
  sanitized; ACP fixtures normalize the workspace path.

## Writing

Documentation is in English. Update README.md for behavior users see, PLAN.md for design
decisions and open work, and AGENTS.md for new entry points or contracts.

## License

By contributing you agree that your contributions are licensed under the [MIT License](LICENSE).
