import { StrictMode } from "react";
import { createRoot } from "react-dom/client";
import { App } from "./App";
import "./styles.css";

const container = document.getElementById("root");

if (!container) {
  throw new Error("缺少应用挂载点");
}

createRoot(container).render(
  <StrictMode>
    <App />
  </StrictMode>,
);
