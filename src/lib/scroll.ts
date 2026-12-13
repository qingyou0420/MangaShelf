export function safeWindowScrollTo(x: number, y: number): void {
  if (typeof window === "undefined" || typeof window.scrollTo !== "function") {
    return;
  }
  if (
    typeof navigator !== "undefined" &&
    /jsdom/i.test(navigator.userAgent ?? "")
  ) {
    return;
  }
  try {
    window.scrollTo(x, y);
  } catch {
    // Ignore unsupported scroll environments
  }
}
