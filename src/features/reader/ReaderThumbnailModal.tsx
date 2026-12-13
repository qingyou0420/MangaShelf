import { memo, useRef } from "react";
import { useModalFocusTrap } from "../../hooks/useModalFocusTrap";

interface ReaderThumbnailModalProps {
  title?: string;
  pages: string[];
  pageThumbs: string[];
  hasThumbnailService?: boolean;
  pageIndex: number;
  toImageSrc: (path: string) => string;
  onSelectPage: (index: number) => void;
  onClose: () => void;
}

export const ReaderThumbnailModal = memo(function ReaderThumbnailModal({
  title,
  pages,
  pageThumbs,
  hasThumbnailService = false,
  pageIndex,
  toImageSrc,
  onSelectPage,
  onClose,
}: ReaderThumbnailModalProps) {
  const dialogRef = useRef<HTMLDivElement>(null);
  useModalFocusTrap(dialogRef, true);

  return (
    <div
      className="reader-grid-overlay"
      role="presentation"
      onClick={onClose}
    >
      <div
        ref={dialogRef}
        className="reader-grid-dialog"
        role="dialog"
        aria-modal="true"
        aria-label="页面概览"
        tabIndex={-1}
        onClick={(event) => event.stopPropagation()}
      >
        <div className="reader-grid-head">
          <strong>
            {title} · 共 {pages.length} 页
          </strong>
          <button type="button" className="tool-button" onClick={onClose}>
            关闭 (Esc)
          </button>
        </div>
        <div className="reader-grid-body">
          {pages.map((page, idx) => {
            const thumbPath = pageThumbs[idx]?.trim();
            const resolvedSrc = thumbPath
              ? toImageSrc(thumbPath)
              : !hasThumbnailService
                ? toImageSrc(page)
                : null;
            return (
              <button
                key={`${page}-${idx}`}
                type="button"
                className={
                  idx === pageIndex
                    ? "reader-grid-item active"
                    : "reader-grid-item"
                }
                aria-label={`跳转到第 ${idx + 1} 页`}
                onClick={() => onSelectPage(idx)}
              >
                {resolvedSrc ? (
                  <img
                    src={resolvedSrc}
                    alt=""
                    loading="lazy"
                    decoding="async"
                  />
                ) : (
                  <div
                    className="reader-grid-skeleton"
                    data-testid="reader-grid-skeleton"
                    aria-hidden="true"
                  >
                    <span>P.{idx + 1}</span>
                  </div>
                )}
                <span>{idx + 1}</span>
              </button>
            );
          })}
        </div>
      </div>
    </div>
  );
});
