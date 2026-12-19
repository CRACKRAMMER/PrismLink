import { useRef, type CSSProperties, type ReactNode } from "react";
import {
  Checkbox as PrismCheckbox,
  Dialog,
  Switch as PrismSwitch,
  type CheckboxProps,
} from "@crackrammer/prism-design-react";

export { Button, Card, Input, Select, Slider, Textarea, Progress } from "@crackrammer/prism-design-react";

// The settings rows already own the label and its hit area. Keep the input as their direct child.
export function Switch(props: Omit<CheckboxProps, "indeterminate" | "wrapLabel" | "label">) {
  return <PrismSwitch {...props} wrapLabel={false} />;
}

export function Checkbox(props: Omit<CheckboxProps, "wrapLabel" | "label">) {
  return <PrismCheckbox {...props} wrapLabel={false} />;
}

interface ModalProps {
  open: boolean;
  onClose: () => void;
  label: string;
  drawer?: boolean;
  dismissOutside?: boolean;
  style?: CSSProperties;
  children: ReactNode;
}

// Keep the native top layer and the existing header, forms and actions.
export function Modal({ open, onClose, label, drawer, dismissOutside = true, style, children }: ModalProps) {
  // A drag that starts inside the drawer and ends on its backdrop must not discard edits.
  const backdropDown = useRef(false);
  return (
    <Dialog.Root
      open={open}
      beforeClose={(reason) => reason !== "outside" || (dismissOutside && (!drawer || backdropDown.current))}
      onOpenChange={(next) => {
        if (!next) onClose();
      }}
    >
      <Dialog.Content
        placement={drawer ? "right" : "center"}
        className={drawer ? "pl-dialog pl-drawer" : "pl-dialog"}
        aria-label={label}
        onPointerDownCapture={(event) => {
          if (!drawer) return;
          const rect = event.currentTarget.getBoundingClientRect();
          const { clientX: x, clientY: y } = event;
          backdropDown.current = x < rect.left || x > rect.right || y < rect.top || y > rect.bottom;
        }}
        style={style}
      >
        {children}
      </Dialog.Content>
    </Dialog.Root>
  );
}
