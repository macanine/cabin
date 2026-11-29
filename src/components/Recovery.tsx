import { Button, Modal, Textarea } from "@mantine/core";
import { IconAlertTriangle, IconPlugConnected, IconRefresh } from "@tabler/icons-react";
import { useState } from "react";
import { machineIpc } from "../services/ipc/app";
import { networkIpc } from "../services/ipc/network";
import { clipboard } from "../services/ipc/dialogs";
import { useApp } from "../state/store";
import { diskGb } from "../lib/installForm";
import { attempt } from "../lib/operations";
import { recoveryFor } from "../lib/recovery";

export function CopyDiagnosticsButton({ installError = null, installOptions }: {
  installError?: string | null;
  installOptions?: { diskSize: string | null; memoryMb: number | null; username: string | null };
}) {
  const machine = useApp((state) => state.machine);
  const steps = useApp((state) => state.install);
  const [loading, setLoading] = useState(false);
  // The report is shown before anything leaves this computer, and can be edited.
  const [preview, setPreview] = useState<string | null>(null);

  async function open() {
    setLoading(true);
    try {
      const size = diskGb(installOptions?.diskSize ?? machine?.diskSize) ?? 20;
      const memory = installOptions?.memoryMb ?? machine?.memoryMb ?? 4096;
      const report = steps.filter((step) => step.state !== "satisfied" && step.state !== "needed");
      const text = await attempt(machineIpc.diagnostics(size, memory, report, installError, installOptions?.username ?? null));
      if (text != null) setPreview(text);
    } finally {
      setLoading(false);
    }
  }

  async function copy() {
    if (preview == null) return;
    if (await attempt(clipboard.write(preview), "Diagnostics copied")) setPreview(null);
  }

  return <>
    <Button size="xs" variant="default" loading={loading} onClick={() => void open()}>Preview diagnostics</Button>
    <Modal opened={preview != null} onClose={() => setPreview(null)} title="Diagnostics" size="xl">
      <p className="m-0 mb-3 text-sm text-muted">
        This is everything that will be copied. Local paths, account names and known secrets are already replaced.
        Remove anything else you do not want to share before you copy it.
      </p>
      <Textarea aria-label="Diagnostics report" value={preview ?? ""} onChange={(event) => setPreview(event.currentTarget.value)}
        autosize minRows={12} maxRows={22} styles={{ input: { fontFamily: "var(--font-mono, monospace)", fontSize: 12 } }} />
      <div className="mt-3 flex justify-end gap-2">
        <Button variant="default" onClick={() => setPreview(null)}>Cancel</Button>
        <Button onClick={() => void copy()}>Copy to clipboard</Button>
      </div>
    </Modal>
  </>;
}

/** Stop, then start: the machine keeps its disk; sessions resume after. */
export async function restartMachine(): Promise<boolean> {
  if (!(await attempt(machineIpc.stop()))) return false;
  return (await attempt(machineIpc.start(), "Machine restarted")) != null;
}

/** A failure explained: what happened, what to try, and buttons for it. */
export function RecoveryPanel({ message, compact = false, retry = true }: { message: string; compact?: boolean; retry?: boolean }) {
  const busy = useApp((state) => state.machine?.busy != null);
  const [running, setRunning] = useState<"startNetwork" | "restart" | null>(null);
  const recovery = recoveryFor(message);

  async function run(action: "startNetwork" | "restart") {
    setRunning(action);
    if (action === "restart") await restartMachine();
    else await attempt(networkIpc.verify());
    setRunning(null);
  }

  return (
    <div className={`recovery${compact ? " compact" : ""}`} role="alert">
      <div className="recovery-head">
        <IconAlertTriangle size={16} />
        <strong>{recovery.title}</strong>
      </div>
      <div className="recovery-message mono">{message}</div>
      <ol className="recovery-tips">
        {recovery.tips.map((tip) => <li key={tip}>{tip}</li>)}
      </ol>
      {retry && recovery.actions.length > 0 && <div className="recovery-actions">
        {recovery.actions.includes("startNetwork") && (
          <Button size="xs" variant="default" leftSection={<IconPlugConnected size={14} />} loading={running === "startNetwork"} disabled={busy || running != null} onClick={() => void run("startNetwork")}>
            Check saved route
          </Button>
        )}
        {recovery.actions.includes("restart") && (
          <Button size="xs" variant={recovery.actions.length === 1 && !compact ? "filled" : "default"} leftSection={<IconRefresh size={14} />} loading={running === "restart"} disabled={busy || running != null} onClick={() => void run("restart")}>
            Restart machine
          </Button>
        )}
      </div>}
    </div>
  );
}
