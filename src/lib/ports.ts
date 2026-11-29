import type { ForwardView, GuestListener } from "../services/ipc/generated/common";

/** One row of the Ports panel: a guest listener, a saved forward, or both. */
export interface PortRow {
  key: string;
  guestPort: number;
  /** Where the guest listens (`127.0.0.1`, `0.0.0.0`, `::`), when it does. */
  guestAddress: string | null;
  process: string | null;
  forward: ForwardView | null;
}

/** Local forwards next to the listeners they serve; reverse forwards after. */
export function portRows(forwards: readonly ForwardView[], listeners: readonly GuestListener[]): PortRow[] {
  const rows: PortRow[] = [];
  const local = new Map(forwards.filter((forward) => forward.direction === "local").map((forward) => [forward.guestPort, forward]));
  for (const listener of listeners) {
    rows.push({
      key: `listener:${listener.port}`,
      guestPort: listener.port,
      guestAddress: listener.address,
      process: listener.process,
      forward: local.get(listener.port) ?? null,
    });
    local.delete(listener.port);
  }
  // Saved forwards whose server is not listening right now stay visible.
  for (const forward of local.values()) {
    rows.push({ key: `forward:${forward.id}`, guestPort: forward.guestPort, guestAddress: null, process: null, forward });
  }
  rows.sort((a, b) => a.guestPort - b.guestPort);
  return rows;
}

export function reverseForwards(forwards: readonly ForwardView[]): ForwardView[] {
  return forwards.filter((forward) => forward.direction === "reverse").sort((a, b) => a.guestPort - b.guestPort);
}

/** The status words for a row, only when they change what the user can do. */
export function forwardStatus(forward: ForwardView | null): { text: string; tone: "muted" | "warn" | "bad" } | null {
  if (!forward) return null;
  if (forward.state === "failed") return { text: forward.error ?? "Not forwarding", tone: "bad" };
  if (forward.state === "stopped") return { text: "Waits for the machine", tone: "muted" };
  if (forward.conflict) return { text: forward.conflict, tone: "warn" };
  return null;
}

/** The address to open in a browser for a local forward. */
export function forwardUrl(forward: ForwardView | null): string | null {
  if (!forward || forward.direction !== "local" || forward.state !== "active" || !forward.address) return null;
  return `http://${forward.address}/`;
}

/** A port typed by the user: 1–65535, or null. */
export function parsePort(text: string): number | null {
  const value = Number(text.trim());
  return Number.isInteger(value) && value >= 1 && value <= 65_535 ? value : null;
}
