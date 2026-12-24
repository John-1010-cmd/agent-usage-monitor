// The native adapter is present only in the macOS candidate. Serialize
// updates so a late completion cannot undo a clear or privacy change.
export type MenuDetail = {
  cost: string | null; // 10^-12 USD
  speed: string | null; // tenths of a token / second
  priced: number; timed: number; records: number; minute: number;
  content?: { timed: number; records: number; speed: string };
  estimate?: { timed: number; records: number; speed: string };
};

let pending = Promise.resolve();
export function updateMenu(busy: boolean, sources: number, output: string | null, detail?: MenuDetail) {
  if (window.location?.protocol !== "tauri:" || window.location.host !== "localhost") return pending;
  const request: { query: "localMenu"; busy: boolean; sources: number; output: string | null; detail?: MenuDetail } =
    { query: "localMenu", busy, sources, output };
  // Never forward optional metadata when the user has hidden the count.
  if (output !== null && detail) {
    const { cost, speed, priced, timed, records, minute } = detail;
    request.detail = { cost, speed, priced, timed, records, minute };
    for (const key of ["content", "estimate"] as const) {
      const timing = detail[key];
      if (!timing) continue;
      const { timed, records, speed } = timing;
      request.detail[key] = { timed, records, speed };
    }
  }
  pending = pending.then(async () => {
    await window.__TAURI__?.core?.invoke("read_dashboard", { request });
  }).catch(() => { /* Menu unavailability never interrupts a manual scan. */ });
  return pending;
}
