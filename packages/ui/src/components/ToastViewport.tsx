import { Toast } from "@crackrammer/prism-design-react";
import { Button } from "../controls";
import React, {
  createContext,
  useCallback,
  useContext,
  useEffect,
  useMemo,
  useRef,
  useState,
} from "react";
import {
  AlertTriangle,
  Check,
  CheckCircle2,
  ChevronDown,
  ChevronUp,
  Copy,
  Info,
  X,
  XCircle,
} from "lucide-react";
import { usePrismUi } from "../i18n";
import type { HumanErrorGuide, ToastPosition } from "../types";

export type ToastTone = "info" | "success" | "warn" | "error";

export interface ToastAction {
  label: string;
  onClick: () => void;
  primary?: boolean;
}

export interface ToastInput {
  /** Optional stable ID to deduplicate/replace an existing toast in-place. */
  id?: string;
  tone?: ToastTone;
  title?: string;
  message?: string;
  guide?: HumanErrorGuide;
  onGuidePrimaryAction?: (kind: NonNullable<HumanErrorGuide["primaryActionKind"]>) => void;
  action?: ToastAction;
  /** Override auto-dismiss seconds for this toast (`0` = manual dismiss / sticky). */
  durationSecs?: number;
  /** Force sticky (never auto-dismiss until user closes). */
  sticky?: boolean;
}

export interface ToastItem extends ToastInput {
  id: string;
  tone: ToastTone;
  createdAt: number;
}

export interface ToastContextValue {
  hasProvider: boolean;
  pushToast: (input: ToastInput) => string;
  dismissToast: (id: string) => void;
  clearToasts: () => void;
  setPosition: (pos: ToastPosition) => void;
  setDurationSecs: (secs: number) => void;
  configure: (opts: { position?: ToastPosition; durationSecs?: number }) => void;
}

interface ToastViewportState {
  toasts: ToastItem[];
  position: ToastPosition;
  durationSecs: number;
}

const STORAGE_KEY = "prismlink-toast-prefs-v1";
const MAX_VISIBLE_TOASTS = 5;

export function normalizeToastPosition(raw: unknown): ToastPosition {
  return raw === "bottom_right" ? "bottom_right" : "top_right";
}

export function normalizeToastDurationSecs(raw: unknown): number {
  const n = Number(raw);
  if (!Number.isFinite(n)) return 5;
  return Math.max(0, Math.min(30, Math.round(n)));
}

export function upsertToastList(
  prev: ToastItem[],
  nextItem: ToastItem,
  maxVisible = MAX_VISIBLE_TOASTS,
): ToastItem[] {
  const filtered = prev.filter((item) => item.id !== nextItem.id);
  const next = [...filtered, nextItem];
  if (next.length > maxVisible) {
    const idx = next.findIndex((item) => !item.sticky);
    next.splice(idx >= 0 ? idx : 0, 1);
  }
  return next;
}

function loadStoredToastPrefs(): { position: ToastPosition; durationSecs: number } {
  if (typeof window === "undefined") {
    return { position: "top_right", durationSecs: 5 };
  }
  try {
    const raw = window.localStorage.getItem(STORAGE_KEY);
    if (raw) {
      const parsed = JSON.parse(raw) as { position?: unknown; durationSecs?: unknown };
      return {
        position: normalizeToastPosition(parsed.position),
        durationSecs: normalizeToastDurationSecs(parsed.durationSecs),
      };
    }
  } catch {
    // ignore storage errors
  }
  return { position: "top_right", durationSecs: 5 };
}

const NOOP_TOAST_CTX: ToastContextValue = {
  hasProvider: false,
  pushToast: (input) => input.id ?? "noop",
  dismissToast: () => {},
  clearToasts: () => {},
  setPosition: () => {},
  setDurationSecs: () => {},
  configure: () => {},
};

const ToastContext = createContext<ToastContextValue>(NOOP_TOAST_CTX);
const ToastStateContext = createContext<ToastViewportState>({
  toasts: [],
  position: "top_right",
  durationSecs: 5,
});

export function useToast(): ToastContextValue {
  return useContext(ToastContext);
}

export interface ToastProviderProps {
  children: React.ReactNode;
  initialPosition?: ToastPosition;
  initialDurationSecs?: number;
}

