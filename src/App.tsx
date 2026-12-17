import { useEffect, useState } from "react";
import { DashboardScreen } from "./features/dashboard/DashboardScreen";
import { createDashboard } from "./features/dashboard/dashboard-state";

export function App() {
  const [dashboard] = useState(createDashboard);

  useEffect(() => {
    void dashboard.refresh();
    return dashboard.cancel;
  }, [dashboard]);

  return (
    <>
      <a className="skip-link" href="#main-content">
        跳到主要内容
      </a>
      <header className="topbar">
        <div className="frame topbar-content">
          <div className="wordmark">
            <span className="app-mark" aria-hidden="true">
              <svg width="20" height="20" viewBox="0 0 20 20" focusable="false">
                <path d="M5 3.5h7l3 3.25v9.75H5V3.5Zm7 0V7h3M8 10.5h4m-4 3h4" />
              </svg>
            </span>
            <span>独立用量监控</span>
          </div>
          <span className="stage">离线 · 只读</span>
        </div>
      </header>
      <DashboardScreen dashboard={dashboard} />
    </>
  );
}
