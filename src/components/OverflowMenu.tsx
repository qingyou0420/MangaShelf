import { MoreHorizontal } from "lucide-react";
import {
  Fragment,
  useCallback,
  useEffect,
  useLayoutEffect,
  useRef,
  useState,
} from "react";
import { createPortal } from "react-dom";

export interface OverflowMenuItem {
  id: string;
  label: string;
  hidden?: boolean;
  disabled?: boolean;
  danger?: boolean;
  dividerBefore?: boolean;
  onSelect: () => void;
}

interface OverflowMenuProps {
  label?: string;
  items: OverflowMenuItem[];
}

interface PanelPosition {
  top: number;
  left: number;
}

const VIEWPORT_PADDING = 12;
const TRIGGER_GAP = 6;

export function OverflowMenu({
  label = "更多操作",
  items,
}: OverflowMenuProps) {
  const [open, setOpen] = useState(false);
  const [position, setPosition] = useState<PanelPosition | null>(null);
  const rootRef = useRef<HTMLDivElement>(null);
  const triggerRef = useRef<HTMLButtonElement>(null);
  const panelRef = useRef<HTMLDivElement>(null);
  const visible = items.filter((item) => !item.hidden);

  const updatePosition = useCallback(() => {
    const trigger = triggerRef.current;
    if (!trigger) {
      return;
    }
    const triggerRect = trigger.getBoundingClientRect();
    const panelRect = panelRef.current?.getBoundingClientRect();
    const panelWidth = panelRect?.width || 220;
    const panelHeight = panelRect?.height || 0;
    const viewportWidth = window.innerWidth;
    const viewportHeight = window.innerHeight;

    let left = triggerRect.left;
    if (left + panelWidth > viewportWidth - VIEWPORT_PADDING) {
      left = triggerRect.right - panelWidth;
    }
    left = Math.max(
      VIEWPORT_PADDING,
      Math.min(left, Math.max(VIEWPORT_PADDING, viewportWidth - panelWidth - VIEWPORT_PADDING)),
    );

    let top = triggerRect.bottom + TRIGGER_GAP;
    if (
      panelHeight > 0 &&
      top + panelHeight > viewportHeight - VIEWPORT_PADDING &&
      triggerRect.top - TRIGGER_GAP - panelHeight >= VIEWPORT_PADDING
    ) {
      top = triggerRect.top - TRIGGER_GAP - panelHeight;
    } else if (panelHeight > 0 && top + panelHeight > viewportHeight - VIEWPORT_PADDING) {
      top = Math.max(VIEWPORT_PADDING, viewportHeight - panelHeight - VIEWPORT_PADDING);
    }

    setPosition({ top, left });
  }, []);

  useLayoutEffect(() => {
    if (!open) {
      setPosition(null);
      return;
    }
    updatePosition();
  }, [open, visible.length, updatePosition]);

  useEffect(() => {
    if (!open) {
      return;
    }
    function onPointer(event: MouseEvent) {
      const target = event.target as Node;
      if (
        !rootRef.current?.contains(target) &&
        !panelRef.current?.contains(target)
      ) {
        setOpen(false);
      }
    }
    function onKey(event: KeyboardEvent) {
      if (event.key === "Escape") {
        setOpen(false);
      }
    }
    function onReposition() {
      updatePosition();
    }
    window.addEventListener("mousedown", onPointer);
    window.addEventListener("keydown", onKey);
    window.addEventListener("resize", onReposition);
    window.addEventListener("scroll", onReposition, true);
    return () => {
      window.removeEventListener("mousedown", onPointer);
      window.removeEventListener("keydown", onKey);
      window.removeEventListener("resize", onReposition);
      window.removeEventListener("scroll", onReposition, true);
    };
  }, [open, updatePosition]);

  if (visible.length === 0) {
    return null;
  }

  const portalTarget =
    (rootRef.current?.closest(".app-shell") as HTMLElement | null) ??
    (typeof document !== "undefined" ? document.body : null);

  const panelNode = open ? (
    <div
      ref={panelRef}
      className="overflow-menu-panel"
      role="menu"
      style={
        position
          ? { top: `${position.top}px`, left: `${position.left}px` }
          : { top: "-9999px", left: "-9999px", visibility: "hidden" }
      }
    >
      {visible.map((item, index) => (
        <Fragment key={item.id}>
          {item.dividerBefore && index > 0 && (
            <div className="overflow-menu-divider" role="separator" />
          )}
          <button
            type="button"
            role="menuitem"
            className={
              item.danger ? "overflow-menu-item danger" : "overflow-menu-item"
            }
            disabled={item.disabled}
            onClick={() => {
              if (item.disabled) {
                return;
              }
              setOpen(false);
              item.onSelect();
            }}
          >
            {item.label}
          </button>
        </Fragment>
      ))}
    </div>
  ) : null;

  return (
    <div className="overflow-menu" ref={rootRef}>
      <button
        ref={triggerRef}
        type="button"
        className={open ? "icon-action active" : "icon-action"}
        aria-label={label}
        aria-haspopup="menu"
        aria-expanded={open}
        onClick={() => setOpen((current) => !current)}
      >
        <MoreHorizontal size={16} />
      </button>
      {panelNode && portalTarget ? createPortal(panelNode, portalTarget) : panelNode}
    </div>
  );
}
