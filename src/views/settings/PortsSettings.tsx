import { Button, SegmentedControl, TextInput } from "@mantine/core";
import { useState } from "react";
import { SettingGroup, SettingRow, SettingStatus } from "../../components/common";
import { forwardStatus, forwardUrl, parsePort, portRows, reverseForwards } from "../../lib/ports";
import { useAutoRefresh } from "../../lib/useAutoRefresh";
import { machineIpc } from "../../services/ipc/app";
import { clipboard } from "../../services/ipc/dialogs";
import { portsIpc, type Direction, type ForwardView } from "../../services/ipc/ports";
import { changePorts, refreshPorts, usePorts } from "../../state/ports";
import { useApp } from "../../state/store";
import { attempt } from "../../lib/operations";
import { SettingsPage } from "../SettingsView";

/** Saved forwards between this computer and the machine, beside the ports the machine listens on. */
export function PortsSettings() {
  const connected = useApp((state) => state.machine?.connection === "connected");
  const { forwards, listeners, loading, error } = usePorts();
  const [direction, setDirection] = useState<Direction>("local");
  const [guestPort, setGuestPort] = useState("");
  const [hostPort, setHostPort] = useState("");
  const [busy, setBusy] = useState<string | null>(null);
  useAutoRefresh(() => refreshPorts(), { enabled: connected, interval: 10_000, minGap: 3_000 });

  const rows = portRows(forwards, listeners);
  const reverse = reverseForwards(forwards);
  const guest = parsePort(guestPort);
  const host = hostPort.trim() ? parsePort(hostPort) : null;
  const canAdd = guest != null && (direction === "local" ? hostPort.trim() === "" || host != null : host != null);

  async function run(key: string, change: () => Promise<ForwardView[]>) {
    setBusy(key);
    await changePorts(change);
    setBusy(null);
  }

  async function add() {
    if (guest == null) return;
    setBusy("add");
    const ok = await changePorts(() => portsIpc.add(direction, guest, host, null));
    setBusy(null);
    if (ok) {
      setGuestPort("");
      setHostPort("");
    }
  }

  const actions = (forward: ForwardView | null, port: number) => {
    const url = forwardUrl(forward);
    return (
      <>
        {forwardStatus(forward) && <SettingStatus tone={forwardStatus(forward)!.tone}>{forwardStatus(forward)!.text}</SettingStatus>}
        {url && <Button size="compact-xs" variant="default" onClick={() => void machineIpc.fix({ kind: "openUrl", url })}>Open</Button>}
        {url && <Button size="compact-xs" variant="default" onClick={() => void attempt(clipboard.write(url), "Address copied")}>Copy address</Button>}
        {forward?.state === "failed" && (
          <Button size="compact-xs" variant="default" loading={busy === `retry:${forward.id}`} onClick={() => void run(`retry:${forward.id}`, () => portsIpc.retry(forward.id))}>Retry</Button>
        )}
        {forward ? (
          <Button size="compact-xs" variant="subtle" color="gray" loading={busy === `remove:${forward.id}`}
            onClick={() => void run(`remove:${forward.id}`, () => portsIpc.remove(forward.id))}>Stop forwarding</Button>
        ) : (
          <Button size="compact-xs" loading={busy === `add:${port}`} disabled={!connected}
            onClick={() => void run(`add:${port}`, () => portsIpc.add("local", port, null, null))}>Forward</Button>
        )}
      </>
    );
  };

  return (
    <SettingsPage title="Ports" subtitle="Forwarded ports stay saved and come back after the machine reconnects. Both directions listen on loopback only.">
      {error && <p className="callout bad mt-0 mb-4" role="alert">{error}</p>}
      {!connected && <p className="m-0 mb-4 text-sm text-muted" role="status">Start the machine to see its ports and run saved forwards.</p>}

      <SettingGroup title="Machine ports on this computer">
        {rows.length === 0 && (
          <SettingRow label={loading ? "Looking for listening ports…" : "No listening ports"}
            hint="Servers you start in the machine appear here. Forward one to open it on this computer." />
        )}
        {rows.map((row) => (
          <SettingRow key={row.key}
            label={<span>Port {row.guestPort}{row.forward?.address ? <span className="font-normal text-muted"> → {row.forward.address}</span> : null}</span>}
            hint={[row.process, row.guestAddress ? `listening on ${row.guestAddress}` : row.forward ? "not listening in the machine now" : null].filter(Boolean).join(" · ") || undefined}>
            {actions(row.forward, row.guestPort)}
          </SettingRow>
        ))}
      </SettingGroup>

      <SettingGroup title="This computer's ports in the machine">
        {reverse.length === 0 && (
          <SettingRow label="None" hint="Add a reverse forward to reach a server on this computer from inside the machine." />
        )}
        {reverse.map((forward) => (
          <SettingRow key={forward.id} label={`Machine port ${forward.guestPort} → this computer's ${forward.hostPort}`}
            hint={forward.address ?? undefined}>
            {actions(forward, forward.guestPort)}
          </SettingRow>
        ))}
      </SettingGroup>

      <SettingGroup title="Add a forward">
        <SettingRow label="Direction" hint={direction === "local"
          ? "A machine port opens on this computer, on the same number when it is free."
          : "A port on this computer opens inside the machine."}>
          <SegmentedControl size="xs" value={direction} onChange={(value) => setDirection(value as Direction)}
            data={[{ value: "local", label: "Machine to this computer" }, { value: "reverse", label: "This computer to machine" }]} />
        </SettingRow>
        <SettingRow label="Ports" hint={direction === "local" ? "Leave this computer's port empty to use the same number." : "Both ports are required."}>
          <TextInput size="xs" w={110} aria-label="Machine port" placeholder="Machine port" value={guestPort} onChange={(event) => setGuestPort(event.currentTarget.value)} />
          <TextInput size="xs" w={140} aria-label="This computer's port" placeholder="This computer's port" value={hostPort} onChange={(event) => setHostPort(event.currentTarget.value)} />
          <Button size="xs" disabled={!canAdd || !connected} loading={busy === "add"} onClick={() => void add()}>Add forward</Button>
        </SettingRow>
      </SettingGroup>
    </SettingsPage>
  );
}
