import React, { useEffect, useRef } from "react";
import { usePrismUi } from "../i18n";
import { parsePairUri } from "../pairUri";
import type { ParsedPairUri } from "../types";

export interface PinSixBoxProps {
  value: string;
  onChange: (next: string) => void;
  onComplete?: (pin: string) => void;
  onPairUriPasted?: (parsed: ParsedPairUri) => void;
  disabled?: boolean;
  error?: boolean;
  autoFocus?: boolean;
}

export const PinSixBox: React.FC<PinSixBoxProps> = ({
  value,
  onChange,
  onComplete,
  onPairUriPasted,
  disabled = false,
  error = false,
  autoFocus = true,
}) => {
  const { locale } = usePrismUi();
  const zh = locale === "zh-CN";
  const inputsRef = useRef<Array<HTMLInputElement | null>>([]);
  const digits = value.replace(/\D/g, "").slice(0, 6);

  useEffect(() => {
    if (autoFocus && inputsRef.current[0]) {
      inputsRef.current[0].focus();
    }
  }, [autoFocus]);

  const applyDigits = (raw: string, startIndex: number) => {
    const trimmed = raw.trim();
    if (trimmed.startsWith("prismlink://pair?")) {
      const parsed = parsePairUri(trimmed);
      if (parsed) {
        onPairUriPasted?.(parsed);
        if (parsed.pin) {
          onChange(parsed.pin);
          onComplete?.(parsed.pin);
        }
        return;
      }
    }

    const clean = trimmed.replace(/\D/g, "");
    if (!clean) return;

    if (clean.length >= 6) {
      const six = clean.slice(0, 6);
      onChange(six);
      inputsRef.current[5]?.focus();
      onComplete?.(six);
      return;
    }

    const arr = Array.from({ length: 6 }, (_, i) => digits[i] ?? "");
    for (let offset = 0; offset < clean.length && startIndex + offset < 6; offset++) {
      arr[startIndex + offset] = clean[offset];
    }
    const merged = arr.join("").slice(0, 6);
    onChange(merged);
    const nextIdx = Math.min(5, startIndex + clean.length);
    inputsRef.current[nextIdx]?.focus();
    if (merged.length === 6) {
      onComplete?.(merged);
    }
  };

  return (
    <div
      style={{
        display: "grid",
        gridTemplateColumns: "repeat(6, minmax(0, 1fr))",
        gap: "8px",
      }}
      aria-label={zh ? "6 位配对码" : "6-digit pairing PIN"}
    >
      {Array.from({ length: 6 }, (_, i) => {
        const ch = digits[i] ?? "";
        return (
          <input
            key={i}
            ref={(el) => {
              inputsRef.current[i] = el;
            }}
            className="pl-pin-cell font-mono"
            type="text"
            inputMode="numeric"
            autoFocus={autoFocus && i === 0}
            autoComplete={i === 0 ? "one-time-code" : "off"}
            maxLength={6}
            value={ch}
            disabled={disabled}
            aria-label={zh ? `配对码第 ${i + 1} 位` : `PIN digit ${i + 1}`}
            aria-invalid={error || undefined}
            onFocus={(ev) => ev.currentTarget.select()}
            onChange={(ev) => {
              const nextVal = ev.target.value;
              if (nextVal === "") {
                const arr = Array.from({ length: 6 }, (_, k) => digits[k] ?? "");
                arr[i] = "";
                onChange(arr.join(""));
                return;
              }
              if (nextVal.trim().startsWith("prismlink://pair?")) {
                applyDigits(nextVal, i);
                return;
              }
              const nextClean = nextVal.replace(/\D/g, "");
              if (!nextClean) return;
              // If user typed a single new digit into an already-occupied box, overwrite cleanly
              // instead of concatenating old+new and spilling into the next cell.
              if (ch && nextClean.length === 2) {
                const typed = nextClean[0] === ch ? nextClean[1] : nextClean[0];
                applyDigits(typed, i);
                return;
              }
              applyDigits(nextClean, i);
            }}
            onKeyDown={(ev) => {
              if (ev.key === "Backspace" && !ch && i > 0) {
                ev.preventDefault();
                const arr = Array.from({ length: 6 }, (_, k) => digits[k] ?? "");
                arr[i - 1] = "";
                onChange(arr.join(""));
                inputsRef.current[i - 1]?.focus();
              } else if (ev.key === "ArrowLeft" && i > 0) {
                ev.preventDefault();
                inputsRef.current[i - 1]?.focus();
              } else if (ev.key === "ArrowRight" && i < 5) {
                ev.preventDefault();
                inputsRef.current[i + 1]?.focus();
              }
            }}
            onPaste={(ev) => {
              ev.preventDefault();
              const pasted = ev.clipboardData.getData("text");
              applyDigits(pasted, i);
            }}
            style={{
              width: "100%",
              height: "54px",
              textAlign: "center",
              fontSize: "24px",
              fontWeight: 650,
              borderRadius: "10px",
              border: `1.5px solid ${
                error
                  ? "var(--status-danger)"
                  : ch
                    ? "var(--accent-primary)"
                    : "var(--border-strong)"
              }`,
              background: "var(--bg-input)",
              color: "var(--text-primary)",
              caretColor: "var(--accent-primary)",
            }}
          />
        );
      })}
    </div>
  );
};
