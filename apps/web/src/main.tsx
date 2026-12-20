import React from "react";
import { createRoot } from "react-dom/client";
import "@prismlink/ui/tokens.css";
import "./web.css";
import { PrismUiProvider, ToastProvider } from "@prismlink/ui";
import { App } from "./App";

const rootEl = document.getElementById("root");
if (rootEl) {
  createRoot(rootEl).render(
    <React.StrictMode>
      <PrismUiProvider>
        <ToastProvider>
          <App />
        </ToastProvider>
      </PrismUiProvider>
    </React.StrictMode>,
  );
}
