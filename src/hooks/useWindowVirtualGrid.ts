import { useCallback, useEffect, useLayoutEffect, useRef, useState } from "react";
import { safeWindowScrollTo } from "../lib/scroll";

export interface UseWindowVirtualGridOptions {
  totalCount: number;
  estimatedRowHeight: number;
  defaultColumns: number;
  overscanRows?: number;
  thresholdCount?: number;
  initialScrollY?: number;
  /** Optional width/height aspect ratio of the card media (e.g. 2/3) for column-width height estimation. */
  cardAspectRatio?: number;
  /** Optional extra vertical chrome height (px) below the aspect-ratio media frame (title/meta). */
  cardChromeHeight?: number;
  /** Fallback row gap (px) when computed style rowGap is not a pixel value. */
  rowGap?: number;
  /** Changes when collapsible UI above the grid changes height, triggering containerTop re-measurement. */
  layoutKey?: string | number | boolean;
  /** Test hook: force-enable (true) or force-disable (false) virtualization even under jsdom. */
  forceVirtualize?: boolean;
}

export interface WindowVirtualGridResult {
  containerRef: React.RefObject<HTMLDivElement | null>;
  startIndex: number;
  endIndex: number;
  paddingTop: number;
  paddingBottom: number;
  columns: number;
  rowHeight: number;
  containerTop: number;
  isVirtualized: boolean;
  scrollToIndex: (index: number, align?: "nearest" | "center" | "start") => void;
}

function parsePx(raw: string | null | undefined, fallback: number): number {
  if (!raw) {
    return fallback;
  }
  const match = raw.trim().match(/^(-?\d+(?:\.\d+)?)px$/i);
  if (!match) {
    return fallback;
  }
  const parsed = Number.parseFloat(match[1]);
  return Number.isFinite(parsed) && parsed >= 0 ? parsed : fallback;
}

function parseGridTracks(raw: string | null | undefined): {
  count: number;
  trackWidth: number;
} {
  if (!raw) {
    return { count: 0, trackWidth: 0 };
  }
  const trimmed = raw.trim();
  if (!trimmed || trimmed === "none") {
    return { count: 0, trackWidth: 0 };
  }
  const parts = trimmed.split(/\s+/).filter(Boolean);
  if (parts.length === 0) {
    return { count: 0, trackWidth: 0 };
  }
  const trackWidth = parsePx(parts[0], 0);
  return { count: parts.length, trackWidth };
}

