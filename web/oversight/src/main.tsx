import { StrictMode } from "react";
import { createRoot } from "react-dom/client";
import "./styles.css";
import { Workbench } from "./workbench";

createRoot(document.getElementById("root")!).render(
  <StrictMode>
    <Workbench />
  </StrictMode>,
);
