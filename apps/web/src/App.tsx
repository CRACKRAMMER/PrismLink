import React, { Suspense, lazy } from "react";

// Vite route code-splitting: keep `/` remote viewer and `/admin` host console in separate chunks.
const AdminView = lazy(() => import("./AdminView"));
const WebRemoteView = lazy(() => import("./WebRemoteView"));

export const App: React.FC = () => {
  const isAdminRoute =
    typeof window !== "undefined" &&
    (window.location.pathname === "/admin" || window.location.pathname.startsWith("/admin/"));

  return (
    <Suspense
      fallback={
        <div
          style={{
            minBlockSize: "100dvh",
            display: "grid",
            placeItems: "center",
            background: "var(--bg-canvas)",
            color: "var(--text-secondary)",
            fontSize: "13px",
          }}
        >
          PrismLink…
        </div>
      }
    >
      {isAdminRoute ? <AdminView /> : <WebRemoteView />}
    </Suspense>
  );
};
