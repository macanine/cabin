import { invokeIpc } from "./common";
import type { Direction, ForwardView, GuestListener } from "./generated/common";

export type { Direction, ForwardView, GuestListener };

/** Saved port forwards between the Mac and the machine (independent of previews). */
export const portsIpc = {
  /** Lists saved forwards, restoring any that are not running. */
  list: () => invokeIpc<ForwardView[]>("ports_list"),
  discover: () => invokeIpc<GuestListener[]>("ports_discover"),
  add: (direction: Direction, guestPort: number, hostPort: number | null, label: string | null) =>
    invokeIpc<ForwardView[]>("ports_add", { direction, guestPort, hostPort, label }),
  remove: (id: string) => invokeIpc<ForwardView[]>("ports_remove", { id }),
  retry: (id: string) => invokeIpc<ForwardView[]>("ports_retry", { id }),
};
