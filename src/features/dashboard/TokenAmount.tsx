import { useLayoutEffect, useRef } from "react";
import type { Quantity } from "./stats-summary";

const number = new Intl.NumberFormat("zh-CN");
const wan = 10_000n;
const yi = 100_000_000n;

export const exactAmount = (q: Quantity) => q.n ? number.format(q.tokens) : "—";

// Keep the calculation in integers, including the carry from 9,999.995 万.
function compact(value: bigint) {
  const unit = value + wan / 200n >= yi ? yi : wan;
  const hundredths = (value * 100n + unit / 2n) / unit;
  const fraction = String(hundredths % 100n).padStart(2, "0").replace(/0+$/, "");
  return number.format(hundredths / 100n) + (fraction ? "." + fraction : "") + (unit === yi ? "亿" : "万");
}

export function tokenAmount(value: bigint | null, inButton = false) {
  if (value === null) return "—";
  const exact = number.format(value);
  if (value < wan) return exact;
  return <span className="token-amount" data-exact={exact} aria-label={exact + " Token"}
    tabIndex={inButton ? undefined : 0}>{compact(value)}</span>;
}

export const amount = (q: Quantity, inButton = false) => tokenAmount(q.n ? q.tokens : null, inButton);

// Share one hint outside scrolling tables so it never changes column widths.
export function TokenHint() {
  const ref = useRef<HTMLSpanElement>(null);
  useLayoutEffect(() => {
    const tip = ref.current;
    if (!tip?.parentElement) return;
    const root = tip.parentElement;
    let anchor: HTMLElement | null = null;
    const hide = () => {
      anchor = null;
      tip.hidden = true;
      tip.textContent = "";
    };
    const show = (event: Event) => {
      if (!(event.target instanceof HTMLElement)) return;
      const el = event.type === "focusin" && event.target.matches("button.overview-source, .flow-node")
        ? event.target.querySelector<HTMLElement>(".token-amount")
        : event.target.closest<HTMLElement>(".token-amount");
      if (!el?.dataset.exact) return;
      anchor = el;
      const box = el.getBoundingClientRect();
      tip.textContent = el.dataset.exact + " Token";
      tip.hidden = false;
      const { width, height } = tip.getBoundingClientRect();
      const center = box.left + (box.width - width) / 2;
      tip.style.left = Math.max(8, Math.min(center, document.documentElement.clientWidth - width - 8)) + "px";
      const below = box.bottom + 6;
      tip.style.top = (below + height + 8 <= window.innerHeight ? below : box.top - height - 6) + "px";
    };
    const leave = (event: Event) => {
      if (event.target instanceof Element && anchor && event.target.contains(anchor)) hide();
    };
    const escape = (event: KeyboardEvent) => {
      if (event.key === "Escape" && anchor) hide();
    };
    root.addEventListener("mouseover", show);
    root.addEventListener("mouseout", leave);
    root.addEventListener("focusin", show);
    root.addEventListener("focusout", leave);
    window.addEventListener("keydown", escape);
    window.addEventListener("scroll", hide, true);
    window.addEventListener("resize", hide);
    window.addEventListener("blur", hide);
    return () => {
      hide();
      root.removeEventListener("mouseover", show);
      root.removeEventListener("mouseout", leave);
      root.removeEventListener("focusin", show);
      root.removeEventListener("focusout", leave);
      window.removeEventListener("keydown", escape);
      window.removeEventListener("scroll", hide, true);
      window.removeEventListener("resize", hide);
      window.removeEventListener("blur", hide);
    };
  });
  return <span ref={ref} className="token-hint" role="tooltip" hidden />;
}
