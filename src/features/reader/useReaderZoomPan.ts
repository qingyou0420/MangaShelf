import {
  useCallback,
  useEffect,
  useMemo,
  useRef,
  useState,
  type CSSProperties,
  type MouseEvent,
  type MutableRefObject,
  type RefObject,
} from "react";
import type { ReadMode } from "../../lib/types";

export interface PanOffset {
  x: number;
  y: number;
}

export function clampPanOffset(
  pan: PanOffset,
  scale: number,
  stageWidth: number,
  stageHeight: number,
): PanOffset {
  if (scale <= 1) {
    return { x: 0, y: 0 };
  }
  const effectiveW = stageWidth > 0 ? stageWidth : 1200;
  const effectiveH = stageHeight > 0 ? stageHeight : 800;
  const maxX = Math.max(0, ((scale - 1) * effectiveW) / 2);
  const maxY = Math.max(0, ((scale - 1) * effectiveH) / 2);
  return {
    x: Math.min(maxX, Math.max(-maxX, Math.round(pan.x))),
    y: Math.min(maxY, Math.max(-maxY, Math.round(pan.y))),
  };
}

export function computeAnchoredZoom(params: {
  prevScale: number;
  nextScale: number;
  prevPan: PanOffset;
  clientX: number;
  clientY: number;
  stageRect: Pick<DOMRect, "left" | "top" | "width" | "height"> | null;
}): { scale: number; pan: PanOffset } {
  const clampedScale = Math.min(
    3,
    Math.max(1, Number(params.nextScale.toFixed(2))),
  );
  if (clampedScale <= 1) {
    return { scale: 1, pan: { x: 0, y: 0 } };
  }
  const rect = params.stageRect;
  const stageW = rect?.width ?? 0;
  const stageH = rect?.height ?? 0;
  const ox =
    rect && rect.width > 0 ? params.clientX - (rect.left + rect.width / 2) : 0;
  const oy =
    rect && rect.height > 0 ? params.clientY - (rect.top + rect.height / 2) : 0;
  const ratio = clampedScale / Math.max(params.prevScale, 1);
  const rawPan: PanOffset = {
    x: ox - (ox - params.prevPan.x) * ratio,
    y: oy - (oy - params.prevPan.y) * ratio,
  };
  return {
    scale: clampedScale,
    pan: clampPanOffset(rawPan, clampedScale, stageW, stageH),
  };
}

interface UseReaderZoomPanOptions {
  stageRef: RefObject<HTMLDivElement | null>;
  pageIndex: number;
  chapterId?: string;
  readMode: ReadMode;
  lastPageTurnClickAtRef: MutableRefObject<number>;
  onCancelPendingChromeToggle: () => void;
}

