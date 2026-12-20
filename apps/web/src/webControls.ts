import { useLayoutEffect, type KeyboardEvent as ReactKeyboardEvent, type RefObject } from "react";

// A bar may wrap after switching languages, resizing the window or changing text size.
export function useBarHeight(
  barRef: RefObject<HTMLElement | null>,
  targetRef: RefObject<HTMLElement | null>,
  visible = true,
) {
  useLayoutEffect(() => {
    const bar = barRef.current;
    const target = targetRef.current;
    if (!visible || !bar || !target) return;
    const update = () => target.style.setProperty("--pl-web-bar-height", `${bar.offsetHeight}px`);
    update();
    const observer = new ResizeObserver(update);
    observer.observe(bar, { box: "border-box" });
    return () => {
      observer.disconnect();
      target.style.removeProperty("--pl-web-bar-height");
    };
  }, [barRef, targetRef, visible]);
}

export function isChatSubmitKey(event: Pick<KeyboardEvent, "key" | "repeat" | "isComposing" | "keyCode">) {
  // Some IMEs end composition before dispatching their final Enter keydown.
  return event.key === "Enter" && !event.repeat && !event.isComposing && event.keyCode !== 229;
}

export function nextGroupIndex(key: string, index: number, count: number) {
  if (index < 0 || index >= count) return null;
  switch (key) {
    case "ArrowRight": return (index + 1) % count;
    case "ArrowLeft": return (index + count - 1) % count;
    case "Home": return 0;
    case "End": return count - 1;
    default: return null;
  }
}

export function onGroupKeyDown(event: ReactKeyboardEvent<HTMLDivElement>) {
  if (event.altKey || event.ctrlKey || event.metaKey || event.nativeEvent.isComposing) return;
  const items = Array.from(event.currentTarget.querySelectorAll<HTMLButtonElement>("button:enabled"));
  const index = items.findIndex(item => item === event.target);
  const next = nextGroupIndex(event.key, index, items.length);
  if (next === null) return;
  event.preventDefault();
  items[next].focus();
  // Tabs select on focus. Moving through a toolbar must never invoke a command.
  if (items[next].getAttribute("role") === "tab") items[next].click();
}

export function setToolbarTabStop(toolbar: HTMLDivElement, target: EventTarget | null) {
  const buttons = Array.from(toolbar.querySelectorAll("button"));
  const stop = buttons.find(button => !button.disabled && button === target)
    ?? buttons.find(button => !button.disabled);
  for (const button of buttons) button.tabIndex = button === stop ? 0 : -1;
}
