# Security policy

## Reporting a vulnerability

Please report security issues privately through GitHub's
**Security → Report a vulnerability** on this repository. Do not open a public issue.
Include the Cabin version, host OS, what an attacker needs, and the steps or proof of concept.
We aim to acknowledge reports within three working days and to agree on a disclosure date
with you.

Diagnostics exports may contain local paths and account names. Use **Preview** before you
attach one, and remove anything you do not want to share.

## Supported versions

Security fixes go into the latest release.

## Security model

Cabin runs coding agents inside one Ubuntu VM on your computer.

- **Host and guest.** The desktop reaches the guest over SSH with a per-machine key. The
  guest's SSH host key is generated at install time and pinned per instance
  (`known_hosts`, `HostKeyAlias=cabin-<name>`); machines installed before pinning record the
  key on first use. Every forwarded port and the SSH relay listen on loopback only.
- **Agents.** Agent processes, the terminals they open and agent CLI terminals run with
  `no_new_privs`, so `sudo` cannot raise their privileges; Cabin's own provisioning keeps
  using sudo over SSH. ACP file reads and writes and terminal working directories stay in the
  session's workspace or worktree; Plan mode is read-only; only Full access reaches other
  folders. Agents still run as the guest user and can read that user's files.
- **Credentials.** Agent credentials stay in the guest. Codex account snapshots are `0600`
  files under the guest data directory and leave it only through an explicit export.
- **Sync.** Two-way sync refuses to act when an established machine folder disappears,
  applies the Mac's own exclusions to incoming changes, and erasing the machine refuses to
  remove any folder that holds a synced or shared Mac folder.

Known limits are tracked in [PLAN.md](PLAN.md#current-scope-and-open-work), including OS-level
isolation of Claude Code from the rest of the guest.