export function useReaderZoomPan({
  stageRef,
  pageIndex,
  chapterId,
  readMode,
  lastPageTurnClickAtRef,
  onCancelPendingChromeToggle,
}: UseReaderZoomPanOptions) {
  const [zoomScale, setZoomScale] = useState(1);
  const [panOffset, setPanOffset] = useState<PanOffset>({ x: 0, y: 0 });
  const zoomScaleRef = useRef(zoomScale);
  const panOffsetRef = useRef(panOffset);
  zoomScaleRef.current = zoomScale;
  panOffsetRef.current = panOffset;

  const dragStateRef = useRef<{
    active: boolean;
    moved: boolean;
    startX: number;
    startY: number;
    baseX: number;
    baseY: number;
  }>({
    active: false,
    moved: false,
    startX: 0,
    startY: 0,
    baseX: 0,
    baseY: 0,
  });
  const suppressClickAfterDragRef = useRef(false);

  const resetZoom = useCallback(() => {
    zoomScaleRef.current = 1;
    panOffsetRef.current = { x: 0, y: 0 };
    setZoomScale(1);
    setPanOffset({ x: 0, y: 0 });
  }, []);

  useEffect(() => {
    resetZoom();
  }, [pageIndex, chapterId, readMode, resetZoom]);

  const applyAnchoredZoom = useCallback(
    (nextScale: number, clientX: number, clientY: number) => {
      const stageRect = stageRef.current?.getBoundingClientRect() ?? null;
      const result = computeAnchoredZoom({
        prevScale: zoomScaleRef.current,
        nextScale,
        prevPan: panOffsetRef.current,
        clientX,
        clientY,
        stageRect,
      });
      zoomScaleRef.current = result.scale;
      panOffsetRef.current = result.pan;
      setZoomScale(result.scale);
      setPanOffset(result.pan);
    },
    [stageRef],
  );

  const handleStageDoubleClick = useCallback(
    (event: MouseEvent<HTMLButtonElement>) => {
      event.preventDefault();
      onCancelPendingChromeToggle();
      // Already zoomed: allow double-clicking anywhere (including left/right edges)
      // to smoothly reset back to 100% without ever turning pages.
      if (zoomScaleRef.current > 1) {
        applyAnchoredZoom(1, event.clientX, event.clientY);
        return;
      }
      // Left/right click zones are dedicated to page turning; rapid clicks there
      // must never accidentally trigger zoom. Only double-clicking the center zone
      // zooms in, and we also guard against boundary jitter right after a page-turn click.
      const rect = event.currentTarget.getBoundingClientRect();
      if (rect.width > 0) {
        const ratio = (event.clientX - rect.left) / rect.width;
        if (ratio < 0.32 || ratio > 0.68) {
          return;
        }
      }
      if (Date.now() - lastPageTurnClickAtRef.current < 600) {
        return;
      }
      applyAnchoredZoom(2, event.clientX, event.clientY);
    },
    [applyAnchoredZoom, lastPageTurnClickAtRef, onCancelPendingChromeToggle],
  );

  const handleStageMouseDown = useCallback(
    (event: MouseEvent<HTMLButtonElement>) => {
      if (zoomScaleRef.current <= 1 || event.button !== 0) {
        return;
      }
      dragStateRef.current = {
        active: true,
        moved: false,
        startX: event.clientX,
        startY: event.clientY,
        baseX: panOffsetRef.current.x,
        baseY: panOffsetRef.current.y,
      };
    },
    [],
  );

  const handleStageMouseMove = useCallback(
    (event: MouseEvent<HTMLButtonElement>) => {
      if (!dragStateRef.current.active || zoomScaleRef.current <= 1) {
        return;
      }
      const dx = event.clientX - dragStateRef.current.startX;
      const dy = event.clientY - dragStateRef.current.startY;
      if (Math.abs(dx) > 4 || Math.abs(dy) > 4) {
        dragStateRef.current.moved = true;
      }
      const stage = stageRef.current;
      const clampedPan = clampPanOffset(
        {
          x: dragStateRef.current.baseX + dx,
          y: dragStateRef.current.baseY + dy,
        },
        zoomScaleRef.current,
        stage?.clientWidth ?? 0,
        stage?.clientHeight ?? 0,
      );
      panOffsetRef.current = clampedPan;
      setPanOffset(clampedPan);
    },
    [stageRef],
  );

  const handleStageMouseUp = useCallback(() => {
    if (!dragStateRef.current.active) {
      return;
    }
    if (dragStateRef.current.moved) {
      suppressClickAfterDragRef.current = true;
    }
    dragStateRef.current.active = false;
  }, []);

  const consumeSuppressedClick = useCallback((): boolean => {
    if (suppressClickAfterDragRef.current) {
      suppressClickAfterDragRef.current = false;
      return true;
    }
    return false;
  }, []);

  const zoomStyle = useMemo<CSSProperties | undefined>(
    () =>
      zoomScale > 1
        ? {
            transform: `translate(${panOffset.x}px, ${panOffset.y}px) scale(${zoomScale})`,
            transformOrigin: "center center",
          }
        : undefined,
    [zoomScale, panOffset.x, panOffset.y],
  );

  return {
    zoomScale,
    panOffset,
    zoomScaleRef,
    panOffsetRef,
    zoomStyle,
    resetZoom,
    applyAnchoredZoom,
    consumeSuppressedClick,
    handleStageDoubleClick,
    handleStageMouseDown,
    handleStageMouseMove,
    handleStageMouseUp,
  };
}
