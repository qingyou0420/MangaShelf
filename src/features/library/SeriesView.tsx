import { memo, useEffect, useMemo, useRef, useState } from "react";
import {
  ArrowDownUp,
  BookMarked,
  CheckCheck,
  ChevronLeft,
  ClipboardPaste,
  Compass,
  ImagePlus,
  LocateFixed,
  Play,
  RefreshCw,
  Search,
  Sparkles,
  Star,
} from "lucide-react";
import { OverflowMenu } from "../../components/OverflowMenu";
import { Select } from "../../components/Select";
import { toAssetUrl } from "../../lib/api";
import {
  SERIES_CHAPTER_SORT_DESC_KEY,
  inferSourcePlatformLabel,
  loadSeriesChapterSortDesc,
  resolveUpdatedChapterIds,
  saveSeriesChapterSortDesc,
  sortSeriesChapters,
} from "../../lib/chapters";
import {
  readClipboardImageBytes,
  readPasteEventImageBytes,
} from "../../lib/coverClipboard";
import { lastReadChapterLabel } from "../../lib/progress";
import {
  shouldIgnoreModalEscape,
  useModalFocusTrap,
} from "../../hooks/useModalFocusTrap";
import { useWindowVirtualGrid } from "../../hooks/useWindowVirtualGrid";
import type { LibraryComic, LocalChapter } from "../../lib/types";
import { MetadataDialog, type MetadataDraft } from "./MetadataDialog";

export {
  SERIES_CHAPTER_SORT_DESC_KEY,
  inferSourcePlatformLabel,
  loadSeriesChapterSortDesc,
  resolveUpdatedChapterIds,
  saveSeriesChapterSortDesc,
  sortSeriesChapters,
};

interface SeriesViewProps {
  comic: LibraryComic;
  chapters?: LocalChapter[];
  chaptersMessage?: string;
  onBack?: () => void;
  onRead?: (comic: LibraryComic, chapter?: LocalChapter) => void;
  onToggleFavorite?: (comic: LibraryComic) => void;
  onSaveMetadata?: (comic: LibraryComic, draft: MetadataDraft) => void;
  onMarkReadUpTo?: (comic: LibraryComic, chapter: LocalChapter) => void;
  onOpenFolder?: (path: string) => void;
  onRescan?: (comic: LibraryComic) => void;
  onPackLooseChapters?: (comic: LibraryComic) => Promise<void> | void;
  onSlimToWebp?: (comic: LibraryComic) => Promise<void> | void;
  onCheckSingleUpdate?: (comic: LibraryComic) => Promise<void> | void;
  onDismissComicUpdate?: (comic: LibraryComic) => void;
  onListCovers?: (comic: LibraryComic) => Promise<string[]>;
  onSetCover?: (comic: LibraryComic, sourcePath: string) => void;
  onPickExternalCover?: (comic: LibraryComic) => Promise<boolean> | void;
  onSetCoverBytes?: (
    comic: LibraryComic,
    imageBytes: number[],
  ) => Promise<boolean> | void;
  onClearProgress?: (comic: LibraryComic) => void;
  onDeleteComic?: (comic: LibraryComic) => void;
  onDiscoverAuthor?: (author: string) => void;
}

