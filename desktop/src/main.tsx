import { StrictMode } from "react";
import { createRoot } from "react-dom/client";
import { UIProvider } from "@adem.rejeb/ui";
import "@adem.rejeb/ui/styles.css";
import App from "./App";
import "./styles.css";

createRoot(document.getElementById("root")!).render(
  <StrictMode>
    <UIProvider defaultTheme="system" accent="blue">
      <App />
    </UIProvider>
  </StrictMode>,
);
