import { useCallback, useEffect, useRef } from "react";

export const TELEMETRY_DWELL_MS = 1_500;
export const TELEMETRY_FLUSH_INTERVAL_MS = 30_000;

export interface UseReadingTelemetryOptions {
  comicId?: string;
  chapterId?: string;
  pageIndex: number;
  pageCount: number;
  showSpreadPair?: boolean;
  onReport?: (
    comicId: string,
    chapterId: string,
    newlyReadPages: number,
    durationSeconds: number,
  ) => Promise<void> | void;
}

/**
 * Tracks real active reading duration (paused on tab hidden / window blur) and
 * deduplicated page views where the reader dwelled on a page for >= 1500ms.
 * Flushes telemetry every 30s and on chapter change or reader unmount.
 */
export function useReadingTelemetry({
  comicId,
  chapterId,
  pageIndex,
  pageCount,
  showSpreadPair = false,
  onReport,
}: UseReadingTelemetryOptions): { flushTelemetry: () => void } {
  const onReportRef = useRef(onReport);
  onReportRef.current = onReport;

  const activeSessionRef = useRef<{
    comicId?: string;
    chapterId?: string;
  }>({ comicId, chapterId });

  const isWindowActiveRef = useRef<boolean>(
    typeof document === "undefined"
      ? true
      : document.visibilityState !== "hidden",
  );
  const activeSinceMsRef = useRef<number | null>(
    isWindowActiveRef.current ? Date.now() : null,
  );
  const accumulatedMsRef = useRef<number>(0);
  const countedPagesRef = useRef<Set<number>>(new Set());
  const pendingPagesRef = useRef<number>(0);

  const settleActiveElapsed = useCallback(() => {
    const startedAt = activeSinceMsRef.current;
    if (startedAt !== null) {
      const now = Date.now();
      if (now > startedAt) {
        accumulatedMsRef.current += now - startedAt;
      }
      activeSinceMsRef.current = isWindowActiveRef.current ? now : null;
    }
  }, []);

  const flushFor = useCallback(
    (targetComicId?: string, targetChapterId?: string) => {
      settleActiveElapsed();
      const pagesDelta = pendingPagesRef.current;
      const wholeSeconds = Math.floor(accumulatedMsRef.current / 1000);
      if (wholeSeconds > 0) {
        accumulatedMsRef.current -= wholeSeconds * 1000;
      }
      pendingPagesRef.current = 0;

      if (
        !targetComicId ||
        !targetChapterId ||
        (pagesDelta <= 0 && wholeSeconds <= 0)
      ) {
        return;
      }
      const reporter = onReportRef.current;
      if (!reporter) {
        return;
      }
      try {
        void Promise.resolve(
          reporter(targetComicId, targetChapterId, pagesDelta, wholeSeconds),
        ).catch(() => undefined);
      } catch {
        // Telemetry reporting is strictly best-effort and silent.
      }
    },
    [settleActiveElapsed],
  );

  const flushTelemetry = useCallback(() => {
    flushFor(
      activeSessionRef.current.comicId,
      activeSessionRef.current.chapterId,
    );
  }, [flushFor]);

  // Track document visibility and window focus/blur
  useEffect(() => {
    function pauseTimer() {
      settleActiveElapsed();
      isWindowActiveRef.current = false;
      activeSinceMsRef.current = null;
    }
    function resumeTimer() {
      if (document.visibilityState === "hidden") {
        pauseTimer();
        return;
      }
      isWindowActiveRef.current = true;
      if (activeSinceMsRef.current === null) {
        activeSinceMsRef.current = Date.now();
      }
    }
    function onVisibilityChange() {
      if (document.visibilityState === "hidden") {
        pauseTimer();
      } else {
        resumeTimer();
      }
    }

    window.addEventListener("blur", pauseTimer);
    window.addEventListener("focus", resumeTimer);
    document.addEventListener("visibilitychange", onVisibilityChange);
    return () => {
      window.removeEventListener("blur", pauseTimer);
      window.removeEventListener("focus", resumeTimer);
      document.removeEventListener("visibilitychange", onVisibilityChange);
    };
  }, [settleActiveElapsed]);

  const hasPages = pageCount > 0;

  // Flush and reset session when comic/chapter changes or on unmount
  useEffect(() => {
    activeSessionRef.current = { comicId, chapterId };
    countedPagesRef.current = new Set();
    pendingPagesRef.current = 0;
    accumulatedMsRef.current = 0;
    activeSinceMsRef.current =
      comicId && chapterId && hasPages && isWindowActiveRef.current
        ? Date.now()
        : null;

    if (!comicId || !chapterId || !hasPages) {
      return;
    }

    const intervalId = window.setInterval(() => {
      flushFor(comicId, chapterId);
    }, TELEMETRY_FLUSH_INTERVAL_MS);

    return () => {
      window.clearInterval(intervalId);
      flushFor(comicId, chapterId);
    };
  }, [comicId, chapterId, hasPages, flushFor]);

  // Dwell >= 1500ms on a page to count it once per chapter
  useEffect(() => {
    if (!comicId || !chapterId || pageCount <= 0) {
      return;
    }
    const timer = window.setTimeout(() => {
      if (!isWindowActiveRef.current) {
        return;
      }
      const indices = [pageIndex];
      if (showSpreadPair && pageIndex + 1 < pageCount) {
        indices.push(pageIndex + 1);
      }
      for (const idx of indices) {
        if (idx >= 0 && idx < pageCount && !countedPagesRef.current.has(idx)) {
          countedPagesRef.current.add(idx);
          pendingPagesRef.current += 1;
        }
      }
    }, TELEMETRY_DWELL_MS);

    return () => {
      window.clearTimeout(timer);
    };
  }, [comicId, chapterId, pageIndex, pageCount, showSpreadPair]);

  return { flushTelemetry };
}
