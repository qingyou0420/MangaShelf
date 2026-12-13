import { useCallback, useEffect, useRef, useState } from "react";

export function useReaderFullscreen(onExitFullscreen?: () => void) {
  const [isFullscreen, setIsFullscreen] = useState(false);
  const isFullscreenRef = useRef(isFullscreen);
  isFullscreenRef.current = isFullscreen;
  const onExitRef = useRef(onExitFullscreen);
  onExitRef.current = onExitFullscreen;

  const syncFullscreenState = useCallback(async () => {
    try {
      const { getCurrentWindow } = await import("@tauri-apps/api/window");
      const current = await getCurrentWindow().isFullscreen();
      const next = Boolean(current);
      isFullscreenRef.current = next;
      setIsFullscreen(next);
    } catch {
      const next = Boolean(document.fullscreenElement);
      isFullscreenRef.current = next;
      setIsFullscreen(next);
    }
  }, []);

  useEffect(() => {
    let cancelled = false;
    let unlistenResized: (() => void) | undefined;

    void syncFullscreenState();

    const handleFsOrResize = () => {
      if (!cancelled) {
        void syncFullscreenState();
      }
    };
    document.addEventListener("fullscreenchange", handleFsOrResize);
    window.addEventListener("resize", handleFsOrResize);

    void import("@tauri-apps/api/window")
      .then(({ getCurrentWindow }) => {
        if (cancelled) {
          return undefined;
        }
        const win = getCurrentWindow();
        if (typeof win.onResized !== "function") {
          return undefined;
        }
        return win.onResized(() => {
          if (!cancelled) {
            void syncFullscreenState();
          }
        });
      })
      .then((fn) => {
        if (!fn) {
          return;
        }
        if (cancelled) {
          fn();
          return;
        }
        unlistenResized = fn;
      })
      .catch(() => undefined);

    return () => {
      cancelled = true;
      document.removeEventListener("fullscreenchange", handleFsOrResize);
      window.removeEventListener("resize", handleFsOrResize);
      unlistenResized?.();
    };
  }, [syncFullscreenState]);

  const exitFullscreen = useCallback(async () => {
    isFullscreenRef.current = false;
    setIsFullscreen(false);
    onExitRef.current?.();
    try {
      const { getCurrentWindow } = await import("@tauri-apps/api/window");
      const windowRef = getCurrentWindow();
      if (await windowRef.isFullscreen()) {
        await windowRef.setFullscreen(false);
      }
    } catch {
      if (
        document.fullscreenElement &&
        typeof document.exitFullscreen === "function"
      ) {
        await document.exitFullscreen().catch(() => undefined);
      }
    }
  }, []);

  const toggleFullscreen = useCallback(async () => {
    try {
      const { getCurrentWindow } = await import("@tauri-apps/api/window");
      const windowRef = getCurrentWindow();
      const current = await windowRef.isFullscreen();
      await windowRef.setFullscreen(!current);
      isFullscreenRef.current = !current;
      setIsFullscreen(!current);
    } catch {
      if (document.fullscreenElement) {
        if (typeof document.exitFullscreen === "function") {
          await document.exitFullscreen().catch(() => undefined);
        }
        isFullscreenRef.current = false;
        setIsFullscreen(false);
      } else {
        if (typeof document.documentElement.requestFullscreen === "function") {
          await document.documentElement
            .requestFullscreen()
            .catch(() => undefined);
        }
        isFullscreenRef.current = true;
        setIsFullscreen(true);
      }
    }
  }, []);

  return {
    isFullscreen,
    isFullscreenRef,
    exitFullscreen,
    toggleFullscreen,
  };
}
