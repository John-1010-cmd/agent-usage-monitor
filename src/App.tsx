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
      <DashboardScreen dashboard={dashboard} />
    </>
  );
}