export const SeriesView = memo(function SeriesView({
  comic,
  chapters = [],
  chaptersMessage,
  onBack,
  onRead,
  onToggleFavorite,
  onSaveMetadata,
  onMarkReadUpTo,
  onOpenFolder,
  onRescan,
  onPackLooseChapters,
  onSlimToWebp,
  onCheckSingleUpdate,
  onDismissComicUpdate,
  onListCovers,
  onSetCover,
  onPickExternalCover,
  onSetCoverBytes,
  onClearProgress,
  onDeleteComic,
  onDiscoverAuthor,
}: SeriesViewProps) {
  const [editing, setEditing] = useState(false);
  const [isCheckingUpdate, setIsCheckingUpdate] = useState(false);
  const [isPackingCbz, setIsPackingCbz] = useState(false);
  const [isSlimmingWebp, setIsSlimmingWebp] = useState(false);
  const [coverCandidates, setCoverCandidates] = useState<string[]>();
  const [coverPickerNotice, setCoverPickerNotice] = useState<string | null>(null);
  const [isUpdatingCover, setIsUpdatingCover] = useState(false);
  const [kindFilter, setKindFilter] = useState<
    "all" | "regular" | "volume" | "machine_translation" | "other"
  >("all");
  const [chapterQuery, setChapterQuery] = useState("");
  const [sortDesc, setSortDesc] = useState<boolean>(loadSeriesChapterSortDesc);
  const chapterListRef = useRef<HTMLUListElement>(null);
  const coverPickerModalRef = useRef<HTMLDivElement>(null);
  useModalFocusTrap(coverPickerModalRef, Boolean(coverCandidates));

  const continueLabel = lastReadChapterLabel(comic);
  const canRead = Boolean(comic.localPath);
  const sourcePlatform = inferSourcePlatformLabel(comic.sourceUri || comic.id);
  const updatedChapterIds = useMemo(
    () => resolveUpdatedChapterIds(chapters, comic),
    [chapters, comic],
  );
  const hasUpdateBadge =
    Boolean(comic.shelfUpdateNote?.trim()) || updatedChapterIds.size > 0;

  const { firstChapter, latestChapter } = useMemo(() => {
    if (chapters.length === 0) {
      return { firstChapter: undefined, latestChapter: undefined };
    }
    const regulars = chapters.filter((ch) => ch.specialKind === "regular");
    const pool = regulars.length > 0 ? regulars : chapters;
    const asc = sortSeriesChapters(pool, false);
    return {
      firstChapter: asc[0],
      latestChapter: asc[asc.length - 1],
    };
  }, [chapters]);

  async function handleTriggerSingleUpdate() {
    if (!onCheckSingleUpdate || isCheckingUpdate) {
      return;
    }
    setIsCheckingUpdate(true);
    try {
      await onCheckSingleUpdate(comic);
    } finally {
      setIsCheckingUpdate(false);
    }
  }
  const visibleChapters = useMemo(() => {
    const q = chapterQuery.trim().toLowerCase();
    const filtered = chapters.filter((chapter) => {
      if (kindFilter !== "all" && chapter.specialKind !== kindFilter) {
        return false;
      }
      if (q && !chapter.title.toLowerCase().includes(q)) {
        return false;
      }
      return true;
    });
    return sortSeriesChapters(filtered, sortDesc);
  }, [chapters, kindFilter, chapterQuery, sortDesc]);

  const virtualChapters = useWindowVirtualGrid({
    totalCount: visibleChapters.length,
    estimatedRowHeight: 46,
    defaultColumns: 3,
    overscanRows: 8,
    thresholdCount: 240,
    rowGap: 8,
    layoutKey: `${comic.id}:${kindFilter}:${sortDesc}:${visibleChapters.length}`,
  });
  const renderedChapters = useMemo(
    () =>
      visibleChapters.slice(
        virtualChapters.startIndex,
        virtualChapters.endIndex,
      ),
    [visibleChapters, virtualChapters.startIndex, virtualChapters.endIndex],
  );

  useEffect(() => {
    if (!coverCandidates) {
      return;
    }
    function onKeyDown(event: KeyboardEvent) {
      if (!shouldIgnoreModalEscape(event)) {
        setCoverCandidates(undefined);
        setCoverPickerNotice(null);
      }
    }
    function onPaste(event: ClipboardEvent) {
      if (!onSetCoverBytes) {
        return;
      }
      const hasImage = Array.from(event.clipboardData?.items ?? []).some((item) =>
        item.type.toLowerCase().startsWith("image/"),
      );
      if (!hasImage && !(event.clipboardData?.files?.length)) {
        return;
      }
      event.preventDefault();
      setIsUpdatingCover(true);
      setCoverPickerNotice(null);
      void readPasteEventImageBytes(event.clipboardData)
        .then(async (bytes) => {
          if (!bytes || bytes.length === 0) {
            setCoverPickerNotice("剪贴板中没有可用图片");
            return;
          }
          const ok = await onSetCoverBytes(comic, bytes);
          if (ok !== false) {
            setCoverCandidates(undefined);
            setCoverPickerNotice(null);
          }
        })
        .catch((cause) => {
          setCoverPickerNotice(
            cause instanceof Error ? cause.message : String(cause),
          );
        })
        .finally(() => setIsUpdatingCover(false));
    }
    window.addEventListener("keydown", onKeyDown);
    window.addEventListener("paste", onPaste);
    return () => {
      window.removeEventListener("keydown", onKeyDown);
      window.removeEventListener("paste", onPaste);
    };
  }, [coverCandidates, comic, onSetCoverBytes]);

  async function handlePickExternalCoverClick() {
    if (!onPickExternalCover || isUpdatingCover) {
      return;
    }
    setIsUpdatingCover(true);
    setCoverPickerNotice(null);
    try {
      const ok = await onPickExternalCover(comic);
      if (ok) {
        setCoverCandidates(undefined);
        setCoverPickerNotice(null);
      }
    } finally {
      setIsUpdatingCover(false);
    }
  }

  async function handlePasteClipboardCoverClick() {
    if (!onSetCoverBytes || isUpdatingCover) {
      return;
    }
    setIsUpdatingCover(true);
    setCoverPickerNotice(null);
    try {
      const bytes = await readClipboardImageBytes();
      if (!bytes || bytes.length === 0) {
        setCoverPickerNotice("剪贴板中没有图片，可直接截图或复制图片后按 Ctrl+V 粘贴");
        return;
      }
      const ok = await onSetCoverBytes(comic, bytes);
      if (ok !== false) {
        setCoverCandidates(undefined);
        setCoverPickerNotice(null);
      }
    } catch {
      setCoverPickerNotice("无法直接读取剪贴板，请在此弹窗中按 Ctrl+V 粘贴图片");
    } finally {
      setIsUpdatingCover(false);
    }
  }

  function handleLocateCurrent() {
    const currentEl = chapterListRef.current?.querySelector<HTMLElement>(
      ".series-chapter-item.current",
    );
    if (currentEl && typeof currentEl.scrollIntoView === "function") {
      currentEl.scrollIntoView({ behavior: "smooth", block: "center" });
      currentEl.focus();
      return;
    }
    if (!comic.lastReadChapterId) {
      return;
    }
    const targetIdx = visibleChapters.findIndex(
      (ch) => ch.id === comic.lastReadChapterId,
    );
    if (targetIdx >= 0) {
      virtualChapters.scrollToIndex(targetIdx, "center");
    }
  }

  function handleToggleSortDesc() {
    setSortDesc((prev) => {
      const next = !prev;
      saveSeriesChapterSortDesc(next);
      return next;
    });
  }

  return (
    <section className="view series-view" aria-labelledby="series-title">
      <div className="view-header">
        {onBack && (
          <button
            type="button"
            className="secondary-action compact-action"
            onClick={onBack}
          >
            <ChevronLeft size={16} aria-hidden="true" />
            返回
          </button>
        )}
        <h1 id="series-title">{comic.name}</h1>
      </div>

      <div className="series-layout">
        <div className="series-hero">
          {comic.coverPath && (
            <div
              className="series-hero-glow"
              style={{ backgroundImage: `url("${toAssetUrl(comic.coverPath)}")` }}
            />
          )}
          {comic.coverPath ? (
            <img
              className="series-cover"
              src={toAssetUrl(comic.coverPath)}
              alt=""
            />
          ) : (
            <div className="series-cover placeholder" aria-hidden="true">
              <BookMarked size={36} />
            </div>
          )}
          <div className="series-meta">
            {comic.author && (
              <div className="series-author-row">
                <p className="muted">{comic.author}</p>
                {onDiscoverAuthor && (
                  <button
                    type="button"
                    className="series-discover-author-btn"
                    title={`在「发现新漫」中搜索作者「${comic.author}」的未入库新作`}
                    onClick={() => onDiscoverAuthor(comic.author!)}
                  >
                    <Compass size={13} aria-hidden="true" />
                    <span>搜作者新作</span>
                  </button>
                )}
              </div>
            )}
            <p className="muted series-meta-line">
              {sourcePlatform ? `${sourcePlatform} · ` : ""}
              {comic.scanStatus === "imported" && comic.chapterCount === 0
                ? "排队下载中"
                : comic.localPath
                  ? `${comic.chapterCount} 话`
                  : comic.scanStatus === "missing"
                    ? "文件夹已不在"
                    : "待扫描"}
              {comic.seriesStatus && (
                <>
                  {" · "}
                  <span
                    className={`series-status-chip ${comic.seriesStatus}`}
                    data-testid="series-status-badge"
                  >
                    {comic.seriesStatus === "completed" ? "已完结" : "连载中"}
                  </span>
                </>
              )}
            </p>
            {comic.tags.length > 0 && (
              <div className="tag-row">
                {comic.tags.map((tag) => (
                  <span className="tag" key={tag}>
                    {tag}
                  </span>
                ))}
              </div>
            )}
            <div className="series-actions">
              <button
                type="button"
                className="primary-action"
                disabled={!canRead}
                onClick={() => onRead?.(comic)}
              >
                {continueLabel ? "继续阅读" : "开始阅读"}
              </button>
              {onCheckSingleUpdate && (
                <button
                  type="button"
                  className="secondary-action compact-action"
                  disabled={isCheckingUpdate}
                  title="立即向漫画源检测此漫画是否有最新章节并自动加入下载"
                  onClick={() => void handleTriggerSingleUpdate()}
                >
                  <RefreshCw
                    size={15}
                    className={isCheckingUpdate ? "spin-icon" : ""}
                    aria-hidden="true"
                  />
                  <span>{isCheckingUpdate ? "检测中…" : "检测更新"}</span>
                </button>
              )}
              <button
                type="button"
                className={comic.favorited ? "icon-action active" : "icon-action"}
                aria-label={comic.favorited ? "取消收藏" : "收藏"}
                onClick={() => onToggleFavorite?.(comic)}
              >
                <Star size={16} fill={comic.favorited ? "currentColor" : "none"} />
              </button>
              <OverflowMenu
                items={[
                  {
                    id: "dismiss-update",
                    label: "消除更新提示",
                    hidden: !onDismissComicUpdate || !hasUpdateBadge,
                    onSelect: () => onDismissComicUpdate?.(comic),
                  },
                  {
                    id: "edit",
                    label: "编辑元数据",
                    onSelect: () => setEditing(true),
                  },
                  {
                    id: "folder",
                    label: "打开文件夹",
                    hidden: !comic.localPath,
                    onSelect: () => onOpenFolder?.(comic.localPath ?? ""),
                  },
                  {
                    id: "rescan",
                    label: "重新扫描",
                    hidden: !comic.localPath,
                    onSelect: () => onRescan?.(comic),
                  },
                  {
                    id: "cover",
                    label: "选择封面",
                    hidden:
                      !onListCovers && !onPickExternalCover && !onSetCoverBytes,
                    onSelect: () => {
                      setCoverPickerNotice(null);
                      if (onListCovers && comic.localPath) {
                        void onListCovers(comic)
                          .then((paths) => setCoverCandidates(paths ?? []))
                          .catch(() => setCoverCandidates([]));
                      } else {
                        setCoverCandidates([]);
                      }
                    },
                  },
                  {
                    id: "pack-cbz",
                    label: isPackingCbz ? "正在打包 .cbz…" : "将散图章节打包为 .cbz",
                    hidden: !comic.localPath || !onPackLooseChapters,
                    disabled: isPackingCbz,
                    dividerBefore: true,
                    onSelect: () => {
                      if (isPackingCbz) {
                        return;
                      }
                      setIsPackingCbz(true);
                      void Promise.resolve(onPackLooseChapters?.(comic)).finally(() => {
                        setIsPackingCbz(false);
                      });
                    },
                  },
                  {
                    id: "slim-webp",
                    label: isSlimmingWebp
                      ? "正在 WebP 无损瘦身…"
                      : "WebP .cbz 无损画质瘦身",
                    hidden: !comic.localPath || !onSlimToWebp,
                    disabled: isSlimmingWebp,
                    dividerBefore: !onPackLooseChapters,
                    onSelect: () => {
                      if (isSlimmingWebp) {
                        return;
                      }
                      setIsSlimmingWebp(true);
                      void Promise.resolve(onSlimToWebp?.(comic)).finally(() => {
                        setIsSlimmingWebp(false);
                      });
                    },
                  },
                  {
                    id: "clear",
                    label: "清除进度",
                    hidden: !onClearProgress || !comic.lastReadAt,
                    dividerBefore: true,
                    onSelect: () => onClearProgress?.(comic),
                  },
                  {
                    id: "delete",
                    label: comic.localPath ? "删除漫画（移入回收站）" : "删除书库索引",
                    hidden: !onDeleteComic,
                    danger: true,
                    dividerBefore: !onClearProgress || !comic.lastReadAt,
                    onSelect: () => onDeleteComic?.(comic),
                  },
                ]}
              />
            </div>
            {continueLabel && (
              <p className="muted">
                上次读到 {continueLabel}
                {comic.readProgressPage > 0
                  ? ` · 第 ${comic.readProgressPage + 1} 页`
                  : ""}
              </p>
            )}
          </div>
        </div>

        <div className="series-chapters">
          <div className="series-chapters-head">
            <div className="series-chapters-title-row">
              <h2>目录</h2>
              {visibleChapters.length > 0 && (
                <span className="muted series-chapters-count">
                  共 {visibleChapters.length} 话
                </span>
              )}
            </div>
            <div className="series-chapters-controls">
              {chapters.length > 6 && (
                <label className="search-field compact series-chapter-search">
                  <Search size={13} aria-hidden="true" />
                  <input
                    type="search"
                    value={chapterQuery}
                    placeholder="筛选章节…"
                    onChange={(event) => setChapterQuery(event.target.value)}
                    aria-label="筛选章节"
                  />
                </label>
              )}
              {canRead && onRead && firstChapter && (
                <button
                  type="button"
                  className="secondary-action compact-action series-quick-jump-btn"
                  onClick={() => onRead(comic, firstChapter)}
                  title="从首话开始阅读"
                >
                  <Play size={13} aria-hidden="true" />
                  <span>读首话</span>
                </button>
              )}
              {canRead &&
                onRead &&
                latestChapter &&
                latestChapter.id !== firstChapter?.id && (
                  <button
                    type="button"
                    className="secondary-action compact-action series-quick-jump-btn"
                    onClick={() => onRead(comic, latestChapter)}
                    title="直达最新一话"
                  >
                    <Sparkles size={13} aria-hidden="true" />
                    <span>读最新话</span>
                  </button>
                )}
              {comic.lastReadChapterId &&
                visibleChapters.some((ch) => ch.id === comic.lastReadChapterId) && (
                  <button
                    type="button"
                    className="secondary-action compact-action series-locate-btn"
                    onClick={handleLocateCurrent}
                    title="滚动定位到上次阅读的章节"
                  >
                    <LocateFixed size={14} aria-hidden="true" />
                    <span>定位上次读到</span>
                  </button>
                )}
              <button
                type="button"
                className="secondary-action compact-action series-sort-btn"
                aria-label={
                  sortDesc
                    ? "章节排序：当前倒序（最新话在前），点击切换为正序"
                    : "章节排序：当前正序（第1话在前），点击切换为倒序"
                }
                title={
                  sortDesc
                    ? "当前按章节话数倒序（最新话在最前），点击切换为正序"
                    : "当前按章节话数正序（第1话在最前），点击切换为倒序"
                }
                onClick={handleToggleSortDesc}
              >
                <ArrowDownUp size={14} aria-hidden="true" />
                <span>{sortDesc ? "话数倒序 ↓" : "话数正序 ↑"}</span>
              </button>
              {chapters.length > 0 && (
                <Select
                  label="章节类型"
                  value={kindFilter}
                  options={[
                    { value: "all", label: "全部" },
                    { value: "regular", label: "话" },
                    { value: "volume", label: "卷" },
                    { value: "machine_translation", label: "机翻" },
                    { value: "other", label: "其他" },
                  ]}
                  onChange={setKindFilter}
                />
              )}
            </div>
          </div>
          {visibleChapters.length === 0 ? (
            <p className="muted">{chaptersMessage || "无章节"}</p>
          ) : (
            <ul
              className={
                virtualChapters.isVirtualized
                  ? "series-chapter-list is-virtualized"
                  : "series-chapter-list"
              }
              ref={(node) => {
                chapterListRef.current = node;
                (
                  virtualChapters.containerRef as React.MutableRefObject<HTMLElement | null>
                ).current = node;
              }}
              style={
                virtualChapters.isVirtualized
                  ? {
                      paddingTop: `${virtualChapters.paddingTop}px`,
                      paddingBottom: `${virtualChapters.paddingBottom}px`,
                    }
                  : undefined
              }
            >
              {renderedChapters.map((chapter) => {
                const isCurrent = comic.lastReadChapterId === chapter.id;
                const isUpdated = updatedChapterIds.has(chapter.id);
                const hasStarted = chapter.readProgressPage > 0 || isCurrent;
                const isCompleted =
                  chapter.pageCount > 0 &&
                  hasStarted &&
                  chapter.readProgressPage + 1 >= chapter.pageCount;
                const isInProgress = hasStarted && !isCompleted;
                const isRead = chapter.readProgressPage > 0 && !isCurrent;
                const displayReadPage = Math.min(
                  chapter.readProgressPage + 1,
                  Math.max(chapter.pageCount, 1),
                );
                return (
                  <li className="series-chapter-row" key={chapter.id}>
                    <button
                      type="button"
                      className={[
                        "series-chapter-item",
                        isCurrent ? "current" : "",
                        isUpdated ? "updated" : "",
                        isRead ? "read" : "",
                        isCompleted ? "completed" : "",
                        isInProgress ? "in-progress" : "",
                      ]
                        .filter(Boolean)
                        .join(" ")}
                      disabled={!canRead}
                      onClick={() => onRead?.(comic, chapter)}
                    >
                      <span className="series-chapter-title-row">
                        <span className="series-chapter-title-text">
                          {chapter.title}
                        </span>
                        {isUpdated && (
                          <span
                            className="chapter-update-badge"
                            data-testid="chapter-update-badge"
                            title="最新更新章节"
                          >
                            新
                          </span>
                        )}
                      </span>
                      <span className="muted">
                        {hasStarted
                          ? `${displayReadPage}/${chapter.pageCount} 页`
                          : `${chapter.pageCount} 页`}
                      </span>
                    </button>
                    {canRead && onMarkReadUpTo && (
                      <button
                        type="button"
                        className="chapter-mark-read-btn"
                        aria-label="标至此处已读"
                        title="将此话及之前所有章节标为已读并消除更新角标"
                        onClick={() => onMarkReadUpTo(comic, chapter)}
                      >
                        <CheckCheck size={13} aria-hidden="true" />
                        <span>标至已读</span>
                      </button>
                    )}
                  </li>
                );
              })}
            </ul>
          )}
        </div>
      </div>

      {coverCandidates && (
        <div
          className="modal-backdrop"
          role="presentation"
          onClick={() => {
            setCoverCandidates(undefined);
            setCoverPickerNotice(null);
          }}
        >
          <div
            ref={coverPickerModalRef}
            className="modal-dialog cover-picker-modal"
            role="dialog"
            aria-modal="true"
            tabIndex={-1}
            aria-label="选择封面"
            onClick={(event) => event.stopPropagation()}
          >
            <div className="modal-header">
              <h2>选择封面</h2>
            </div>
            {(onPickExternalCover || onSetCoverBytes) && (
              <div className="cover-picker-toolbar">
                {onPickExternalCover && (
                  <button
                    type="button"
                    className="secondary-action compact-action"
                    disabled={isUpdatingCover}
                    onClick={() => void handlePickExternalCoverClick()}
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
                    onClick={() => void handlePasteClipboardCoverClick()}
                  >
                    <ClipboardPaste size={14} aria-hidden="true" />
                    <span>粘贴剪贴板图片（Ctrl+V）</span>
                  </button>
                )}
              </div>
            )}
            {coverPickerNotice && (
              <p className="settings-hint cover-picker-notice" role="status">
                {coverPickerNotice}
              </p>
            )}
            {coverCandidates.length > 0 ? (
              <div className="cover-picker-grid">
                {coverCandidates.map((path) => (
                  <button
                    type="button"
                    key={path}
                    className="cover-picker-item"
                    onClick={() => {
                      onSetCover?.(comic, path);
                      setCoverCandidates(undefined);
                      setCoverPickerNotice(null);
                    }}
                  >
                    <img src={toAssetUrl(path)} alt="" />
                  </button>
                ))}
              </div>
            ) : (
              <p className="muted cover-picker-empty">
                漫画目录中暂无内置候选图，可点击上方按钮选择外部图片或直接按 Ctrl+V 粘贴剪贴板图片。
              </p>
            )}
            <div className="modal-actions">
              <button
                type="button"
                className="secondary-action"
                onClick={() => {
                  setCoverCandidates(undefined);
                  setCoverPickerNotice(null);
                }}
              >
                取消
              </button>
            </div>
          </div>
        </div>
      )}

      {editing && (
        <MetadataDialog
          comic={comic}
          onClose={() => setEditing(false)}
          onPickExternalCover={onPickExternalCover}
          onSetCoverBytes={onSetCoverBytes}
          onSave={(draft) => {
            onSaveMetadata?.(comic, draft);
            setEditing(false);
          }}
        />
      )}
    </section>
  );
});
