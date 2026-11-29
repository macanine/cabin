/** How the Chrome page presents a pending or failed Chrome transaction. */

export type ChromeRecoveryPhase =
  | "prepared" | "staged" | "mutating" | "verified" | "ready"
  | "committing" | "committed" | "rolling_back" | "rolled_back";

export interface ChromeRecovery {
  kind: "install" | "repair";
  phase: ChromeRecoveryPhase;
  /** Unix milliseconds. */
  startedAt: number;
  updatedAt: number;
  error: string | null;
  /** The new disk is committed, so recovery finishes the install. */
  committed: boolean;
  /** An install, repair or recovery is running now. */
  running: boolean;
}

const STEPS: Record<ChromeRecoveryPhase, string> = {
  prepared: "Saving a recovery point",
  staged: "Staging changes on a separate disk layer",
  mutating: "Installing the desktop and Chrome",
  verified: "Checked the package, profile, desktop and viewer",
  ready: "Ready to commit",
  committing: "Committing the verified changes",
  committed: "Publishing the new setup",
  rolling_back: "Restoring the previous setup",
  rolled_back: "Restored the previous setup",
};

export function recoveryStep(phase: ChromeRecoveryPhase): string {
  return STEPS[phase] ?? phase;
}

export interface RecoveryView {
  title: string;
  detail: string;
  action: string;
  failed: boolean;
}

/** The notice for a transaction that is not running (interrupted or failed). */
export function recoveryView(recovery: ChromeRecovery | null | undefined): RecoveryView | null {
  if (!recovery || recovery.running) return null;
  const what = recovery.kind === "repair" ? "Chrome repair" : "Chrome setup";
  const failed = !!recovery.error?.startsWith("Recovery failed");
  const detail = recovery.committed
    ? `${what} was verified and committed before it stopped. Recovery publishes the new setup; workspaces and files are kept.`
    : `${what} stopped before it was committed. Recovery discards its changes and restores the machine exactly as it was, including workspaces, files and the previous Chrome setup.`;
  return {
    title: failed ? `${what} could not be recovered` : `${what} was interrupted`,
    detail,
    action: recovery.committed ? "Finish setup" : "Restore previous state",
    failed,
  };
}