export const ToastProvider: React.FC<ToastProviderProps> = ({
  children,
  initialPosition,
  initialDurationSecs,
}) => {
  const stored = useMemo(() => loadStoredToastPrefs(), []);
  const [position, setPositionState] = useState<ToastPosition>(
    initialPosition ? normalizeToastPosition(initialPosition) : stored.position,
  );
  const [durationSecs, setDurationSecsState] = useState<number>(
    typeof initialDurationSecs === "number"
      ? normalizeToastDurationSecs(initialDurationSecs)
      : stored.durationSecs,
  );
  const [toasts, setToasts] = useState<ToastItem[]>([]);
  const seqRef = useRef(0);
  const prefsRef = useRef<{ position: ToastPosition; durationSecs: number }>({
    position,
    durationSecs,
  });
  prefsRef.current = { position, durationSecs };

  const persistPrefs = useCallback((pos: ToastPosition, secs: number) => {
    if (typeof window === "undefined") return;
    try {
      window.localStorage.setItem(
        STORAGE_KEY,
        JSON.stringify({ position: pos, durationSecs: secs }),
      );
    } catch {
      // ignore storage errors
    }
  }, []);

  const setPosition = useCallback(
    (pos: ToastPosition) => {
      const norm = normalizeToastPosition(pos);
      if (prefsRef.current.position === norm) return;
      prefsRef.current = { ...prefsRef.current, position: norm };
      setPositionState(norm);
      persistPrefs(norm, prefsRef.current.durationSecs);
    },
    [persistPrefs],
  );

  const setDurationSecs = useCallback(
    (secs: number) => {
      const norm = normalizeToastDurationSecs(secs);
      if (prefsRef.current.durationSecs === norm) return;
      prefsRef.current = { ...prefsRef.current, durationSecs: norm };
      setDurationSecsState(norm);
      persistPrefs(prefsRef.current.position, norm);
    },
    [persistPrefs],
  );

  const configure = useCallback(
    (opts: { position?: ToastPosition; durationSecs?: number }) => {
      const cur = prefsRef.current;
      const nextPos =
        opts.position !== undefined ? normalizeToastPosition(opts.position) : cur.position;
      const nextSecs =
        opts.durationSecs !== undefined
          ? normalizeToastDurationSecs(opts.durationSecs)
          : cur.durationSecs;
      if (nextPos === cur.position && nextSecs === cur.durationSecs) return;
      prefsRef.current = { position: nextPos, durationSecs: nextSecs };
      if (nextPos !== cur.position) setPositionState(nextPos);
      if (nextSecs !== cur.durationSecs) setDurationSecsState(nextSecs);
      persistPrefs(nextPos, nextSecs);
    },
    [persistPrefs],
  );

  const dismissToast = useCallback((id: string) => {
    setToasts((prev) => prev.filter((item) => item.id !== id));
  }, []);

  const clearToasts = useCallback(() => {
    setToasts([]);
  }, []);

  const pushToast = useCallback((input: ToastInput): string => {
    const id = input.id ?? `pl-toast-${++seqRef.current}`;
    const inferredTone: ToastTone =
      input.tone ??
      (input.guide ? (input.guide.severity === "warn" ? "warn" : "error") : "info");
    const nextItem: ToastItem = {
      ...input,
      id,
      tone: inferredTone,
      createdAt: Date.now(),
    };
    setToasts((prev) => upsertToastList(prev, nextItem, MAX_VISIBLE_TOASTS));
    return id;
  }, []);

  // Referentially stable actions context: pushing/dismissing toasts NEVER re-renders consumers!
  const actionsValue = useMemo<ToastContextValue>(
    () => ({
      hasProvider: true,
      pushToast,
      dismissToast,
      clearToasts,
      setPosition,
      setDurationSecs,
      configure,
    }),
    [clearToasts, configure, dismissToast, pushToast, setDurationSecs, setPosition],
  );

  const stateValue = useMemo<ToastViewportState>(
    () => ({ toasts, position, durationSecs }),
    [durationSecs, position, toasts],
  );

  return (
    <ToastContext.Provider value={actionsValue}>
      <ToastStateContext.Provider value={stateValue}>
        {children}
        <ToastViewport />
      </ToastStateContext.Provider>
    </ToastContext.Provider>
  );
};

function toastCopy(toast: ToastItem) {
  return {
    title: toast.title ?? toast.guide?.title,
    body: toast.message ?? toast.guide?.summary,
  };
}

