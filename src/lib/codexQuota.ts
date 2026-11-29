/**
 * Which Codex account and quota responses the UI may publish. Responses can
 * arrive after the user switched accounts: the backend tags every snapshot
 * with the identity `generation` and every reading with its `accountId`, and
 * these rules keep an older answer from replacing a newer one.
 */
import type { CodexAccounts, CodexQuota } from "../services/ipc/generated/core";

/** A snapshot is published unless one for a newer identity is already shown,
 *  or a mutation was published after this request started. */
export function acceptCodexSnapshot(
  current: CodexAccounts | null,
  next: CodexAccounts,
  startedAtEpoch: number | null,
  epoch: number,
): boolean {
  if (current && next.generation < current.generation) return false;
  if (startedAtEpoch != null && startedAtEpoch !== epoch) return false;
  return true;
}

/** The quota of the active account, never another account's reading. */
export function activeCodexQuota(data: CodexAccounts | null): CodexQuota | null {
  const quota = data?.quota ?? null;
  if (!quota || !data?.activeAccountId) return null;
  return quota.accountId == null || quota.accountId === data.activeAccountId ? quota : null;
}

/** A reset result's quota replaces the shown one only for the same account. */
export function withCodexQuota(data: CodexAccounts | null, quota: CodexQuota | null): CodexAccounts | null {
  if (!data) return null;
  if (quota?.accountId != null && quota.accountId !== data.activeAccountId) return data;
  return { ...data, quota };
}

/** History scope: provider and the account the reading was verified for. */
export function codexScope(data: CodexAccounts | null): string {
  const quota = activeCodexQuota(data);
  return `codex:${quota?.accountId ?? data?.activeAccountId ?? "default"}`;
}
