import { memo, useRef } from "react";
import { useModalFocusTrap } from "../../hooks/useModalFocusTrap";
import type { PageBookmark } from "../../lib/types";

interface ReaderBookmarkModalProps {
  comicTitle?: string;
  bookmarks: PageBookmark[];
  onJumpToBookmark: (bookmark: PageBookmark) => void;
  onRemoveBookmark: (bookmark: PageBookmark) => void;
  onClose: () => void;
}

export const ReaderBookmarkModal = memo(function ReaderBookmarkModal({
  comicTitle,
  bookmarks,
  onJumpToBookmark,
  onRemoveBookmark,
  onClose,
}: ReaderBookmarkModalProps) {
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
        className="reader-grid-dialog reader-bookmark-dialog"
        role="dialog"
        aria-modal="true"
        aria-label="书签列表"
        tabIndex={-1}
        onClick={(event) => event.stopPropagation()}
      >
        <div className="reader-grid-head">
          <strong>
            {comicTitle ?? "当前漫画"} · 书签 ({bookmarks.length})
          </strong>
          <button type="button" className="tool-button" onClick={onClose}>
            关闭 (Esc)
          </button>
        </div>
        {bookmarks.length === 0 ? (
          <p className="muted empty-line">
            暂无书签。阅读时按 B 键或点击顶栏「加书签」即可标记精彩页。
          </p>
        ) : (
          <ul className="reader-bookmark-list">
            {bookmarks.map((bm) => (
              <li key={bm.id} className="reader-bookmark-row">
                <button
                  type="button"
                  className="reader-bookmark-jump"
                  onClick={() => onJumpToBookmark(bm)}
                >
                  <strong>{bm.chapterTitle || "章节"}</strong>
                  <span>第 {bm.pageIndex + 1} 页</span>
                  {bm.note && <em className="muted">· {bm.note}</em>}
                </button>
                <button
                  type="button"
                  className="tool-button compact-action"
                  aria-label={`移除书签 ${bm.chapterTitle} 第 ${bm.pageIndex + 1} 页`}
                  onClick={() => onRemoveBookmark(bm)}
                >
                  移除
                </button>
              </li>
            ))}
          </ul>
        )}
      </div>
    </div>
  );
});