// Screen readers can miss a live region inserted together with its message.
// Keep the regions mounted, separate from the visual stack and its buttons.
const ToastAnnouncements: React.FC<{ toasts: ToastItem[] }> = ({ toasts }) => {
  const previous = useRef<ToastItem[]>([]);
  const polite = useRef<HTMLDivElement>(null);
  const urgent = useRef<HTMLDivElement>(null);

  useEffect(() => {
    const changed = toasts.filter(item => !previous.current.includes(item));
    const removed = previous.current.filter(item => !toasts.includes(item));
    previous.current = toasts;
    for (const [region, isError] of [[polite, false], [urgent, true]] as const) {
      const matches = (item: ToastItem) => (item.tone === "error") === isError;
      const messages = changed
        .filter(matches)
        .map(item => {
          const { title, body } = toastCopy(item);
          return [title, body].filter(Boolean).join(" — ");
        })
        .filter(Boolean);
      // A fresh text node also announces consecutive, identical failures.
      if (messages.length) region.current?.replaceChildren(messages.join("\n"));
      else if (removed.some(matches)) region.current?.replaceChildren();
    }
  }, [toasts]);

  return (
    <div className="pl-toast-announcements">
      <div ref={polite} role="status" aria-live="polite" aria-atomic="true" />
      <div ref={urgent} role="alert" aria-live="assertive" aria-atomic="true" />
    </div>
  );
};

interface ToastCardProps {
  toast: ToastItem;
  defaultDurationSecs: number;
  onDismiss: (id: string) => void;
}

