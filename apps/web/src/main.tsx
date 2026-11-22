import React from "react";
import { createRoot } from "react-dom/client";
import "@prismlink/ui/tokens.css";
import { PrismUiProvider } from "@prismlink/ui";
import { App } from "./App";

const rootEl = document.getElementById("root");
if (rootEl) {
  createRoot(rootEl).render(
    <React.StrictMode>
      <PrismUiProvider>
        <App />
      </PrismUiProvider>
    </React.StrictMode>,
  );
}
