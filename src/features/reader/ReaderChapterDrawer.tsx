import { memo, useEffect, useRef, useState } from "react";
import { ArrowDownUp } from "lucide-react";
import type { LocalChapter } from "../../lib/types";

interface ReaderChapterDrawerProps {
  totalChapterCount: number;
  displayedChapters: LocalChapter[];
  selectedChapterId?: string;
  pageIndex: number;
  currentPagesCount: number;
  extractLabel?: string;
  chapterSortDesc: boolean;
  updatedChapterIds: Set<string>;
  onToggleSortDesc: () => void;
  onSelectChapter: (chapter: LocalChapter) => void;
}

const VIRTUAL_CHAPTER_THRESHOLD = 120;
const ESTIMATED_ROW_HEIGHT = 44;
const OVERSCAN_ROWS = 8;

export const ReaderChapterDrawer = memo(function ReaderChapterDrawer({
  totalChapterCount,
  displayedChapters,
  selectedChapterId,
  pageIndex,
  currentPagesCount,
  extractLabel,
  chapterSortDesc,
  updatedChapterIds,
  onToggleSortDesc,
  onSelectChapter,
}: ReaderChapterDrawerProps) {
  const listRef = useRef<HTMLDivElement>(null);
  const [scrollTop, setScrollTop] = useState(0);
  const [viewportHeight, setViewportHeight] = useState(560);
  const isVirtualized = displayedChapters.length > VIRTUAL_CHAPTER_THRESHOLD;

  useEffect(() => {
    const el = listRef.current;
    if (!el || !isVirtualized) {
      return;
    }
    const syncViewport = () => {
      if (el.clientHeight > 0) {
        setViewportHeight(el.clientHeight);
      }
    };
    syncViewport();

    let ro: ResizeObserver | undefined;
    if (typeof ResizeObserver !== "undefined") {
      ro = new ResizeObserver(syncViewport);
      ro.observe(el);
    }
    return () => {
      ro?.disconnect();
    };
  }, [isVirtualized]);

  // Keep the selected chapter scrolled into view when opening or reordering large drawers
  useEffect(() => {
    if (!isVirtualized || !selectedChapterId) {
      return;
    }
    const el = listRef.current;
    const idx = displayedChapters.findIndex((ch) => ch.id === selectedChapterId);
    if (!el || idx < 0) {
      return;
    }
    const itemTop = idx * ESTIMATED_ROW_HEIGHT;
    const vh = el.clientHeight > 0 ? el.clientHeight : viewportHeight;
    if (itemTop < el.scrollTop || itemTop + ESTIMATED_ROW_HEIGHT > el.scrollTop + vh) {
      const nextScrollTop = Math.max(0, Math.round(itemTop - vh / 3));
      el.scrollTop = nextScrollTop;
      setScrollTop(nextScrollTop);
    }
  }, [isVirtualized, selectedChapterId, chapterSortDesc, displayedChapters, viewportHeight]);

  let startIndex = 0;
  let endIndex = displayedChapters.length;
  let topSpacer = 0;
  let bottomSpacer = 0;

  if (isVirtualized) {
    const visibleCount = Math.ceil(viewportHeight / ESTIMATED_ROW_HEIGHT) + 1;
    const firstVisible = Math.floor(scrollTop / ESTIMATED_ROW_HEIGHT);
    startIndex = Math.max(0, firstVisible - OVERSCAN_ROWS);
    endIndex = Math.min(
      displayedChapters.length,
      firstVisible + visibleCount + OVERSCAN_ROWS,
    );
    topSpacer = startIndex * ESTIMATED_ROW_HEIGHT;
    bottomSpacer = Math.max(
      0,
      (displayedChapters.length - endIndex) * ESTIMATED_ROW_HEIGHT,
    );
  }

  const visibleChapters = isVirtualized
    ? displayedChapters.slice(startIndex, endIndex)
    : displayedChapters;

  return (
    <aside className="reader-side" aria-label="章节">
      <div className="reader-side-head">
        <span className="muted">共 {totalChapterCount} 话</span>
        <button
          type="button"
          className="tool-button compact-action"
          onClick={onToggleSortDesc}
        >
          <ArrowDownUp size={13} aria-hidden="true" />
          <span>{chapterSortDesc ? "话数倒序 ↓" : "话数正序 ↑"}</span>
        </button>
      </div>
      <div
        ref={listRef}
        className="chapter-list"
        data-virtualized={isVirtualized ? "true" : undefined}
        onScroll={
          isVirtualized
            ? (event) => setScrollTop(event.currentTarget.scrollTop)
            : undefined
        }
      >
        {displayedChapters.length === 0 ? (
          <span className="muted">{extractLabel || "无章节"}</span>
        ) : (
          <>
            {topSpacer > 0 && (
              <div
                data-testid="chapter-drawer-top-spacer"
                style={{ height: topSpacer, flexShrink: 0 }}
                aria-hidden="true"
              />
            )}
            {visibleChapters.map((chapter) => {
              const isUpdated = updatedChapterIds.has(chapter.id);
              return (
                <button
                  className={[
                    selectedChapterId === chapter.id
                      ? "chapter-button active"
                      : "chapter-button",
                    isUpdated ? "updated" : "",
                  ]
                    .filter(Boolean)
                    .join(" ")}
                  type="button"
                  aria-label={`${chapter.title} ${chapter.pageCount} 页`}
                  key={chapter.id}
                  onClick={() => onSelectChapter(chapter)}
                >
                  <span className="chapter-button-title-row">
                    <span className="chapter-button-title-text">
                      {chapter.title}
                    </span>
                    {isUpdated && (
                      <span
                        className="chapter-update-badge"
                        data-testid="reader-chapter-update-badge"
                        title="最新更新章节"
                      >
                        新
                      </span>
                    )}
                  </span>
                  <span className="muted">
                    {selectedChapterId === chapter.id && currentPagesCount > 0
                      ? `${pageIndex + 1}/${currentPagesCount}`
                      : chapter.readProgressPage > 0
                        ? `${Math.min(chapter.readProgressPage + 1, Math.max(chapter.pageCount, 1))}/${chapter.pageCount}`
                        : `${chapter.pageCount} 页`}
                  </span>
                </button>
              );
            })}
            {bottomSpacer > 0 && (
              <div
                data-testid="chapter-drawer-bottom-spacer"
                style={{ height: bottomSpacer, flexShrink: 0 }}
                aria-hidden="true"
              />
            )}
          </>
        )}
      </div>
    </aside>
  );
});
