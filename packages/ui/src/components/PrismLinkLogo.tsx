import React, { useId } from "react";

export interface PrismLinkLogoProps {
  size?: number;
  className?: string;
}

/**
 * Original PrismLink emblem — Interlocking Dual-Display Link:
 * Two precision rounded viewport frames seamlessly woven via true negative-space masks
 * (Remote Host in luminous cyan-sky, Local Client in crisp white-indigo) with a centered optical spark.
 */
export const PrismLinkLogo: React.FC<PrismLinkLogoProps> = ({ size = 28, className }) => {
  const uid = useId().replace(/[^a-zA-Z0-9_-]/g, "");
  return (
    <svg
      xmlns="http://www.w3.org/2000/svg"
      viewBox="0 0 1024 1024"
      width={size}
      height={size}
      className={className}
      style={{ display: "block", flexShrink: 0 }}
      aria-hidden="true"
    >
      <defs>
        <linearGradient id={`${uid}-bg`} x1="120" y1="64" x2="904" y2="960" gradientUnits="userSpaceOnUse">
          <stop offset="0%" stopColor="#171C30" />
          <stop offset="52%" stopColor="#101320" />
          <stop offset="100%" stopColor="#090B12" />
        </linearGradient>
        <radialGradient id={`${uid}-glow`} cx="512" cy="512" r="420" gradientUnits="userSpaceOnUse">
          <stop offset="0%" stopColor="#5E6AD2" stopOpacity="0.30" />
          <stop offset="55%" stopColor="#0EA5E9" stopOpacity="0.12" />
          <stop offset="100%" stopColor="#090B12" stopOpacity="0" />
        </radialGradient>
        <linearGradient id={`${uid}-remote`} x1="368" y1="196" x2="836" y2="588" gradientUnits="userSpaceOnUse">
          <stop offset="0%" stopColor="#67E8F9" />
          <stop offset="55%" stopColor="#38BDF8" />
          <stop offset="100%" stopColor="#0284C7" />
        </linearGradient>
        <linearGradient id={`${uid}-local`} x1="188" y1="436" x2="656" y2="828" gradientUnits="userSpaceOnUse">
          <stop offset="0%" stopColor="#FFFFFF" />
          <stop offset="48%" stopColor="#C7D2FE" />
          <stop offset="100%" stopColor="#5E6AD2" />
        </linearGradient>
        <linearGradient id={`${uid}-spark`} x1="474" y1="474" x2="550" y2="550" gradientUnits="userSpaceOnUse">
          <stop offset="0%" stopColor="#FFFFFF" />
          <stop offset="100%" stopColor="#67E8F9" />
        </linearGradient>
        {/* True negative-space weave masks (zero dark overlay rectangles, zero gradient seam!) */}
        <mask id={`${uid}-cut-remote`}>
          <rect width="1024" height="1024" fill="#FFFFFF" />
          <rect x="280" y="388" width="180" height="112" fill="#000000" />
        </mask>
        <mask id={`${uid}-cut-local`}>
          <rect width="1024" height="1024" fill="#FFFFFF" />
          <rect x="564" y="524" width="180" height="112" fill="#000000" />
        </mask>
      </defs>

      {/* Deep Obsidian-Indigo squircle container */}
      <rect
        x="24"
        y="24"
        width="976"
        height="976"
        rx="232"
        fill={`url(#${uid}-bg)`}
        stroke="#FFFFFF"
        strokeOpacity="0.14"
        strokeWidth="20"
      />
      <rect x="24" y="24" width="976" height="976" rx="232" fill={`url(#${uid}-glow)`} />

      {/* Back-Right Remote Display Viewport (cleanly masked behind top-left weave) */}
      <rect
        x="368"
        y="204"
        width="464"
        height="376"
        rx="96"
        fill="#0EA5E9"
        fillOpacity="0.11"
        stroke={`url(#${uid}-remote)`}
        strokeWidth="64"
        mask={`url(#${uid}-cut-remote)`}
      />

      {/* Front-Left Local Display Viewport (cleanly masked behind bottom-right weave) */}
      <rect
        x="192"
        y="444"
        width="464"
        height="376"
        rx="96"
        fill="#5E6AD2"
        fillOpacity="0.13"
        stroke={`url(#${uid}-local)`}
        strokeWidth="64"
        mask={`url(#${uid}-cut-local)`}
      />

      {/* Centered crisp 4-point optical link spark in the shared viewport */}
      <path
        d="M512 474 C517 501 523 507 550 512 C523 517 517 523 512 550 C507 523 501 517 474 512 C501 507 507 501 512 474 Z"
        fill={`url(#${uid}-spark)`}
      />
    </svg>
  );
};
