import { Button, TextInput } from "@mantine/core";
import { useEffect, useState } from "react";
import { SettingGroup, SettingRow, SettingStatus } from "../../components/common";
import { attempt } from "../../lib/operations";
import { machineIpc } from "../../services/ipc/app";
import { clipboard } from "../../services/ipc/dialogs";
import type { MachineDetails } from "../../services/ipc/generated/common";
import { useApp } from "../../state/store";
import { uiActions } from "../../state/ui";
import { SettingsPage } from "../SettingsView";
import { useI18n } from "../../i18n";

const SSH_ALIAS_KEY = "cabin.remote.sshAlias";

function readAlias(): string {
  try {
    return localStorage.getItem(SSH_ALIAS_KEY) || "cabin";
  } catch {
    return "cabin";
  }
}

function joinHostPath(base: string, leaf: string): string {
  const sep = base.includes("\\") ? "\\" : "/";
  return `${base.replace(/[\\/]+$/, "")}${sep}${leaf}`;
}

function parseEndpoint(endpoint: string | null | undefined, fallbackPort: number | null | undefined): { host: string; port: number } {
  if (endpoint) {
    const idx = endpoint.lastIndexOf(":");
    if (idx > 0) {
      const host = endpoint.slice(0, idx);
      const port = Number(endpoint.slice(idx + 1));
      if (host && Number.isInteger(port) && port > 0) return { host, port };
    }
  }
  return { host: "127.0.0.1", port: fallbackPort ?? 2222 };
}

function CopySnippet({ label, code, hint }: { label: string; code: string; hint?: string }) {
  const { t } = useI18n();
  const [copied, setCopied] = useState(false);

  async function copy() {
    await attempt(clipboard.write(code));
    setCopied(true);
    window.setTimeout(() => setCopied(false), 1800);
  }

  return (
    <div className="px-4 py-3.5 [&+&]:border-t [&+&]:border-line/75">
      <div className="mb-2 flex items-center justify-between gap-2">
        <div className="min-w-0">
          <strong className="text-md font-medium text-fg">{label}</strong>
          {hint && <div className="text-xs text-muted">{hint}</div>}
        </div>
        <Button
          size="compact-xs"
          variant="default"
          onClick={() => void copy()}
        >
          {copied ? t("common.copied") : t("common.copy")}
        </Button>
      </div>
      <pre className="selectable m-0 overflow-x-auto rounded-lg border border-line/70 bg-bg px-3 py-2.5 font-mono text-xs leading-relaxed text-fg">
        <code>{code}</code>
      </pre>
    </div>
  );
}

