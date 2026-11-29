/**
 * Port forwards and guest listeners, kept outside the view so the Ports
 * panel can be reopened without losing what it last read, and so every
 * response updates one shared copy.
 */
import { useSyncExternalStore } from "react";
import { portsIpc, type ForwardView, type GuestListener } from "../services/ipc/ports";
import { toIpcError } from "../services/ipc/common";

interface PortsState {
  forwards: ForwardView[];
  listeners: GuestListener[];
  loading: boolean;
  error: string | null;
  /** Unix ms of the last listener scan. */
  scannedAt: number | null;
}

let state: PortsState = { forwards: [], listeners: [], loading: false, error: null, scannedAt: null };
const listeners = new Set<() => void>();
let inFlight: Promise<void> | null = null;

function emit(patch: Partial<PortsState>) {
  state = { ...state, ...patch };
  listeners.forEach((listener) => listener());
}

export function usePorts(): PortsState {
  return useSyncExternalStore((listener) => {
    listeners.add(listener);
    return () => listeners.delete(listener);
  }, () => state);
}

/** Read forwards (restoring stopped ones) and scan the guest's listeners. */
export function refreshPorts(): Promise<void> {
  if (inFlight) return inFlight;
  emit({ loading: true });
  inFlight = Promise.all([portsIpc.list(), portsIpc.discover().catch((cause: unknown) => {
    emit({ error: toIpcError(cause).message });
    return null;
  })])
    .then(([forwards, found]) => {
      emit({ forwards, ...(found ? { listeners: found, scannedAt: Date.now(), error: null } : {}) });
    })
    .catch((cause: unknown) => emit({ error: toIpcError(cause).message }))
    .finally(() => {
      inFlight = null;
      emit({ loading: false });
    });
  return inFlight;
}

/** Apply a mutation's answer (the full forward list) to the shared copy. */
export async function changePorts(change: () => Promise<ForwardView[]>): Promise<boolean> {
  try {
    emit({ forwards: await change(), error: null });
    return true;
  } catch (cause) {
    emit({ error: toIpcError(cause).message });
    return false;
  }
}
