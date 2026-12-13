import { useEffect, type RefObject } from "react";

const FOCUSABLE_SELECTOR = [
  "a[href]",
  "area[href]",
  "button:not([disabled])",
  'input:not([disabled]):not([type="hidden"])',
  "select:not([disabled])",
  "textarea:not([disabled])",
  '[tabindex]:not([tabindex="-1"])',
  '[contenteditable="true"]',
].join(", ");

const activeTrapStack: HTMLElement[] = [];

function isElementFocusable(element: HTMLElement): boolean {
  if (
    element.hasAttribute("disabled") ||
    element.hasAttribute("hidden") ||
    element.getAttribute("aria-hidden") === "true" ||
    element.closest("[hidden], [inert]")
  ) {
    return false;
  }
  const style = window.getComputedStyle(element);
  if (style.display === "none" || style.visibility === "hidden") {
    return false;
  }
  return true;
}

export function getFocusableElements(container: HTMLElement): HTMLElement[] {
  return Array.from(
    container.querySelectorAll<HTMLElement>(FOCUSABLE_SELECTOR),
  ).filter(isElementFocusable);
}

export function shouldIgnoreModalEscape(event: KeyboardEvent): boolean {
  if (event.key !== "Escape" || event.defaultPrevented) {
    return true;
  }
  const target = event.target as HTMLElement | null;
  if (
    target instanceof HTMLInputElement &&
    target.type === "search" &&
    target.value.length > 0
  ) {
    return true;
  }
  return false;
}

export interface UseModalFocusTrapOptions {
  /** Optional element inside the dialog to receive initial focus. */
  initialFocusRef?: RefObject<HTMLElement | null>;
}

/**
 * Traps Tab / Shift+Tab keyboard focus within an open modal dialog,
 * moves initial focus into the dialog on open, and restores focus to the
 * triggering element when the dialog closes or unmounts.
 * Supports stacked modals by ensuring only the topmost trap intercepts Tab.
 */
export function useModalFocusTrap(
  containerRef: RefObject<HTMLElement | null>,
  isOpen = true,
  options?: UseModalFocusTrapOptions,
): void {
  const initialFocusRef = options?.initialFocusRef;

  useEffect(() => {
    if (!isOpen) {
      return;
    }
    const container = containerRef.current;
    if (!container) {
      return;
    }

    const previousFocus =
      document.activeElement instanceof HTMLElement
        ? document.activeElement
        : null;

    activeTrapStack.push(container);

    const activeNow = document.activeElement;
    if (!activeNow || !container.contains(activeNow)) {
      const preferred = initialFocusRef?.current;
      if (
        preferred &&
        container.contains(preferred) &&
        isElementFocusable(preferred)
      ) {
        preferred.focus({ preventScroll: true });
      } else {
        const focusables = getFocusableElements(container);
        if (focusables.length > 0) {
          focusables[0].focus({ preventScroll: true });
        } else {
          if (!container.hasAttribute("tabindex")) {
            container.setAttribute("tabindex", "-1");
          }
          container.focus({ preventScroll: true });
        }
      }
    }

    function handleKeyDown(event: KeyboardEvent) {
      if (event.key !== "Tab") {
        return;
      }
      if (activeTrapStack[activeTrapStack.length - 1] !== container) {
        return;
      }
      if (!container) {
        return;
      }

      const focusables = getFocusableElements(container);
      if (focusables.length === 0) {
        event.preventDefault();
        container.focus({ preventScroll: true });
        return;
      }

      const first = focusables[0];
      const last = focusables[focusables.length - 1];
      const active =
        document.activeElement instanceof HTMLElement
          ? document.activeElement
          : null;

      if (!active || !container.contains(active)) {
        event.preventDefault();
        (event.shiftKey ? last : first).focus();
        return;
      }

      if (event.shiftKey) {
        if (active === first || active === container) {
          event.preventDefault();
          last.focus();
        }
      } else if (active === last) {
        event.preventDefault();
        first.focus();
      }
    }

    document.addEventListener("keydown", handleKeyDown, true);

    return () => {
      document.removeEventListener("keydown", handleKeyDown, true);
      const stackIdx = activeTrapStack.lastIndexOf(container);
      if (stackIdx >= 0) {
        activeTrapStack.splice(stackIdx, 1);
      }
      const activeOnCleanup =
        document.activeElement instanceof HTMLElement
          ? document.activeElement
          : null;
      const focusMovedOutside =
        activeOnCleanup !== null &&
        activeOnCleanup !== document.body &&
        activeOnCleanup !== document.documentElement &&
        activeOnCleanup.isConnected &&
        !container.contains(activeOnCleanup);
      if (
        !focusMovedOutside &&
        previousFocus &&
        previousFocus.isConnected &&
        typeof previousFocus.focus === "function"
      ) {
        previousFocus.focus({ preventScroll: true });
      }
    };
  }, [containerRef, isOpen, initialFocusRef]);
}
