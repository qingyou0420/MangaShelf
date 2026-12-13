import { memo, useState } from "react";

interface ReaderFooterScrubberProps {
  chapterTitle: string;
  pages: string[];
  pageThumbs: string[];
  hasThumbnailService?: boolean;
  pageIndex: number;
  currentPageLabel: string;
  toImageSrc: (path: string) => string;
  onSeekPage: (rawIndex: number) => void;
  onToggleGrid: () => void;
  onRequestThumbnails?: () => void;
}

export const ReaderFooterScrubber = memo(function ReaderFooterScrubber({
  chapterTitle,
  pages,
  pageThumbs,
  hasThumbnailService = false,
  pageIndex,
  currentPageLabel,
  toImageSrc,
  onSeekPage,
  onToggleGrid,
  onRequestThumbnails,
}: ReaderFooterScrubberProps) {
  const [sliderHoverPage, setSliderHoverPage] = useState<{
    index: number;
    ratio: number;
  } | null>(null);

  const hoverThumbPath = sliderHoverPage
    ? pageThumbs[sliderHoverPage.index]?.trim()
    : undefined;
  const hoverResolvedSrc = sliderHoverPage
    ? hoverThumbPath
      ? toImageSrc(hoverThumbPath)
      : !hasThumbnailService && pages[sliderHoverPage.index]
        ? toImageSrc(pages[sliderHoverPage.index])
        : null
    : null;

  return (
    <footer className="reader-footer">
      <span>{chapterTitle}</span>
      {pages.length > 1 && (
        <div
          className="reader-slider-wrap"
          onMouseEnter={() => onRequestThumbnails?.()}
        >
          {sliderHoverPage && (
            <span
              className="reader-slider-bubble"
              data-testid="reader-slider-bubble"
              style={{
                left: `${Math.min(94, Math.max(6, Math.round(sliderHoverPage.ratio * 100)))}%`,
              }}
            >
              {hoverResolvedSrc ? (
                <img
                  className="reader-slider-thumb"
                  src={hoverResolvedSrc}
                  alt=""
                  decoding="async"
                />
              ) : pages[sliderHoverPage.index] ? (
                <div
                  className="reader-slider-thumb reader-thumb-skeleton"
                  data-testid="reader-slider-skeleton"
                  aria-hidden="true"
                >
                  <span>P.{sliderHoverPage.index + 1}</span>
                </div>
              ) : null}
              <span>第 {sliderHoverPage.index + 1} 页</span>
            </span>
          )}
          <input
            type="range"
            min={0}
            max={pages.length - 1}
            value={pageIndex}
            aria-label="阅读进度"
            onMouseMove={(event) => {
              onRequestThumbnails?.();
              const rect = event.currentTarget.getBoundingClientRect();
              const ratio = Math.min(
                1,
                Math.max(
                  0,
                  (event.clientX - rect.left) / Math.max(rect.width, 1),
                ),
              );
              const hoverIdx = Math.round(
                ratio * Math.max(pages.length - 1, 0),
              );
              setSliderHoverPage((prev) => {
                if (
                  prev &&
                  prev.index === hoverIdx &&
                  Math.abs(prev.ratio - ratio) < 0.015
                ) {
                  return prev;
                }
                return { index: hoverIdx, ratio };
              });
            }}
            onMouseLeave={() => setSliderHoverPage(null)}
            onChange={(event) => onSeekPage(Number(event.target.value))}
          />
        </div>
      )}
      <button
        type="button"
        className="reader-footer-page-btn muted"
        onClick={onToggleGrid}
        title="点击打开页面缩略图概览 (G)"
      >
        {currentPageLabel}
      </button>
    </footer>
  );
});
