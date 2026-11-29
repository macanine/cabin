import { useAutoRefresh } from "../../lib/useAutoRefresh";
import { Button } from "@mantine/core";
import { useCallback, useState } from "react";
import type { CheckStatus, SetupAction, SetupCheck } from "../../services/ipc/generated/core";
import { toIpcError } from "../../services/ipc/common";
import { appIpc } from "../../services/ipc/app";
import { runOperation } from "../../lib/operations";
import { NodePanel } from "../../components/NodePanel";
import { SettingGroup, SettingRow, SettingStatus } from "../../components/common";
import { SettingsPage } from "../SettingsView";
import { useI18n } from "../../i18n";

/** Only a check that needs the user gets a status word. */
const CHECK_STATUS: Record<CheckStatus, { tone: "warn" | "bad"; label: string } | null> = {
  ok: null, warning: { tone: "warn", label: "Needs attention" }, missing: { tone: "bad", label: "Missing" },
};

/** Facts about the installed machine that only matter when they are wrong. */
const QUIET_WHEN_OK = new Set(["os", "arch"]);

/** Runtimes and system tools inside the machine. Agents have their own tab;
 * Node.js has its own panel (versions, default, wizard). */
export function ToolsSettings() {
  const { t } = useI18n();
  const [checks, setChecks] = useState<SetupCheck[] | null>(null);
  const [busy, setBusy] = useState<string | null>(null);
  const [error, setError] = useState<string | null>(null);

  const actionLabel = (action: SetupAction): string => {
    if (action.kind === "installPython") return t("tools.installPython");
    return t("common.install");
  };

  const load = useCallback(async () => {
    try { setChecks(await appIpc.setupChecks()); setError(null); }
    catch (cause) { setError(toIpcError(cause).message); }
  }, []);

  useAutoRefresh(() => { if (!busy) return load(); }, { interval: 30_000 });

  async function run(check: SetupCheck) {
    if (!check.action) return;
    setBusy(check.id);
    await runOperation(appIpc.runSetup(check.action), `${check.label}: ${t("common.saved")}`);
    setBusy(null);
    await load();
  }

  const rows = (checks ?? []).filter(
    (check) => !check.id.startsWith("agent-") && check.id !== "node" && !(QUIET_WHEN_OK.has(check.id) && check.status === "ok"),
  );
  const todo = rows.filter((check) => check.status !== "ok").length;
  // Git and the other base packages share one install action; offer it once.
  const seen = new Set<string>();

  return (
    <SettingsPage
      title={t("tools.title")}
      subtitle={t("tools.subtitle")}
    >
      <SettingGroup title="Node.js">
        <NodePanel openSignal={0} onChanged={load} />
      </SettingGroup>
      <SettingGroup title={checks == null ? t("tools.system") : todo === 0 ? t("tools.systemReady") : t("tools.systemTodo", { count: todo })}>
        {error && <SettingRow label={<span className="text-warn" role="status">{error}</span>} />}
        {checks == null && !error && <SettingRow label={<span className="text-muted">{t("tools.checking")}</span>} />}
        {rows.map((check) => {
          const key = check.action ? JSON.stringify(check.action) : "";
          const showAction = check.action != null && !seen.has(key);
          if (check.action) seen.add(key);
          return (
            <SettingRow key={check.id} hint={check.detail} label={check.label}>
              {CHECK_STATUS[check.status] && (
                <SettingStatus tone={CHECK_STATUS[check.status]!.tone}>{CHECK_STATUS[check.status]!.label}</SettingStatus>
              )}
              {showAction && check.action ? (
                <Button size="xs" loading={busy === check.id} disabled={busy != null} onClick={() => void run(check)}>{actionLabel(check.action)}</Button>
              ) : undefined}
            </SettingRow>
          );
        })}
      </SettingGroup>
    </SettingsPage>
  );
}