export function useWindowVirtualGrid({
  totalCount,
  estimatedRowHeight,
  defaultColumns,
  overscanRows = 4,
  thresholdCount,
  initialScrollY = 0,
  cardAspectRatio,
  cardChromeHeight = 58,
  rowGap = 16,
  layoutKey,
  forceVirtualize,
}: UseWindowVirtualGridOptions): WindowVirtualGridResult {
  const containerRef = useRef<HTMLDivElement | null>(null);
  const [columns, setColumns] = useState<number>(Math.max(1, defaultColumns));
  const [measuredRowHeight, setMeasuredRowHeight] = useState<number>(
    Math.max(20, estimatedRowHeight),
  );
  const [scrollTop, setScrollTop] = useState<number>(Math.max(0, initialScrollY));
  const [viewportHeight, setViewportHeight] = useState<number>(() =>
    typeof window !== "undefined" ? window.innerHeight || 900 : 900,
  );
  const [containerTop, setContainerTop] = useState<number>(0);

  const isJsdom =
    typeof navigator !== "undefined" &&
    /jsdom/i.test(navigator.userAgent ?? "");
  const effectiveThreshold = thresholdCount ?? (forceVirtualize ? 0 : 96);
  const isVirtualized =
    forceVirtualize === false
      ? false
      : (forceVirtualize === true || !isJsdom) && totalCount > effectiveThreshold;

  const latestRef = useRef({
    columns: Math.max(1, columns),
    rowHeight: Math.max(20, measuredRowHeight),
    containerTop,
    viewportHeight,
    totalCount,
    isVirtualized,
    scrollTop,
  });
  const lastObservedWidthRef = useRef<number>(0);
  const hasDomRowMeasurementRef = useRef<boolean>(false);

  useEffect(() => {
    setMeasuredRowHeight((prev) =>
      Math.abs(prev - estimatedRowHeight) > 0 && !containerRef.current?.firstElementChild
        ? Math.max(20, estimatedRowHeight)
        : prev,
    );
  }, [estimatedRowHeight]);

  const hasItems = totalCount > 0;
  useLayoutEffect(() => {
    hasDomRowMeasurementRef.current = false;
    if (!isVirtualized) {
      return;
    }
    const el = containerRef.current;
    if (!el) {
      return;
    }

    function measureContainerTopOnly() {
      const node = containerRef.current;
      if (!node) {
        return;
      }
      const rect = node.getBoundingClientRect();
      const nextContainerTop = Math.max(0, Math.round(rect.top + (window.scrollY || 0)));
      setContainerTop((prev) =>
        Math.abs(prev - nextContainerTop) >= 1 ? nextContainerTop : prev,
      );
    }

    function measureLayout(allowRowHeightUpdate: boolean) {
      const node = containerRef.current;
      if (!node) {
        return;
      }
      const rect = node.getBoundingClientRect();
      lastObservedWidthRef.current = Math.round(rect.width);
      const nextContainerTop = Math.max(0, Math.round(rect.top + (window.scrollY || 0)));
      setContainerTop((prev) =>
        Math.abs(prev - nextContainerTop) >= 1 ? nextContainerTop : prev,
      );
      const nextViewportHeight = window.innerHeight || 900;
      setViewportHeight((prev) =>
        prev !== nextViewportHeight ? nextViewportHeight : prev,
      );

      if (!allowRowHeightUpdate && hasDomRowMeasurementRef.current) {
        return;
      }

      const gridStyle = window.getComputedStyle(node);
      const parsed = parseGridTracks(gridStyle.gridTemplateColumns);
      const safeCols = parsed.count >= 1 ? parsed.count : Math.max(1, defaultColumns);
      setColumns((prev) => (prev !== safeCols ? safeCols : prev));

      const computedRowGap = parsePx(gridStyle.rowGap || gridStyle.gap, rowGap);
      const computedColGap = parsePx(gridStyle.columnGap || gridStyle.gap, rowGap);

      let nextRowHeight = Math.max(20, estimatedRowHeight);
      let measuredFromDom = false;
      const children = node.children;
      if (children.length > safeCols) {
        const firstRect = children[0].getBoundingClientRect();
        const secondRowRect = children[safeCols].getBoundingClientRect();
        if (firstRect.height > 0 && secondRowRect.top > firstRect.top) {
          nextRowHeight = Math.round((secondRowRect.top - firstRect.top) * 100) / 100;
          measuredFromDom = true;
        } else if (firstRect.height > 0) {
          nextRowHeight = Math.round((firstRect.height + computedRowGap) * 100) / 100;
          measuredFromDom = true;
        }
      } else if (children.length > 0) {
        const firstRect = children[0].getBoundingClientRect();
        if (firstRect.height > 0) {
          nextRowHeight = Math.round((firstRect.height + computedRowGap) * 100) / 100;
          measuredFromDom = true;
        }
      }

      if (
        !measuredFromDom &&
        cardAspectRatio &&
        cardAspectRatio > 0
      ) {
        const colWidth =
          parsed.trackWidth > 0
            ? parsed.trackWidth
            : rect.width > 0
              ? (rect.width - computedColGap * Math.max(0, safeCols - 1)) / safeCols
              : 0;
        if (colWidth > 0) {
          const derived = Math.round(
            colWidth / cardAspectRatio + cardChromeHeight + computedRowGap,
          );
          if (derived >= 20) {
            nextRowHeight = derived;
          }
        }
      }

      hasDomRowMeasurementRef.current = measuredFromDom;
      setMeasuredRowHeight((prev) =>
        Math.abs(prev - nextRowHeight) >= 0.5 ? nextRowHeight : prev,
      );
    }

    measureLayout(true);

    let gridRo: ResizeObserver | undefined;
    let siblingRo: ResizeObserver | undefined;
    let mo: MutationObserver | undefined;
    const observeSiblingNodes = () => {
      if (!siblingRo) {
        return;
      }
      siblingRo.disconnect();
      let prevSibling: Element | null = el.previousElementSibling;
      while (prevSibling) {
        siblingRo.observe(prevSibling);
        prevSibling = prevSibling.previousElementSibling;
      }
    };
    if (typeof ResizeObserver !== "undefined") {
      // Only re-measure row height when the grid's WIDTH changes; never react to
      // vertical content-box height changes caused by virtual slice mounting/unmounting.
      gridRo = new ResizeObserver(() => {
        const node = containerRef.current;
        if (!node) {
          return;
        }
        const nextWidth = Math.round(node.getBoundingClientRect().width);
        if (Math.abs(nextWidth - lastObservedWidthRef.current) >= 1) {
          hasDomRowMeasurementRef.current = false;
          measureLayout(true);
        } else if (!hasDomRowMeasurementRef.current && node.children.length > 0) {
          measureLayout(true);
        }
      });
      gridRo.observe(el);

      siblingRo = new ResizeObserver(() => measureContainerTopOnly());
      observeSiblingNodes();
    }
    if (typeof MutationObserver !== "undefined" && el.parentElement) {
      mo = new MutationObserver(() => {
        observeSiblingNodes();
        measureContainerTopOnly();
      });
      mo.observe(el.parentElement, { childList: true });
    }
    const handleWindowResize = () => {
      hasDomRowMeasurementRef.current = false;
      measureLayout(true);
    };
    window.addEventListener("resize", handleWindowResize);
    return () => {
      gridRo?.disconnect();
      siblingRo?.disconnect();
      mo?.disconnect();
      window.removeEventListener("resize", handleWindowResize);
    };
  }, [
    isVirtualized,
    hasItems,
    estimatedRowHeight,
    defaultColumns,
    cardAspectRatio,
    cardChromeHeight,
    rowGap,
    layoutKey,
  ]);

  useEffect(() => {
    if (!isVirtualized) {
      return;
    }
    let rafId = 0;
    function syncScroll() {
      const nextY = window.scrollY || 0;
      setScrollTop((prev) => (Math.abs(prev - nextY) >= 0.5 ? nextY : prev));
    }
    function onScroll() {
      if (rafId !== 0) {
        return;
      }
      rafId = window.requestAnimationFrame(() => {
        rafId = 0;
        syncScroll();
      });
    }
    const currentY = window.scrollY || 0;
    setScrollTop(currentY > 0 ? currentY : Math.max(0, initialScrollY));
    window.addEventListener("scroll", onScroll, { passive: true });
    return () => {
      if (rafId !== 0) {
        window.cancelAnimationFrame(rafId);
      }
      window.removeEventListener("scroll", onScroll);
    };
  }, [isVirtualized, initialScrollY]);

  const effectiveRowHeight = Math.max(20, measuredRowHeight || estimatedRowHeight);
  const safeCols = Math.max(1, columns);

  latestRef.current = {
    columns: safeCols,
    rowHeight: effectiveRowHeight,
    containerTop,
    viewportHeight,
    totalCount,
    isVirtualized,
    scrollTop,
  };

  const scrollToIndex = useCallback(
    (index: number, align: "nearest" | "center" | "start" = "nearest") => {
      const state = latestRef.current;
      if (state.totalCount <= 0) {
        return;
      }
      const clampedIndex = Math.max(0, Math.min(state.totalCount - 1, index));
      const row = Math.floor(clampedIndex / Math.max(1, state.columns));
      const node = containerRef.current;
      const curScrollY = typeof window !== "undefined" ? window.scrollY || 0 : state.scrollTop;
      const liveContainerTop = node
        ? Math.max(0, Math.round(node.getBoundingClientRect().top + curScrollY))
        : state.containerTop;
      const rowTop = liveContainerTop + row * state.rowHeight;
      const rowBottom = rowTop + state.rowHeight;
      const vh =
        (typeof window !== "undefined" ? window.innerHeight : 0) ||
        state.viewportHeight ||
        900;

      let targetY: number | null = null;
      if (align === "center") {
        targetY = Math.max(0, Math.round(rowTop - (vh - state.rowHeight) / 2));
      } else if (align === "start") {
        targetY = Math.max(0, Math.round(rowTop - 16));
      } else {
        if (rowTop < curScrollY + 16) {
          targetY = Math.max(0, Math.round(rowTop - 16));
        } else if (rowBottom > curScrollY + vh - 16) {
          targetY = Math.max(0, Math.round(rowBottom - vh + 16));
        }
      }

      if (targetY !== null) {
        if (forceVirtualize) {
          try {
            window.scrollTo(0, targetY);
          } catch {
            // Ignore unimplemented scroll environments
          }
        } else {
          safeWindowScrollTo(0, targetY);
        }
        setScrollTop(targetY);
      }
    },
    [forceVirtualize],
  );

  if (!isVirtualized) {
    return {
      containerRef,
      startIndex: 0,
      endIndex: totalCount,
      paddingTop: 0,
      paddingBottom: 0,
      columns: safeCols,
      rowHeight: effectiveRowHeight,
      containerTop,
      isVirtualized: false,
      scrollToIndex,
    };
  }

  const totalRows = Math.ceil(totalCount / safeCols);
  const relativeScrollTop = Math.max(0, scrollTop - containerTop);
  const firstVisibleRow = Math.floor(relativeScrollTop / effectiveRowHeight);
  const visibleRowCount = Math.ceil(viewportHeight / effectiveRowHeight) + 1;

  const startRow = Math.max(0, firstVisibleRow - overscanRows);
  const endRow = Math.min(
    totalRows,
    firstVisibleRow + visibleRowCount + overscanRows,
  );

  const startIndex = startRow * safeCols;
  const endIndex = Math.min(totalCount, endRow * safeCols);
  const paddingTop = Math.round(startRow * effectiveRowHeight);
  const paddingBottom = Math.max(0, Math.round((totalRows - endRow) * effectiveRowHeight));

  return {
    containerRef,
    startIndex,
    endIndex,
    paddingTop,
    paddingBottom,
    columns: safeCols,
    rowHeight: effectiveRowHeight,
    containerTop,
    isVirtualized: true,
    scrollToIndex,
  };
}