const ToastCard: React.FC<ToastCardProps> = ({ toast, defaultDurationSecs, onDismiss }) => {
  const { locale, t } = usePrismUi();
  const zh = locale === "zh-CN";
  const [hovered, setHovered] = useState(false);
  const [focused, setFocused] = useState(false);
  const paused = hovered || focused;
  const [detailsOpen, setDetailsOpen] = useState(false);
  const [copied, setCopied] = useState(false);

  const effectiveSecs = toast.sticky
    ? 0
    : typeof toast.durationSecs === "number"
      ? normalizeToastDurationSecs(toast.durationSecs)
      : defaultDurationSecs;

  const totalMs = effectiveSecs > 0 ? effectiveSecs * 1000 : 0;
  const remainingRef = useRef<number>(totalMs);
  const startedAtRef = useRef<number>(0);

  // Reset countdown whenever this toast ID is refreshed/updated or duration preference changes.
  useEffect(() => {
    remainingRef.current = totalMs;
  }, [toast.createdAt, totalMs]);

  const timerActive = totalMs > 0 && !paused && !detailsOpen;

  useEffect(() => {
    if (!timerActive) return;
    if (remainingRef.current <= 0) {
      onDismiss(toast.id);
      return;
    }
    startedAtRef.current = Date.now();
    const timer = window.setTimeout(() => {
      onDismiss(toast.id);
    }, remainingRef.current);
    return () => {
      window.clearTimeout(timer);
      const elapsed = Math.max(0, Date.now() - startedAtRef.current);
      remainingRef.current = Math.max(0, remainingRef.current - elapsed);
    };
  }, [onDismiss, timerActive, toast.createdAt, toast.id, totalMs]);

  const guide = toast.guide;
  const { title, body } = toastCopy(toast);
  const hasGuideDetails = Boolean(
    guide && (guide.fixSteps.length > 0 || (guide.fixCommand && guide.fixCommand.trim().length > 0)),
  );

  const toneIcon =
    toast.tone === "success" ? (
      <CheckCircle2 size={16} aria-hidden="true" />
    ) : toast.tone === "warn" ? (
      <AlertTriangle size={16} aria-hidden="true" />
    ) : toast.tone === "error" ? (
      <XCircle size={16} aria-hidden="true" />
    ) : (
      <Info size={16} aria-hidden="true" />
    );

  const handleCopyCommand = async () => {
    if (!guide?.fixCommand) return;
    try {
      await navigator.clipboard.writeText(guide.fixCommand);
      setCopied(true);
      window.setTimeout(() => setCopied(false), 1800);
    } catch {
      // ignore clipboard error
    }
  };

  return (
    <article
      className={`pl-toast pl-toast-${toast.tone}`}
      data-toast-id={toast.id}
      data-paused={paused || detailsOpen ? "true" : "false"}
      onMouseEnter={() => setHovered(true)}
      onMouseLeave={() => setHovered(false)}
      onFocus={() => setFocused(true)}
      onBlur={(event) => {
        if (!event.currentTarget.contains(event.relatedTarget)) setFocused(false);
      }}
    >
      <div className="pl-toast-header">
        <span className={`pl-toast-icon pl-toast-icon-${toast.tone}`}>{toneIcon}</span>
        <div className="pl-toast-copy">
          {title && <div className="pl-toast-title">{title}</div>}
          {body && <div className="pl-toast-body">{body}</div>}
        </div>
        <Button
          type="button"
          className="pl-btn pl-btn-ghost pl-toast-close"
          aria-label={t("common.close")}
          onClick={() => onDismiss(toast.id)}
        >
          <X size={14} aria-hidden="true" />
        </Button>
      </div>

      {(toast.action ||
        (guide?.primaryActionLabel && guide.primaryActionKind && toast.onGuidePrimaryAction) ||
        hasGuideDetails) && (
        <div className="pl-toast-actions">
          {toast.action && (
            <Button
              type="button"
              className={toast.action.primary ? "pl-btn pl-btn-primary pl-toast-btn" : "pl-btn pl-toast-btn"}
              onClick={() => {
                toast.action?.onClick();
                onDismiss(toast.id);
              }}
            >
              {toast.action.label}
            </Button>
          )}
          {guide?.primaryActionLabel && guide.primaryActionKind && toast.onGuidePrimaryAction && (
            <Button
              type="button"
              className="pl-btn pl-btn-primary pl-toast-btn"
              onClick={() => {
                toast.onGuidePrimaryAction?.(guide.primaryActionKind!);
                onDismiss(toast.id);
              }}
            >
              {guide.primaryActionLabel}
            </Button>
          )}
          {hasGuideDetails && (
            <Button
              type="button"
              className="pl-btn pl-btn-ghost pl-toast-btn"
              aria-expanded={detailsOpen}
              onClick={() => setDetailsOpen((prev) => !prev)}
            >
              <span>{detailsOpen ? (zh ? "收起排查" : "Hide Steps") : zh ? "排查步骤" : "Troubleshoot"}</span>
              {detailsOpen ? <ChevronUp size={13} aria-hidden="true" /> : <ChevronDown size={13} aria-hidden="true" />}
            </Button>
          )}
        </div>
      )}

      {detailsOpen && guide && (
        <div className="pl-toast-details">
          {guide.fixSteps.length > 0 && (
            <ul className="pl-toast-steps">
              {guide.fixSteps.map((step, idx) => (
                <li key={idx}>{step}</li>
              ))}
            </ul>
          )}
          {guide.fixCommand && (
            <div className="pl-toast-cmd">
              <code className="font-mono">{guide.fixCommand}</code>
              <Button
                type="button"
                className="pl-btn pl-toast-btn"
                aria-label={t("admin.health.copy_cmd")}
                onClick={() => void handleCopyCommand()}
              >
                {copied ? <Check size={12} aria-hidden="true" /> : <Copy size={12} aria-hidden="true" />}
                <span>{copied ? t("admin.pin.copied") : t("admin.health.copy_cmd")}</span>
              </Button>
            </div>
          )}
        </div>
      )}

      {totalMs > 0 && (
        <div className="pl-toast-progress-track" aria-hidden="true">
          <div
            key={`${toast.id}-${toast.createdAt}-${totalMs}`}
            className="pl-toast-progress-bar"
            style={{
              animationDuration: `${totalMs}ms`,
              animationPlayState: paused || detailsOpen ? "paused" : "running",
            }}
          />
        </div>
      )}
    </article>
  );
};

export const ToastViewport: React.FC = () => {
  const { dismissToast } = useToast();
  const { toasts, position, durationSecs } = useContext(ToastStateContext);

  const ordered = position === "bottom_right" ? toasts : [...toasts].reverse();

  return (
    <>
      <ToastAnnouncements toasts={toasts} />
      {ordered.length > 0 && (
        <Toast.Viewport position={position === "bottom_right" ? "bottom-end" : "top-end"}>
          {ordered.map((item) => (
            <ToastCard
              key={item.id}
              toast={item}
              defaultDurationSecs={durationSecs}
              onDismiss={dismissToast}
            />
          ))}
        </Toast.Viewport>
      )}
    </>
  );
};
