import React, { Suspense } from "react";
import { createRoot } from "react-dom/client";
import "@prismlink/ui/tokens.css";
import { PrismUiProvider, ToastProvider } from "@prismlink/ui";

const LazyApp = React.lazy(() => import("./App").then((m) => ({ default: m.App })));
const LazyClipboardPopupApp = React.lazy(() =>
  import("./ClipboardPopupApp").then((m) => ({ default: m.ClipboardPopupApp })),
);

const isClipboardPopup =
  typeof window !== "undefined" && window.location.hash === "#clipboard-popup";

const rootEl = document.getElementById("root");
if (rootEl) {
  createRoot(rootEl).render(
    <React.StrictMode>
      <PrismUiProvider>
        <Suspense fallback={null}>
          {isClipboardPopup ? (
            <LazyClipboardPopupApp />
          ) : (
            <ToastProvider>
              <LazyApp />
            </ToastProvider>
          )}
        </Suspense>
      </PrismUiProvider>
    </React.StrictMode>,
  );
}