export function RemoteSettings() {
  const { t } = useI18n();
  const machine = useApp((state) => state.machine);
  const [details, setDetails] = useState<MachineDetails | null>(null);
  const [alias, setAlias] = useState<string>(readAlias);

  const installed = machine != null && machine.state !== "notInstalled";
  const running = machine?.state === "running";
  const connected = running && machine?.connection === "connected";

  useEffect(() => {
    if (!installed) {
      setDetails(null);
      return;
    }
    let active = true;
    void machineIpc.details().then(
      (value) => { if (active) setDetails(value); },
      () => { if (active) setDetails(null); },
    );
    return () => { active = false; };
  }, [installed, machine?.state, machine?.connection, machine?.sshPort]);

  const user = machine?.username ?? "dev";
  const { host, port } = parseEndpoint(details?.sshEndpoint, machine?.sshPort);
  const keyPath = details?.instancePath ? joinHostPath(details.instancePath, "id_ed25519") : "~/.cabin/instances/dev/id_ed25519";
  const safeAlias = alias.trim().replace(/\s+/g, "-") || "cabin";

  const knownHosts = details?.instancePath ? joinHostPath(details.instancePath, "known_hosts") : "~/.cabin/instances/dev/known_hosts";
  const hostAlias = `cabin-${details?.instancePath.split(/[\\/]/).filter(Boolean).pop() ?? "agent"}`;
  // The machine's host key is pinned in Cabin's own known_hosts file.
  const sshCommand = `ssh -i "${keyPath}" -o HostKeyAlias=${hostAlias} -o UserKnownHostsFile="${knownHosts}" -p ${port} ${user}@${host}`;
  const sshConfig = [
    `Host ${safeAlias}`,
    `  HostName ${host}`,
    `  Port ${port}`,
    `  User ${user}`,
    `  IdentityFile "${keyPath}"`,
    `  IdentitiesOnly yes`,
    `  HostKeyAlias ${hostAlias}`,
    `  UserKnownHostsFile "${knownHosts}"`,
    `  StrictHostKeyChecking yes`,
  ].join("\n");

  function saveAlias(next: string) {
    setAlias(next);
    try {
      localStorage.setItem(SSH_ALIAS_KEY, next.trim() || "cabin");
    } catch {
      // Ignore storage failures.
    }
  }

  async function copyInline(value: string) {
    await attempt(clipboard.write(value), t("common.copied"));
  }

  return (
    <SettingsPage title={t("remote.title")} subtitle={t("remote.subtitle")}>
      <SettingGroup title={t("remote.sshEndpointGroup")}>
        <SettingRow
          label={t("remote.sshRelay")}
          hint={connected ? t("remote.listeningDesc", { host, port }) : t("remote.stoppedDesc")}
        >
          {!connected && (
            <SettingStatus tone={installed ? "warn" : "muted"}>
              {running ? t("remote.starting") : installed ? t("remote.stopped") : t("remote.notInstalled")}
            </SettingStatus>
          )}
          {!running && installed && (
            <Button size="xs" variant="default" onClick={() => uiActions.navigate({ kind: "settings", tab: "machine" })}>
              {t("remote.openMachine")}
            </Button>
          )}
        </SettingRow>
        <SettingRow label={t("remote.endpoint")} hint={t("remote.endpointHint")}>
          <div className="flex items-center gap-2">
            <code className="selectable rounded-md bg-hover px-2 py-1 font-mono text-xs text-fg">{host}:{port}</code>
            <Button size="compact-xs" variant="default" onClick={() => void copyInline(`${host}:${port}`)}>{t("common.copy")}</Button>
          </div>
        </SettingRow>
        <SettingRow label={t("remote.username")} hint={t("remote.usernameHint")}>
          <div className="flex items-center gap-2">
            <code className="selectable rounded-md bg-hover px-2 py-1 font-mono text-xs text-fg">{user}</code>
            <Button size="compact-xs" variant="default" onClick={() => void copyInline(user)}>{t("common.copy")}</Button>
          </div>
        </SettingRow>
        <SettingRow label={t("remote.identityKey")} hint={t("remote.identityKeyHint")}>
          <div className="flex max-w-[360px] items-center gap-2">
            <code className="selectable truncate rounded-md bg-hover px-2 py-1 font-mono text-xs text-muted" title={keyPath}>{keyPath}</code>
            <Button size="compact-xs" variant="default" onClick={() => void copyInline(keyPath)}>{t("common.copy")}</Button>
          </div>
        </SettingRow>
        <SettingRow label={t("remote.hostAlias")} hint={t("remote.hostAliasHint")}>
          <TextInput
            size="xs"
            w={180}
            value={alias}
            aria-label={t("remote.hostAlias")}
            placeholder="cabin"
            onChange={(event) => saveAlias(event.currentTarget.value)}
          />
        </SettingRow>
      </SettingGroup>

      <SettingGroup title={t("remote.quickConnect")}>
        <CopySnippet
          label={t("remote.terminalCmd")}
          hint={t("remote.terminalCmdHint")}
          code={sshCommand}
        />
        <CopySnippet
          label={t("remote.sshConfigEntry")}
          hint={t("remote.sshConfigHint", { alias: safeAlias })}
          code={sshConfig}
        />
      </SettingGroup>

      <SettingGroup title={t("remote.privateNetworking")}>
        <SettingRow
          label={t("remote.wireguard")}
          hint={t("remote.wireguardHint")}
        >
          <SettingStatus>{t("common.planned")}</SettingStatus>
        </SettingRow>
        <SettingRow
          label={t("remote.meshVpn")}
          hint={t("remote.meshVpnHint")}
        >
          <SettingStatus>{t("common.planned")}</SettingStatus>
        </SettingRow>
        <SettingRow
          label={t("remote.lanForward")}
          hint={t("remote.lanForwardHint")}
        >
          <SettingStatus>{t("common.planned")}</SettingStatus>
        </SettingRow>
        <SettingRow
          label={t("remote.authKeys")}
          hint={t("remote.authKeysHint")}
        >
          <SettingStatus>{t("common.planned")}</SettingStatus>
        </SettingRow>
      </SettingGroup>

      {details?.networkMode && (
        <div className="mt-2 px-1 text-xs text-faint">
          <span>{t("remote.vmNetworkMode")}: <span className="font-mono">{details.networkMode}</span></span>
        </div>
      )}
    </SettingsPage>
  );
}
