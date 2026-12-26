import React from "react";
import { Button } from "@prismlink/ui";
import type { NavPage } from "../utils/nav";
import type { NavItemDef } from "./AppSidebar";

export const MobileBottomNav: React.FC<{
  zh: boolean;
  page: NavPage;
  setPage: (p: NavPage) => void;
  navItems: NavItemDef[];
}> = ({ zh, page, setPage, navItems }) => (
  <nav aria-label={zh ? "移动底部导航" : "Mobile navigation"} className="pl-mobile-bottom-nav">
    {navItems.map(({ id, label, Icon }) => {
      const active = page === id;
      return (
        <Button
          key={id}
          type="button"
          className="pl-btn pl-btn-ghost"
          aria-current={active ? "page" : undefined}
          onClick={() => setPage(id)}
          style={{
            flexDirection: "column",
            gap: "3px",
            padding: "6px 4px",
            fontSize: "11px",
            fontWeight: active ? 600 : 500,
            color: active ? "var(--accent-text)" : "var(--text-muted)",
            background: active ? "var(--accent-soft)" : "transparent",
          }}
        >
          <Icon size={17} />
          <span>{label}</span>
        </Button>
      );
    })}
  </nav>
);
