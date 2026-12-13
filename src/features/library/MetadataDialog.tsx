import { useEffect, useRef, useState } from "react";
import { ClipboardPaste, ImagePlus } from "lucide-react";
import {
  shouldIgnoreModalEscape,
  useModalFocusTrap,
} from "../../hooks/useModalFocusTrap";
import {
  readClipboardImageBytes,
  readPasteEventImageBytes,
} from "../../lib/coverClipboard";
import type { LibraryComic } from "../../lib/types";

export type MetadataSeriesStatusDraft = "auto" | "ongoing" | "completed";

export interface MetadataDraft {
  name: string;
  author: string;
  tags: string;
  seriesStatus?: MetadataSeriesStatusDraft;
  writeComicInfo?: boolean;
}

interface MetadataDialogProps {
  comic: LibraryComic;
  onSave: (draft: MetadataDraft) => void;
  onClose: () => void;
  onPickExternalCover?: (comic: LibraryComic) => Promise<boolean> | void;
  onSetCoverBytes?: (
    comic: LibraryComic,
    imageBytes: number[],
  ) => Promise<boolean> | void;
}

export function MetadataDialog({
  comic,
  onSave,
  onClose,
  onPickExternalCover,
  onSetCoverBytes,
}: MetadataDialogProps) {
  const [draftName, setDraftName] = useState(comic.name);
  const [draftAuthor, setDraftAuthor] = useState(comic.author ?? "");
  const [draftTags, setDraftTags] = useState((comic.tags ?? []).join("，"));
  const [draftStatus, setDraftStatus] = useState<MetadataSeriesStatusDraft>(
    comic.seriesStatus ?? "auto",
  );
  const [writeComicInfo, setWriteComicInfo] = useState<boolean>(true);
  const [coverMessage, setCoverMessage] = useState<string | null>(null);
  const [isUpdatingCover, setIsUpdatingCover] = useState(false);
  const dialogRef = useRef<HTMLFormElement>(null);
  useModalFocusTrap(dialogRef, true);

  useEffect(() => {
    setDraftName(comic.name);
    setDraftAuthor(comic.author ?? "");
    setDraftTags((comic.tags ?? []).join("，"));
    setDraftStatus(comic.seriesStatus ?? "auto");
    setWriteComicInfo(true);
    setCoverMessage(null);
  }, [comic.id, comic.name, comic.author, comic.tags, comic.seriesStatus]);

  useEffect(() => {
    function onKey(event: KeyboardEvent) {
      if (!shouldIgnoreModalEscape(event)) {
        onClose();
      }
    }
    window.addEventListener("keydown", onKey);
    return () => window.removeEventListener("keydown", onKey);
  }, [onClose]);

  useEffect(() => {
    if (!onSetCoverBytes) {
      return;
    }
    const setCoverBytes = onSetCoverBytes;
    function onPaste(event: ClipboardEvent) {
      const hasImageItem = Array.from(event.clipboardData?.items ?? []).some(
        (item) => item.type.toLowerCase().startsWith("image/"),
      );
      const hasImageFile = Array.from(event.clipboardData?.files ?? []).some(
        (file) => file.type.toLowerCase().startsWith("image/"),
      );
      if (!hasImageItem && !hasImageFile) {
        return;
      }
      event.preventDefault();
      setIsUpdatingCover(true);
      setCoverMessage(null);
      void readPasteEventImageBytes(event.clipboardData)
        .then(async (bytes) => {
          if (!bytes || bytes.length === 0) {
            setCoverMessage("剪贴板中没有可用图片");
            return;
          }
          const ok = await setCoverBytes(comic, bytes);
          if (ok !== false) {
            setCoverMessage("已从剪贴板更新封面");
          }
        })
        .catch((cause) => {
          setCoverMessage(
            cause instanceof Error ? cause.message : String(cause),
          );
        })
        .finally(() => setIsUpdatingCover(false));
    }
    window.addEventListener("paste", onPaste);
    return () => window.removeEventListener("paste", onPaste);
  }, [comic, onSetCoverBytes]);

  async function handlePasteButton() {
    if (!onSetCoverBytes || isUpdatingCover) {
      return;
    }
    setIsUpdatingCover(true);
    setCoverMessage(null);
    try {
      const bytes = await readClipboardImageBytes();
      if (!bytes || bytes.length === 0) {
        setCoverMessage("剪贴板中没有图片，可直接复制图片后按 Ctrl+V 粘贴");
        return;
      }
      const ok = await onSetCoverBytes(comic, bytes);
      if (ok !== false) {
        setCoverMessage("已从剪贴板更新封面");
      }
    } catch {
      setCoverMessage("无法读取剪贴板图片，可直接按 Ctrl+V 粘贴图片");
    } finally {
      setIsUpdatingCover(false);
    }
  }

  async function handlePickFileButton() {
    if (!onPickExternalCover || isUpdatingCover) {
      return;
    }
    setIsUpdatingCover(true);
    setCoverMessage(null);
    try {
      const ok = await onPickExternalCover(comic);
      if (ok) {
        setCoverMessage("已应用所选本地图片为封面");
      }
    } finally {
      setIsUpdatingCover(false);
    }
  }

  return (
    <div
      className="modal-backdrop"
      role="presentation"
      onClick={onClose}
    >
      <form
        ref={dialogRef}
        className="modal-dialog"
        role="dialog"
        aria-modal="true"
        tabIndex={-1}
        aria-labelledby="edit-comic-title"
        onClick={(event) => event.stopPropagation()}
        onSubmit={(event) => {
          event.preventDefault();
          onSave({
            name: draftName,
            author: draftAuthor,
            tags: draftTags,
            seriesStatus: draftStatus,
            writeComicInfo: Boolean(comic.localPath) ? writeComicInfo : false,
          });
        }}
      >
        <div className="modal-header">
          <h2 id="edit-comic-title">编辑元数据</h2>
        </div>
        <label className="settings-kv">
          <span>标题</span>
          <input
            value={draftName}
            onChange={(event) => setDraftName(event.target.value)}
            aria-label="标题"
          />
        </label>
        <label className="settings-kv">
          <span>作者</span>
          <input
            value={draftAuthor}
            onChange={(event) => setDraftAuthor(event.target.value)}
            aria-label="作者"
          />
        </label>
        <label className="settings-kv">
          <span>标签</span>
          <input
            value={draftTags}
            onChange={(event) => setDraftTags(event.target.value)}
            aria-label="标签"
            placeholder="用逗号分隔"
          />
        </label>
        <div className="settings-kv">
          <span>连载状态</span>
          <div className="segmented" role="group" aria-label="连载状态">
            {(
              [
                { value: "auto", label: "自动识别" },
                { value: "ongoing", label: "连载中" },
                { value: "completed", label: "已完结" },
              ] as const
            ).map((option) => (
              <button
                key={option.value}
                type="button"
                className={
                  draftStatus === option.value
                    ? "segmented-item active"
                    : "segmented-item"
                }
                aria-pressed={draftStatus === option.value}
                onClick={() => setDraftStatus(option.value)}
              >
                {option.label}
              </button>
            ))}
          </div>
        </div>
        <label className="update-checkbox settings-checkbox-row metadata-comicinfo-row">
          <input
            type="checkbox"
            aria-label="同步写入本地文件夹 ComicInfo.xml"
            checked={writeComicInfo}
            disabled={!comic.localPath}
            onChange={(event) => setWriteComicInfo(event.target.checked)}
          />
          <span>
            同步写入本地文件夹 ComicInfo.xml
            {!comic.localPath ? "（本地文件夹不存在，仅更新索引库）" : ""}
          </span>
        </label>
        {(onPickExternalCover || onSetCoverBytes) && (
          <div className="metadata-cover-tools">
            <span className="muted">自定义封面</span>
            <div className="metadata-cover-actions">
              {onPickExternalCover && (
                <button
                  type="button"
                  className="secondary-action compact-action"
                  disabled={isUpdatingCover}
                  onClick={() => void handlePickFileButton()}
                >
                  <ImagePlus size={14} aria-hidden="true" />
                  <span>选择本地图片文件…</span>
                </button>
              )}
              {onSetCoverBytes && (
                <button
                  type="button"
                  className="secondary-action compact-action"
                  disabled={isUpdatingCover}
                  onClick={() => void handlePasteButton()}
                >
                  <ClipboardPaste size={14} aria-hidden="true" />
                  <span>粘贴剪贴板图片（Ctrl+V）</span>
                </button>
              )}
            </div>
            {coverMessage && (
              <p className="settings-hint metadata-cover-msg" role="status">
                {coverMessage}
              </p>
            )}
          </div>
        )}
        <div className="modal-actions">
          <button type="button" className="secondary-action" onClick={onClose}>
            取消
          </button>
          <button type="submit" className="primary-action">
            保存
          </button>
        </div>
      </form>
    </div>
  );
}
