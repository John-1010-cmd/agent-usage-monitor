import { createContext, useContext, useEffect, useRef, useState, type ReactNode } from "react";
import { clients, type Client } from "../../lib/local-stats";
import "./source-icon.css";

type Icons = Partial<Record<Client, string>>;
const SourceImages = createContext<Icons | undefined>(undefined);

async function installedIcons(): Promise<Icons> {
  const icons: Icons = {};
  if (window.location?.protocol !== "tauri:" || window.location.host !== "localhost") return icons;
  try {
    const reply = await window.__TAURI__?.core?.invoke<unknown>("read_dashboard", {
      request: { query: "localIcons" },
    });
    if (!reply || typeof reply !== "object") return icons;
    for (const client of clients) {
      const png = (reply as Record<string, unknown>)[client];
      // Accept only bounded, 64 × 64 PNG data from the native renderer.
      if (typeof png === "string" && png.length <= 32768 && png.length % 4 === 0
          && /^iVBORw0KGgoAAAANSUhEUgAAAEAAAABA[A-Za-z0-9+/]+={0,2}$/u.test(png)) {
        icons[client] = "data:image/png;base64," + png;
      }
    }
  } catch { /* Source names stay usable even when no icons are available. */ }
  return icons;
}

export function SourceIcons({ children }: { children: ReactNode }) {
  const [icons, setIcons] = useState<Icons>();
  const request = useRef<Promise<Icons>>();
  useEffect(() => {
    let mounted = true;
    request.current ??= installedIcons();
    void request.current.then(values => { if (mounted) setIcons(values); });
    return () => { mounted = false; };
  }, []);
  return <SourceImages.Provider value={icons}>{children}</SourceImages.Provider>;
}

export function SourceIcon({ client }: { client: Client }) {
  const icons = useContext(SourceImages);
  const [failed, setFailed] = useState<string>();
  const url = icons?.[client];
  // Reserve the same space during loading without flashing a substitute logo.
  if (!url || url === failed) return <span className="source-icon" aria-hidden="true"
    data-state={icons ? "unavailable" : "loading"} />;
  return <img className="source-icon" alt="" aria-hidden="true" draggable={false}
    src={url} onError={() => setFailed(url)} />;
}
