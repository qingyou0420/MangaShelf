import {
  memo,
  useDeferredValue,
  useEffect,
  useMemo,
  useRef,
  useState,
  type MouseEvent as ReactMouseEvent,
} from "react";
import { toAssetUrl } from "../../lib/api";
import {
  AlertTriangle,
  ArrowDownUp,
  BookMarked,
  Check,
  CheckCheck,
  ChevronDown,
  ChevronLeft,
  ChevronRight,
  ChevronUp,
  DownloadCloud,
  FolderOpen,
  FolderPlus,
  FolderSearch,
  GitMerge,
  LayoutGrid,
  Link2,
  ListChecks,
  Pencil,
  Play,
  RefreshCw,
  Search,
  Star,
  Tag,
  Trash2,
  X,
} from "lucide-react";
import { Select } from "../../components/Select";
import {
  loadLibraryViewPrefs,
  saveLibraryViewPrefs,
} from "../../lib/defaults";
import { coverProgress, lastReadChapterLabel } from "../../lib/progress";
import {
  compileSearchQuery,
  matchesCompiledLibraryQuery,
} from "../../lib/searchQuery";
import { REMOTE_URI_RE, remoteUriForComic } from "../../lib/sources";
import { useWindowVirtualGrid } from "../../hooks/useWindowVirtualGrid";

export { REMOTE_URI_RE, remoteUriForComic };
import type {
  ComicCollection,
  LibraryComic,
  ScanProgress,
} from "../../lib/types";
import { MetadataDialog, type MetadataDraft } from "./MetadataDialog";

type LibraryFilter =
  | "all"
  | "updated"
  | "favorited"
  | "recent"
  | "reading"
  | "completed"
  | "missing";
type LibrarySort = "name" | "recent" | "chapters" | "updated";
type GridDensity = "compact" | "standard" | "large";

const GRID_DENSITY_KEY = "manga-library.grid-density.v1";
const CONTINUE_SHELF_COLLAPSED_KEY = "manga-library.continue-shelf-collapsed.v1";

function loadContinueShelfCollapsed(): boolean {
  try {
    return window.localStorage.getItem(CONTINUE_SHELF_COLLAPSED_KEY) === "1";
  } catch {
    return false;
  }
}

function saveContinueShelfCollapsed(collapsed: boolean): void {
  try {
    window.localStorage.setItem(
      CONTINUE_SHELF_COLLAPSED_KEY,
      collapsed ? "1" : "0",
    );
  } catch {
    // Ignore storage errors
  }
}

function loadGridDensity(): GridDensity {
  try {
    const raw = window.localStorage.getItem(GRID_DENSITY_KEY);
    if (raw === "compact" || raw === "large") {
      return raw;
    }
    return "standard";
  } catch {
    return "standard";
  }
}

function saveGridDensity(density: GridDensity): void {
  try {
    window.localStorage.setItem(GRID_DENSITY_KEY, density);
  } catch {
    // Ignore storage errors
  }
}

const zhCollator = new Intl.Collator("zh", { numeric: true });

interface LibraryViewProps {
  comics: LibraryComic[];
  collections?: ComicCollection[];
  onCreateCollection?: (name: string) => void;
  onRenameCollection?: (collectionId: string, name: string) => void;
  onReorderCollections?: (collectionIds: string[]) => void;
  onDeleteCollection?: (collectionId: string) => void;
  onUpdateCollectionComics?: (
    collectionId: string,
    comicIds: string[],
    add: boolean,
  ) => void;
  onBatchUpdateComics?: (params: {
    comicIds: string[];
    favorited?: boolean;
    addTags?: string[];
    seriesStatus?: string;
  }) => void;
  onOpenSeries?: (comic: LibraryComic) => void;
  onReadComic?: (comic: LibraryComic) => void;
  onScanLibrary?: () => void;
  onCancelScan?: () => void;
  onToggleFavorite?: (comic: LibraryComic) => void;
  onSaveMetadata?: (comic: LibraryComic, draft: MetadataDraft) => void;
  onPickExternalCover?: (comic: LibraryComic) => Promise<boolean> | void;
  onSetCoverBytes?: (
    comic: LibraryComic,
    imageBytes: number[],
  ) => Promise<boolean> | void;
  onPickBookshelf?: () => void;
  onDeleteComic?: (comic: LibraryComic) => void;
  onDeleteMissingComics?: () => void;
  onRedownloadMissingComic?: (remoteUri: string) => void;
  onDismissComicUpdate?: (comic: LibraryComic) => void;
  onDismissAllUpdates?: () => void;
  onOpenUpdateCenter?: () => void;
  onOpenUrlImport?: () => void;
  onOpenDedupBind?: () => void;
  pendingUpdateCount?: number;
  activeUpdateTasks?: number;
  isUpdateRunning?: boolean;
  isScanning?: boolean;
  scanProgress?: ScanProgress;
  failedItems?: Array<{ title: string; error: string }>;
  bookshelfMissing?: boolean;
  baselineCompleted?: boolean;
  initialScrollY?: number;
  externalQuery?: string;
  onConsumeExternalQuery?: () => void;
}

const filters: Array<{ id: LibraryFilter; label: string }> = [
  { id: "all", label: "全部" },
  { id: "updated", label: "有更新" },
  { id: "favorited", label: "收藏" },
  { id: "recent", label: "最近阅读" },
  { id: "reading", label: "阅读中" },
  { id: "completed", label: "已完结" },
  { id: "missing", label: "未匹配" },
];

const sorts: Array<{ id: LibrarySort; label: string }> = [
  { id: "updated", label: "最近更新" },
  { id: "chapters", label: "章节数" },
  { id: "recent", label: "最近阅读" },
  { id: "name", label: "名称" },
];

export const LibraryView = memo(function LibraryView({
  comics,
  collections = [],
  onCreateCollection,
  onRenameCollection,
  onReorderCollections,
  onDeleteCollection,
  onUpdateCollectionComics,
  onBatchUpdateComics,
  onOpenSeries,
  onReadComic,
  onScanLibrary,
  onCancelScan,
  onToggleFavorite,
  onSaveMetadata,
  onPickExternalCover,
  onSetCoverBytes,
  onPickBookshelf,
  onDeleteComic,
  onDeleteMissingComics,
  onRedownloadMissingComic,
  onDismissComicUpdate,
  onDismissAllUpdates,
  onOpenUpdateCenter,
  onOpenUrlImport,
  onOpenDedupBind,
  pendingUpdateCount = 0,
  activeUpdateTasks = 0,
  isUpdateRunning = false,
  isScanning = false,
  scanProgress,
  failedItems = [],
  bookshelfMissing = false,
  baselineCompleted = false,
  initialScrollY = 0,
  externalQuery,
  onConsumeExternalQuery,
}: LibraryViewProps) {
  const stored = loadLibraryViewPrefs();
  const [activeFilter, setActiveFilter] = useState<LibraryFilter>(stored.filter);
  const [sortBy, setSortBy] = useState<LibrarySort>(stored.sort);
  const [sortDesc, setSortDesc] = useState(stored.sortDesc);
  const [query, setQuery] = useState(stored.query);
  const deferredQuery = useDeferredValue(query);
  const [gridDensity, setGridDensity] = useState<GridDensity>(loadGridDensity);
  const [continueShelfCollapsed, setContinueShelfCollapsed] = useState<boolean>(
    loadContinueShelfCollapsed,
  );
  const [editing, setEditing] = useState<LibraryComic>();
  const [selectedIndex, setSelectedIndex] = useState(-1);
  const [failedOpen, setFailedOpen] = useState(false);
  const [activeCollectionId, setActiveCollectionId] = useState<string | null>(
    stored.collectionId ?? null,
  );
  const [creatingCollection, setCreatingCollection] = useState(false);
  const [newCollectionName, setNewCollectionName] = useState("");
  const [renamingCollection, setRenamingCollection] = useState(false);
  const [renameCollectionInput, setRenameCollectionInput] = useState("");
  const [dragOverCollectionId, setDragOverCollectionId] = useState<string | null>(
    null,
  );
  const [batchMode, setBatchMode] = useState(false);
  const [selectedBatchIds, setSelectedBatchIds] = useState<Set<string>>(
    () => new Set(),
  );
  const [batchTagInput, setBatchTagInput] = useState("");
  const searchRef = useRef<HTMLInputElement>(null);
  const failedRef = useRef<HTMLDivElement>(null);
  const lastBatchAnchorIdRef = useRef<string | null>(null);
  const draggingComicIdsRef = useRef<string[]>([]);

  useEffect(() => {
    if (externalQuery && externalQuery.trim()) {
      setActiveFilter("all");
      setActiveCollectionId(null);
      setQuery(externalQuery.trim());
      onConsumeExternalQuery?.();
    }
  }, [externalQuery, onConsumeExternalQuery]);

  useEffect(() => {
    if (!failedOpen) {
      return;
    }
    function handleOutside(event: MouseEvent) {
      if (!failedRef.current?.contains(event.target as Node)) {
        setFailedOpen(false);
      }
    }
    function handleKey(event: KeyboardEvent) {
      if (event.key === "Escape") {
        setFailedOpen(false);
      }
    }
    window.addEventListener("mousedown", handleOutside);
    window.addEventListener("keydown", handleKey);
    return () => {
      window.removeEventListener("mousedown", handleOutside);
      window.removeEventListener("keydown", handleKey);
    };
  }, [failedOpen]);

  const recentReadingComics = useMemo(() => {
    return comics
      .filter((comic) => comic.lastReadAt && comic.localPath)
      .slice()
      .sort((a, b) => (b.lastReadAt ?? "").localeCompare(a.lastReadAt ?? ""))
      .slice(0, 6);
  }, [comics]);

  const continueComic = recentReadingComics[0];

  const updatedComicCount = useMemo(
    () => comics.filter((comic) => Boolean(coverUpdateBadge(comic))).length,
    [comics],
  );

  const missingComicCount = useMemo(
    () =>
      comics.filter(
        (comic) => !comic.localPath && comic.scanStatus === "missing",
      ).length,
    [comics],
  );

  const visibleComics = useMemo(() => {
    const compiledQuery = compileSearchQuery(deferredQuery);
    const hasQuery = compiledQuery.length > 0;
    const filtered = comics.filter((comic) => {
      if (
        activeCollectionId &&
        !(comic.collectionIds ?? []).includes(activeCollectionId)
      ) {
        return false;
      }
      if (activeFilter === "updated" && !coverUpdateBadge(comic)) {
        return false;
      }
      if (activeFilter === "favorited" && !comic.favorited) {
        return false;
      }
      if (activeFilter === "recent" && !comic.lastReadAt) {
        return false;
      }
      if (
        activeFilter === "reading" &&
        (!comic.lastReadAt || coverProgress(comic) >= 0.99)
      ) {
        return false;
      }
      if (activeFilter === "completed" && comic.seriesStatus !== "completed") {
        return false;
      }
      if (
        activeFilter === "missing" &&
        (comic.localPath || comic.scanStatus === "imported")
      ) {
        return false;
      }
      if (!hasQuery) {
        return true;
      }
      return matchesCompiledLibraryQuery(comic, compiledQuery);
    });

    return filtered.sort((a, b) => {
      if (sortBy === "updated") {
        const aHasUnreadUpdate = Boolean(a.shelfUpdateNote?.trim());
        const bHasUnreadUpdate = Boolean(b.shelfUpdateNote?.trim());
        if (aHasUnreadUpdate !== bHasUnreadUpdate) {
          return aHasUnreadUpdate ? -1 : 1;
        }
        const aTime = a.shelfUpdatedAt ?? "";
        const bTime = b.shelfUpdatedAt ?? "";
        if (aTime !== bTime) {
          // Always keep comics that have an update timestamp ahead of those without one
          if (!aTime) return 1;
          if (!bTime) return -1;
          return sortDesc
            ? bTime.localeCompare(aTime)
            : aTime.localeCompare(bTime);
        }
        return zhCollator.compare(a.name, b.name);
      }
      if (sortBy === "chapters") {
        const diff = sortDesc
          ? (b.chapterCount ?? 0) - (a.chapterCount ?? 0)
          : (a.chapterCount ?? 0) - (b.chapterCount ?? 0);
        return diff || zhCollator.compare(a.name, b.name);
      }
      if (sortBy === "recent") {
        const aRead = a.lastReadAt ?? "";
        const bRead = b.lastReadAt ?? "";
        if (aRead !== bRead) {
          if (!aRead) return 1;
          if (!bRead) return -1;
          return sortDesc
            ? bRead.localeCompare(aRead)
            : aRead.localeCompare(bRead);
        }
        return zhCollator.compare(a.name, b.name);
      }
      return sortDesc
        ? zhCollator.compare(b.name, a.name)
        : zhCollator.compare(a.name, b.name);
    });
  }, [activeCollectionId, activeFilter, comics, deferredQuery, sortBy, sortDesc]);

  const estimatedRowHeight =
    gridDensity === "compact" ? 268 : gridDensity === "large" ? 392 : 332;
  const gridRowGap =
    gridDensity === "compact" ? 14 : gridDensity === "large" ? 22 : 18;
  const defaultCols =
    gridDensity === "compact" ? 7 : gridDensity === "large" ? 4 : 6;
  const showContinueShelf =
    activeFilter === "all" &&
    !deferredQuery.trim() &&
    recentReadingComics.length > 0 &&
    Boolean(onReadComic);
  const virtualGrid = useWindowVirtualGrid({
    totalCount: visibleComics.length,
    estimatedRowHeight,
    defaultColumns: defaultCols,
    overscanRows: 4,
    thresholdCount: 96,
    initialScrollY,
    cardAspectRatio: 2 / 3,
    cardChromeHeight: 58,
    rowGap: gridRowGap,
    layoutKey: `${gridDensity}:${showContinueShelf}:${continueShelfCollapsed}:${batchMode}:${collections.length}:${activeCollectionId ?? ""}:${!baselineCompleted}`,
  });
  const renderedComics = useMemo(
    () => visibleComics.slice(virtualGrid.startIndex, virtualGrid.endIndex),
    [visibleComics, virtualGrid.startIndex, virtualGrid.endIndex],
  );

  useEffect(() => {
    if (
      activeCollectionId &&
      collections.length > 0 &&
      !collections.some((c) => c.id === activeCollectionId)
    ) {
      setActiveCollectionId(null);
      setRenamingCollection(false);
    }
  }, [activeCollectionId, collections]);

  useEffect(() => {
    setRenamingCollection(false);
    setRenameCollectionInput("");
  }, [activeCollectionId]);

  useEffect(() => {
    saveLibraryViewPrefs({
      filter: activeFilter,
      sort: sortBy,
      sortDesc,
      query,
      collectionId: activeCollectionId,
    });
  }, [activeFilter, sortBy, sortDesc, query, activeCollectionId]);

  const pendingKeyboardSelectionRef = useRef<number | null>(null);

  useEffect(() => {
    pendingKeyboardSelectionRef.current = null;
    setSelectedIndex(-1);
    lastBatchAnchorIdRef.current = null;
  }, [activeFilter, query, sortBy, sortDesc, comics.length, activeCollectionId]);

  useEffect(() => {
    if (
      pendingKeyboardSelectionRef.current !== selectedIndex ||
      selectedIndex < 0 ||
      selectedIndex >= visibleComics.length
    ) {
      return;
    }
    if (
      virtualGrid.isVirtualized &&
      (selectedIndex < virtualGrid.startIndex ||
        selectedIndex >= virtualGrid.endIndex)
    ) {
      virtualGrid.scrollToIndex(selectedIndex, "nearest");
      return;
    }
    const targetButton = virtualGrid.containerRef.current?.querySelector<HTMLButtonElement>(
      `button.library-tile-button[data-tile-index="${selectedIndex}"]`,
    );
    if (targetButton) {
      if (!virtualGrid.isVirtualized && typeof targetButton.scrollIntoView === "function") {
        targetButton.scrollIntoView({ block: "nearest" });
      }
      if (!targetButton.disabled && document.activeElement !== targetButton) {
        targetButton.focus({ preventScroll: true });
      }
      pendingKeyboardSelectionRef.current = null;
    }
  }, [
    selectedIndex,
    visibleComics.length,
    virtualGrid.isVirtualized,
    virtualGrid.startIndex,
    virtualGrid.endIndex,
    virtualGrid.scrollToIndex,
    virtualGrid.containerRef,
  ]);

  useEffect(() => {
    function computeGridRowStride(): number {
      if (virtualGrid.isVirtualized && virtualGrid.columns > 1) {
        return virtualGrid.columns;
      }
      const grid = document.querySelector(".library-grid");
      if (!grid) {
        return 1;
      }
      const cols = window
        .getComputedStyle(grid)
        .gridTemplateColumns.split(" ")
        .filter((part) => part.trim().length > 0 && part !== "none").length;
      return cols > 1 ? cols : 1;
    }

    function onKey(event: KeyboardEvent) {
      if (document.querySelector('[role="dialog"], [aria-modal="true"]')) {
        return;
      }
      const target = event.target as HTMLElement | null;
      const typing =
        target &&
        (target.tagName === "INPUT" ||
          target.tagName === "TEXTAREA" ||
          target.tagName === "SELECT" ||
          target.isContentEditable);
      if (event.key === "/" && !typing) {
        event.preventDefault();
        searchRef.current?.focus();
        return;
      }
      if (typing) {
        return;
      }
      if (event.key === "ArrowRight") {
        event.preventDefault();
        setSelectedIndex((index) => {
          const next = Math.min(
            visibleComics.length - 1,
            index < 0 ? 0 : index + 1,
          );
          pendingKeyboardSelectionRef.current = next;
          return next;
        });
      } else if (event.key === "ArrowLeft") {
        event.preventDefault();
        setSelectedIndex((index) => {
          const next = Math.max(0, index < 0 ? 0 : index - 1);
          pendingKeyboardSelectionRef.current = next;
          return next;
        });
      } else if (event.key === "ArrowDown") {
        event.preventDefault();
        const stride = computeGridRowStride();
        setSelectedIndex((index) => {
          const next = Math.min(
            visibleComics.length - 1,
            index < 0 ? 0 : index + stride,
          );
          pendingKeyboardSelectionRef.current = next;
          return next;
        });
      } else if (event.key === "ArrowUp") {
        event.preventDefault();
        const stride = computeGridRowStride();
        setSelectedIndex((index) => {
          const next = Math.max(0, index < 0 ? 0 : index - stride);
          pendingKeyboardSelectionRef.current = next;
          return next;
        });
      } else if (event.key === "Enter") {
        const isOtherInteractive =
          target &&
          (target.tagName === "BUTTON" || target.tagName === "A") &&
          !target.classList.contains("library-tile-button");
        if (isOtherInteractive) {
          return;
        }
        const comic = visibleComics[selectedIndex];
        if (comic?.localPath) {
          event.preventDefault();
          onOpenSeries?.(comic);
        }
      } else if (event.key === "f" || event.key === "F") {
        const comic = visibleComics[selectedIndex];
        if (comic) {
          onToggleFavorite?.(comic);
        }
      }
    }
    window.addEventListener("keydown", onKey);
    return () => window.removeEventListener("keydown", onKey);
  }, [
    visibleComics,
    selectedIndex,
    onOpenSeries,
    onToggleFavorite,
    virtualGrid.isVirtualized,
    virtualGrid.columns,
  ]);

  const activeCollectionIndex = activeCollectionId
    ? collections.findIndex((c) => c.id === activeCollectionId)
    : -1;
  const activeCollection =
    activeCollectionIndex >= 0 ? collections[activeCollectionIndex] : undefined;

  function handleMoveActiveCollection(delta: -1 | 1) {
    if (!onReorderCollections || activeCollectionIndex < 0) {
      return;
    }
    const targetIndex = activeCollectionIndex + delta;
    if (targetIndex < 0 || targetIndex >= collections.length) {
      return;
    }
    const nextIds = collections.map((c) => c.id);
    const [moved] = nextIds.splice(activeCollectionIndex, 1);
    nextIds.splice(targetIndex, 0, moved);
    onReorderCollections(nextIds);
  }

  function handleBatchTileSelect(comic: LibraryComic, index: number, shiftKey: boolean) {
    setSelectedBatchIds((prev) => {
      const next = new Set(prev);
      const shouldSelect = !prev.has(comic.id);
      if (shiftKey && lastBatchAnchorIdRef.current) {
        const anchorIndex = visibleComics.findIndex(
          (item) => item.id === lastBatchAnchorIdRef.current,
        );
        if (anchorIndex >= 0) {
          const lo = Math.min(anchorIndex, index);
          const hi = Math.max(anchorIndex, index);
          for (let i = lo; i <= hi; i += 1) {
            const targetId = visibleComics[i].id;
            if (shouldSelect) {
              next.add(targetId);
            } else {
              next.delete(targetId);
            }
          }
          lastBatchAnchorIdRef.current = comic.id;
          return next;
        }
      }
      if (shouldSelect) {
        next.add(comic.id);
      } else {
        next.delete(comic.id);
      }
      lastBatchAnchorIdRef.current = comic.id;
      return next;
    });
  }

  function parseDraggedComicIds(dataTransfer: DataTransfer | null): string[] {
    if (dataTransfer) {
      try {
        const raw = dataTransfer.getData("application/x-mangashelf-comics");
        if (raw) {
          const parsed = JSON.parse(raw);
          if (Array.isArray(parsed)) {
            const valid = parsed.filter(
              (item): item is string => typeof item === "string" && item.length > 0,
            );
            if (valid.length > 0) {
              return valid;
            }
          }
        }
      } catch {
        // Fallback to ref below
      }
    }
    return draggingComicIdsRef.current;
  }

  function openEditor(comic: LibraryComic) {
    setEditing(comic);
  }

  const continueChapter = continueComic
    ? lastReadChapterLabel(continueComic)
    : undefined;

  return (
    <section className="view" aria-labelledby="library-title">
      <div className="view-header">
        <h1 id="library-title">书库</h1>
        <div className="view-actions">
          {continueComic && onReadComic && (
            <button
              type="button"
              className="continue-pill"
              title={
                continueChapter
                  ? `${continueComic.name} · ${continueChapter}`
                  : continueComic.name
              }
              onClick={() => onReadComic(continueComic)}
            >
              <Play size={14} aria-hidden="true" />
              继续阅读
            </button>
          )}
          {onOpenUrlImport && (
            <button
              className="secondary-action"
              type="button"
              onClick={onOpenUrlImport}
              title="输入漫画网址（拷贝漫画、漫画柜、动漫屋等）导入新书并下载章节"
            >
              <Link2 size={15} aria-hidden="true" />
              <span>网址导入</span>
            </button>
          )}
          {onOpenDedupBind && (
            <button
              className="secondary-action"
              type="button"
              onClick={onOpenDedupBind}
              title="批量为未关联漫画匹配最优追更源，并对跨站同名/微差译名重复漫画一键择优去重"
            >
              <GitMerge size={15} aria-hidden="true" />
              <span>绑源/去重</span>
            </button>
          )}
          {onOpenUpdateCenter && (
            <button
              className={
                pendingUpdateCount > 0 || activeUpdateTasks > 0
                  ? "secondary-action update-center-btn has-badge"
                  : "secondary-action update-center-btn"
              }
              type="button"
              onClick={onOpenUpdateCenter}
              title="查看连载待更章节、队列进度并按需同步书架"
            >
              <RefreshCw
                size={15}
                className={isUpdateRunning ? "spin-icon" : ""}
                aria-hidden="true"
              />
              <span>更新中心</span>
              {(pendingUpdateCount > 0 || activeUpdateTasks > 0) && (
                <span className="update-center-badge">
                  {activeUpdateTasks > 0
                    ? isUpdateRunning
                      ? `队列 ${activeUpdateTasks}`
                      : `暂缓 ${activeUpdateTasks}`
                    : `${pendingUpdateCount} 待更`}
                </span>
              )}
            </button>
          )}
          {isScanning && onCancelScan && (
            <button
              className="secondary-action"
              type="button"
              onClick={onCancelScan}
            >
              停止扫描
            </button>
          )}
          <button
            className="secondary-action"
            type="button"
            onClick={onScanLibrary}
            disabled={isScanning}
            title={
              baselineCompleted
                ? "只索引新增内容，不改动文件。"
                : "首次导入不标记更新。"
            }
          >
            <FolderOpen size={16} aria-hidden="true" />
            {isScanning
              ? scanProgress && scanProgress.total > 0
                ? `扫描中 ${scanProgress.scanned}/${scanProgress.total}`
                : "扫描中…"
              : baselineCompleted
                ? "扫描书架"
                : "导入现有书库"}
          </button>
        </div>
      </div>

      {!baselineCompleted &&
        !bookshelfMissing &&
        !isScanning &&
        comics.length > 0 && (
        <p className="scan-progress-line muted">
          首次导入只建立索引，不会标记更新。
        </p>
      )}

      <div className="library-toolbar">
        <label className="search-field">
          <Search size={15} aria-hidden="true" />
          <input
            ref={searchRef}
            type="search"
            value={query}
            placeholder="搜索标题、作者、标签（支持 author: tag: source: is:unread is:bookmarked）"
            onChange={(event) => setQuery(event.target.value)}
            aria-label="搜索书库"
          />
        </label>
        <div className="segmented" role="group" aria-label="筛选">
          {filters.map((filter) => (
            <button
              key={filter.id}
              type="button"
              className={
                activeFilter === filter.id
                  ? "segmented-item active"
                  : "segmented-item"
              }
              aria-pressed={activeFilter === filter.id}
              onClick={() => setActiveFilter(filter.id)}
            >
              {filter.label}
            </button>
          ))}
        </div>
        <Select
          label="排序"
          value={sortBy}
          options={sorts.map((sort) => ({ value: sort.id, label: sort.label }))}
          onChange={(nextSort) => {
            setSortBy(nextSort);
            setSortDesc(true);
          }}
        />
        <button
          type="button"
          className={
            sortBy === "chapters"
              ? "secondary-action sort-quick-btn active"
              : "secondary-action sort-quick-btn"
          }
          aria-pressed={sortBy === "chapters"}
          title={
            sortBy === "chapters"
              ? sortDesc
                ? "当前按章节数倒序（从多到少），点击切换为从少到多"
                : "当前按章节数正序（从少到多），点击切换为从多到少"
              : "按章节数排序（默认从多到少）"
          }
          onClick={() => {
            if (sortBy === "chapters") {
              setSortDesc((value) => !value);
            } else {
              setSortBy("chapters");
              setSortDesc(true);
            }
          }}
        >
          章节数
        </button>
        <button
          type="button"
          className={sortDesc ? "icon-action active" : "icon-action"}
          aria-pressed={sortDesc}
          aria-label={sortDesc ? "切换为正序" : "倒序排列"}
          title={
            sortDesc
              ? "当前倒序排列（最新更新/最多章节在前），点击切换为正序"
              : "当前正序排列，点击切换为倒序排列"
          }
          onClick={() => setSortDesc((value) => !value)}
        >
          <ArrowDownUp size={16} aria-hidden="true" />
        </button>
        <button
          type="button"
          className="secondary-action sort-quick-btn density-toggle-btn"
          aria-label="切换封面尺寸"
          title="切换封面网格密度（紧凑 / 标准 / 大图）"
          onClick={() => {
            setGridDensity((prev) => {
              const next: GridDensity =
                prev === "compact"
                  ? "standard"
                  : prev === "standard"
                    ? "large"
                    : "compact";
              saveGridDensity(next);
              return next;
            });
          }}
        >
          <LayoutGrid size={14} aria-hidden="true" />
          <span>
            {gridDensity === "compact"
              ? "紧凑"
              : gridDensity === "large"
                ? "大图"
                : "标准"}
          </span>
        </button>
        {updatedComicCount > 0 && onDismissAllUpdates && (
          <button
            type="button"
            className="secondary-action sort-quick-btn"
            aria-label="消除全部更新角标"
            title={`一键消除全部 ${updatedComicCount} 部漫画的更新提示角标（保留更新时间排序）`}
            onClick={onDismissAllUpdates}
          >
            <CheckCheck size={14} aria-hidden="true" />
            <span>消除角标 ({updatedComicCount})</span>
          </button>
        )}
        {activeFilter === "missing" &&
          missingComicCount > 0 &&
          onDeleteMissingComics && (
            <button
              type="button"
              className="secondary-action sort-quick-btn danger-soft-btn"
              aria-label="清理失效索引"
              title={`清理 ${missingComicCount} 条缺失书目及关联进度、书签、书单和追更记录`}
              onClick={onDeleteMissingComics}
            >
              <Trash2 size={14} aria-hidden="true" />
              <span>清理失效索引 ({missingComicCount})</span>
            </button>
          )}
        {failedItems.length > 0 && (
          <div className="toolbar-alert" ref={failedRef}>
            <button
              type="button"
              className="icon-action"
              aria-label={`扫描失败 ${failedItems.length} 本`}
              aria-expanded={failedOpen}
              onClick={() => setFailedOpen((open) => !open)}
            >
              <AlertTriangle size={15} />
            </button>
            {failedOpen && (
              <div className="toolbar-alert-pop" role="status">
                <strong>扫描失败 {failedItems.length} 本</strong>
                <ul>
                  {failedItems.map((item) => (
                    <li key={item.title}>
                      <strong>{item.title}</strong>
                      <span className="muted"> {item.error}</span>
                    </li>
                  ))}
                </ul>
              </div>
            )}
          </div>
        )}
        {comics.length > 0 &&
          (onBatchUpdateComics || onUpdateCollectionComics) && (
            <button
              type="button"
              className={
                batchMode
                  ? "secondary-action sort-quick-btn active"
                  : "secondary-action sort-quick-btn"
              }
              aria-pressed={batchMode}
              onClick={() => {
                setBatchMode((prev) => {
                  if (prev) {
                    setSelectedBatchIds(new Set());
                    lastBatchAnchorIdRef.current = null;
                  }
                  return !prev;
                });
              }}
            >
              <ListChecks size={14} aria-hidden="true" />
              <span>{batchMode ? "退出批量" : "批量管理"}</span>
            </button>
          )}
        <span className="library-count muted">
          {visibleComics.length}
          {comics.length > 0 ? ` / ${comics.length}` : ""}
        </span>
      </div>

      {(collections.length > 0 || onCreateCollection) && comics.length > 0 && (
        <div className="library-collections-bar" role="region" aria-label="自定义书单">
          <button
            type="button"
            className={
              activeCollectionId === null
                ? "collection-pill active"
                : "collection-pill"
            }
            aria-pressed={activeCollectionId === null}
            onClick={() => setActiveCollectionId(null)}
          >
            全部书架
          </button>
          {collections.map((col) => (
            <button
              key={col.id}
              type="button"
              className={[
                "collection-pill",
                activeCollectionId === col.id ? "active" : "",
                dragOverCollectionId === col.id ? "drag-over" : "",
              ]
                .filter(Boolean)
                .join(" ")}
              aria-pressed={activeCollectionId === col.id}
              onClick={() =>
                setActiveCollectionId((prev) =>
                  prev === col.id ? null : col.id,
                )
              }
              onDragOver={(event) => {
                if (!onUpdateCollectionComics) {
                  return;
                }
                event.preventDefault();
                if (event.dataTransfer) {
                  event.dataTransfer.dropEffect = "copy";
                }
                if (dragOverCollectionId !== col.id) {
                  setDragOverCollectionId(col.id);
                }
              }}
              onDragLeave={() => {
                if (dragOverCollectionId === col.id) {
                  setDragOverCollectionId(null);
                }
              }}
              onDrop={(event) => {
                if (!onUpdateCollectionComics) {
                  return;
                }
                event.preventDefault();
                setDragOverCollectionId(null);
                const ids = parseDraggedComicIds(event.dataTransfer);
                draggingComicIdsRef.current = [];
                if (ids.length > 0) {
                  onUpdateCollectionComics(col.id, ids, true);
                }
              }}
            >
              <span>{col.name}</span>
              <span className="collection-pill-count">{col.comicCount}</span>
            </button>
          ))}
          {activeCollection && onRenameCollection && !renamingCollection && (
            <button
              type="button"
              className="collection-pill"
              aria-label="重命名当前书单"
              onClick={() => {
                setRenameCollectionInput(activeCollection.name);
                setRenamingCollection(true);
              }}
            >
              <Pencil size={12} aria-hidden="true" />
              <span>重命名</span>
            </button>
          )}
          {activeCollection && onRenameCollection && renamingCollection && (
            <form
              className="collection-inline-form"
              onSubmit={(event) => {
                event.preventDefault();
                const nextName = renameCollectionInput.trim();
                if (nextName && nextName !== activeCollection.name) {
                  onRenameCollection(activeCollection.id, nextName);
                }
                setRenamingCollection(false);
                setRenameCollectionInput("");
              }}
            >
              <input
                type="text"
                className="search-input collection-inline-input"
                value={renameCollectionInput}
                placeholder="输入新的书单名称…"
                aria-label="重命名书单名称"
                autoFocus
                onChange={(event) =>
                  setRenameCollectionInput(event.target.value)
                }
                onKeyDown={(event) => {
                  if (event.key === "Escape") {
                    setRenamingCollection(false);
                    setRenameCollectionInput("");
                  }
                }}
              />
              <button
                type="submit"
                className="primary-action compact-action"
                disabled={!renameCollectionInput.trim()}
              >
                保存
              </button>
              <button
                type="button"
                className="icon-action"
                aria-label="取消重命名书单"
                onClick={() => {
                  setRenamingCollection(false);
                  setRenameCollectionInput("");
                }}
              >
                <X size={13} />
              </button>
            </form>
          )}
          {activeCollection && onReorderCollections && collections.length > 1 && (
            <div className="collection-reorder-group" role="group" aria-label="调整书单顺序">
              <button
                type="button"
                className="collection-pill compact-pill"
                aria-label="书单前移"
                title="将当前书单前移一位"
                disabled={activeCollectionIndex <= 0}
                onClick={() => handleMoveActiveCollection(-1)}
              >
                <ChevronLeft size={13} aria-hidden="true" />
                <span>前移</span>
              </button>
              <button
                type="button"
                className="collection-pill compact-pill"
                aria-label="书单后移"
                title="将当前书单后移一位"
                disabled={activeCollectionIndex >= collections.length - 1}
                onClick={() => handleMoveActiveCollection(1)}
              >
                <span>后移</span>
                <ChevronRight size={13} aria-hidden="true" />
              </button>
            </div>
          )}
          {activeCollectionId && onDeleteCollection && (
            <button
              type="button"
              className="collection-pill danger"
              aria-label="删除当前书单"
              onClick={() => {
                onDeleteCollection(activeCollectionId);
                setActiveCollectionId(null);
              }}
            >
              <Trash2 size={12} aria-hidden="true" />
              <span>删除书单</span>
            </button>
          )}
          {onCreateCollection && !creatingCollection && (
            <button
              type="button"
              className="collection-pill add"
              onClick={() => setCreatingCollection(true)}
            >
              <FolderPlus size={13} aria-hidden="true" />
              <span>新建书单</span>
            </button>
          )}
          {onCreateCollection && creatingCollection && (
            <form
              className="collection-inline-form"
              onSubmit={(event) => {
                event.preventDefault();
                if (newCollectionName.trim()) {
                  onCreateCollection(newCollectionName.trim());
                  setNewCollectionName("");
                  setCreatingCollection(false);
                }
              }}
            >
              <input
                type="text"
                className="search-input collection-inline-input"
                value={newCollectionName}
                placeholder="输入书单名称…"
                aria-label="新书单名称"
                autoFocus
                onChange={(event) => setNewCollectionName(event.target.value)}
              />
              <button
                type="submit"
                className="primary-action compact-action"
                disabled={!newCollectionName.trim()}
              >
                创建
              </button>
              <button
                type="button"
                className="icon-action"
                aria-label="取消新建书单"
                onClick={() => {
                  setCreatingCollection(false);
                  setNewCollectionName("");
                }}
              >
                <X size={13} />
              </button>
            </form>
          )}
        </div>
      )}

      {batchMode && (
        <div
          className="library-batch-bar"
          role="region"
          aria-label="批量编目操作"
        >
          <span className="batch-count">
            已选 <strong>{selectedBatchIds.size}</strong> 部
            <span className="batch-shift-hint muted">（Shift+点击连选）</span>
          </span>
          <button
            type="button"
            className="secondary-action compact-action"
            onClick={() =>
              setSelectedBatchIds(new Set(visibleComics.map((c) => c.id)))
            }
          >
            全选当前 ({visibleComics.length})
          </button>
          <button
            type="button"
            className="secondary-action compact-action"
            disabled={selectedBatchIds.size === 0}
            onClick={() => {
              setSelectedBatchIds(new Set());
              lastBatchAnchorIdRef.current = null;
            }}
          >
            清空选择
          </button>
          {onBatchUpdateComics && (
            <>
              <button
                type="button"
                className="secondary-action compact-action"
                disabled={selectedBatchIds.size === 0}
                onClick={() =>
                  onBatchUpdateComics({
                    comicIds: Array.from(selectedBatchIds),
                    favorited: true,
                  })
                }
              >
                <Star size={13} aria-hidden="true" />
                <span>批量收藏</span>
              </button>
              <button
                type="button"
                className="secondary-action compact-action"
                disabled={selectedBatchIds.size === 0}
                onClick={() =>
                  onBatchUpdateComics({
                    comicIds: Array.from(selectedBatchIds),
                    seriesStatus: "completed",
                  })
                }
              >
                标为完结
              </button>
              <form
                className="collection-inline-form"
                onSubmit={(event) => {
                  event.preventDefault();
                  const tags = batchTagInput
                    .split(/[,，;；\s]+/)
                    .map((s) => s.trim())
                    .filter(Boolean);
                  if (tags.length > 0 && selectedBatchIds.size > 0) {
                    onBatchUpdateComics({
                      comicIds: Array.from(selectedBatchIds),
                      addTags: tags,
                    });
                    setBatchTagInput("");
                  }
                }}
              >
                <input
                  type="text"
                  className="search-input collection-inline-input"
                  value={batchTagInput}
                  placeholder="批量加标签…"
                  aria-label="批量标签输入"
                  disabled={selectedBatchIds.size === 0}
                  onChange={(event) => setBatchTagInput(event.target.value)}
                />
                <button
                  type="submit"
                  className="secondary-action compact-action"
                  disabled={
                    selectedBatchIds.size === 0 || !batchTagInput.trim()
                  }
                >
                  <Tag size={13} aria-hidden="true" />
                  <span>加标签</span>
                </button>
              </form>
            </>
          )}
          {onUpdateCollectionComics && collections.length > 0 && (
            <Select
              label="批量加入书单"
              value=""
              options={[
                { value: "", label: "加入书单…" },
                ...collections.map((col) => ({
                  value: col.id,
                  label: `加入「${col.name}」`,
                })),
              ]}
              onChange={(colId) => {
                if (colId && selectedBatchIds.size > 0) {
                  onUpdateCollectionComics(
                    colId,
                    Array.from(selectedBatchIds),
                    true,
                  );
                }
              }}
            />
          )}
          {onUpdateCollectionComics && activeCollectionId && (
            <button
              type="button"
              className="secondary-action compact-action"
              disabled={selectedBatchIds.size === 0}
              onClick={() =>
                onUpdateCollectionComics(
                  activeCollectionId,
                  Array.from(selectedBatchIds),
                  false,
                )
              }
            >
              移出本单
            </button>
          )}
        </div>
      )}

      {activeFilter === "all" &&
        !deferredQuery.trim() &&
        recentReadingComics.length > 0 &&
        onReadComic && (
          <section
            className="continue-shelf"
            aria-label="最近在读"
            data-testid="continue-reading-shelf"
          >
            <div className="continue-shelf-head">
              <div className="continue-shelf-title">
                <strong>最近在读</strong>
                <span className="muted">{recentReadingComics.length} 部</span>
              </div>
              <button
                type="button"
                className="linkish-button continue-shelf-toggle"
                aria-expanded={!continueShelfCollapsed}
                onClick={() => {
                  setContinueShelfCollapsed((prev) => {
                    const next = !prev;
                    saveContinueShelfCollapsed(next);
                    return next;
                  });
                }}
              >
                {continueShelfCollapsed ? (
                  <>
                    <span>展开</span>
                    <ChevronDown size={14} aria-hidden="true" />
                  </>
                ) : (
                  <>
                    <span>收起</span>
                    <ChevronUp size={14} aria-hidden="true" />
                  </>
                )}
              </button>
            </div>
            {!continueShelfCollapsed && (
              <div className="continue-shelf-list">
                {recentReadingComics.map((comic) => {
                  const progress = coverProgress(comic);
                  const readLabel = lastReadChapterLabel(comic);
                  const hasNewUpdate = Boolean(coverUpdateBadge(comic));
                  return (
                    <div className="continue-shelf-card" key={`continue-${comic.id}`}>
                      <button
                        type="button"
                        className="continue-shelf-main"
                        aria-label={`继续追读 ${comic.name}`}
                        onClick={() => onReadComic(comic)}
                      >
                        <div className="continue-shelf-thumb">
                          <BookCover comic={comic} />
                        </div>
                        <div className="continue-shelf-info">
                          <div className="continue-shelf-name-row">
                            <span className="continue-shelf-name">{comic.name}</span>
                            {hasNewUpdate && (
                              <span className="continue-shelf-new-dot">有新话</span>
                            )}
                          </div>
                          <span className="continue-shelf-sub muted">
                            {readLabel ? `读至 ${readLabel}` : `共 ${comic.chapterCount} 话`}
                          </span>
                          <span className="continue-shelf-bar" aria-hidden="true">
                            <span
                              className="continue-shelf-bar-fill"
                              style={{
                                width: `${Math.max(6, Math.round(progress * 100))}%`,
                              }}
                            />
                          </span>
                        </div>
                      </button>
                      {onOpenSeries && (
                        <button
                          type="button"
                          className="icon-action continue-shelf-series-btn"
                          aria-label={`打开目录 ${comic.name}`}
                          title="打开章节目录"
                          onClick={() => onOpenSeries(comic)}
                        >
                          <BookMarked size={13} aria-hidden="true" />
                        </button>
                      )}
                    </div>
                  );
                })}
              </div>
            )}
          </section>
        )}

      <div
        ref={virtualGrid.containerRef}
        className={[
          `library-grid density-${gridDensity}`,
          virtualGrid.isVirtualized ? "is-virtualized" : "",
        ]
          .filter(Boolean)
          .join(" ")}
        style={
          virtualGrid.isVirtualized
            ? {
                paddingTop: `${virtualGrid.paddingTop}px`,
                paddingBottom: `${virtualGrid.paddingBottom}px`,
              }
            : undefined
        }
      >
        {renderedComics.map((comic, sliceIndex) => {
          const index = virtualGrid.startIndex + sliceIndex;
          const canOpen = Boolean(comic.localPath && onOpenSeries);
          const progress = coverProgress(comic);
          const selected = index === selectedIndex;
          const updateBadge = coverUpdateBadge(comic);
          const readLabel = comic.lastReadAt ? lastReadChapterLabel(comic) : undefined;
          const missingRemoteUri = !comic.localPath
            ? remoteUriForComic(comic)
            : undefined;
          const isBatchSelected = batchMode && selectedBatchIds.has(comic.id);
          const canDragToCollection = Boolean(
            onUpdateCollectionComics && collections.length > 0,
          );
          const handleTileActivate = (
            event: ReactMouseEvent<HTMLButtonElement>,
          ) => {
            if (batchMode) {
              handleBatchTileSelect(comic, index, event.shiftKey);
              return;
            }
            if (canOpen && onOpenSeries) {
              onOpenSeries(comic);
            }
          };
          return (
            <article
              className={[
                canOpen ? "library-tile interactive" : "library-tile is-missing",
                selected ? "selected" : "",
                isBatchSelected ? "batch-selected" : "",
              ]
                .filter(Boolean)
                .join(" ")}
              key={comic.id}
              draggable={canDragToCollection}
              onDragStart={(event) => {
                if (!canDragToCollection) {
                  return;
                }
                const ids =
                  batchMode && selectedBatchIds.has(comic.id)
                    ? Array.from(selectedBatchIds)
                    : [comic.id];
                draggingComicIdsRef.current = ids;
                if (event.dataTransfer) {
                  event.dataTransfer.effectAllowed = "copy";
                  event.dataTransfer.setData(
                    "application/x-mangashelf-comics",
                    JSON.stringify(ids),
                  );
                  event.dataTransfer.setData("text/plain", comic.name);
                }
              }}
              onDragEnd={() => {
                draggingComicIdsRef.current = [];
                setDragOverCollectionId(null);
              }}
            >
              <button
                type="button"
                className="library-tile-button"
                data-tile-index={index}
                disabled={!batchMode && !canOpen}
                aria-label={
                  batchMode
                    ? `${isBatchSelected ? "取消选择" : "选择"} ${comic.name}`
                    : canOpen
                      ? `查看 ${comic.name}`
                      : comic.name
                }
                onClick={handleTileActivate}
              >
                <span className={comic.coverPath ? "cover-frame" : "cover-frame is-empty"}>
                  <BookCover comic={comic} />
                  {batchMode && (
                    <span
                      className={
                        isBatchSelected
                          ? "cover-batch-check checked"
                          : "cover-batch-check"
                      }
                      aria-hidden="true"
                    >
                      {isBatchSelected ? "✓" : ""}
                    </span>
                  )}
                  {updateBadge && (
                    <span className="cover-update-badge">{updateBadge}</span>
                  )}
                  {!updateBadge &&
                    comic.scanStatus === "imported" &&
                    comic.chapterCount === 0 && (
                      <span className="cover-imported-badge">排队下载中</span>
                    )}
                  {readLabel && (
                    <span className="cover-read-badge" title={`上次读到 ${readLabel}`}>
                      读至 {readLabel}
                    </span>
                  )}
                  {progress > 0 && (
                    <span
                      className="cover-progress"
                      style={{ width: `${Math.round(progress * 100)}%` }}
                    />
                  )}
                </span>
              </button>
              <div className="library-tile-body">
                <h2 title={comic.name}>
                  {batchMode || canOpen ? (
                    <button
                      type="button"
                      className="library-tile-title-btn"
                      tabIndex={-1}
                      onClick={handleTileActivate}
                    >
                      {comic.name}
                    </button>
                  ) : (
                    comic.name
                  )}
                </h2>
                <p className="tile-meta muted">
                  {comic.author ? (
                    <>
                      <a
                        href={`#author-${encodeURIComponent(comic.author)}`}
                        className="linkish-button"
                        onClick={(event) => {
                          event.preventDefault();
                          setQuery(formatStructuredFilter("author", comic.author ?? ""));
                        }}
                      >
                        {comic.author}
                      </a>
                      {" · "}
                    </>
                  ) : null}
                  {comic.scanStatus === "imported" && comic.chapterCount === 0
                    ? "排队下载中"
                    : comic.localPath
                      ? `${comic.chapterCount} 话`
                      : statusLabel(comic)}
                  {comic.seriesStatus === "completed" && (
                    <>
                      {" · "}
                      <span className="series-status-chip completed">完结</span>
                    </>
                  )}
                  {comic.tags.slice(0, 2).map((tag) => (
                    <span key={tag}>
                      {" · "}
                      <a
                        href={`#tag-${encodeURIComponent(tag)}`}
                        className="linkish-button"
                        onClick={(event) => {
                          event.preventDefault();
                          setQuery(formatStructuredFilter("tag", tag));
                        }}
                      >
                        {tag}
                      </a>
                    </span>
                  ))}
                </p>
              </div>
              <div className="library-tile-actions">
                {missingRemoteUri && onRedownloadMissingComic && (
                  <button
                    type="button"
                    className="icon-action quick-read-action missing-redownload-action"
                    aria-label={`在线重下 ${comic.name}`}
                    title={`使用远端源（${missingRemoteUri}）重新导入下载此漫画`}
                    onClick={() => onRedownloadMissingComic(missingRemoteUri)}
                  >
                    <DownloadCloud size={14} aria-hidden="true" />
                    <span>在线重下</span>
                  </button>
                )}
                {canOpen && onReadComic && (
                  <button
                    type="button"
                    className="icon-action quick-read-action"
                    aria-label={`直达阅读 ${comic.name}`}
                    title={`直达阅读 ${comic.name}`}
                    onClick={() => onReadComic(comic)}
                  >
                    <Play size={14} fill="currentColor" />
                  </button>
                )}
                {updateBadge && onDismissComicUpdate && (
                  <button
                    type="button"
                    className="icon-action"
                    aria-label={`消除更新角标 ${comic.name}`}
                    title={`消除「${comic.name}」的更新提示`}
                    onClick={() => onDismissComicUpdate(comic)}
                  >
                    <Check size={15} />
                  </button>
                )}
                <button
                  type="button"
                  className={comic.favorited ? "icon-action active" : "icon-action"}
                  aria-label={
                    comic.favorited ? `取消收藏 ${comic.name}` : `收藏 ${comic.name}`
                  }
                  onClick={() => onToggleFavorite?.(comic)}
                >
                  <Star size={15} fill={comic.favorited ? "currentColor" : "none"} />
                </button>
                <button
                  type="button"
                  className="icon-action"
                  aria-label={`编辑 ${comic.name}`}
                  onClick={() => openEditor(comic)}
                >
                  <Pencil size={15} />
                </button>
                {onDeleteComic && (
                  <button
                    type="button"
                    className="icon-action"
                    aria-label={`删除 ${comic.name}`}
                    title={
                      comic.localPath
                        ? `删除「${comic.name}」（移入系统回收站并清理索引）`
                        : `删除「${comic.name}」的书库索引与追更记录`
                    }
                    onClick={() => onDeleteComic(comic)}
                  >
                    <Trash2 size={15} />
                  </button>
                )}
              </div>
            </article>
          );
        })}
      </div>

      {visibleComics.length === 0 && (
        <div className="empty-hint">
          <FolderSearch size={18} aria-hidden="true" />
          <div className="empty-hint-text">
            <strong>
              {emptyTitle(activeFilter, query, comics.length, bookshelfMissing)}
            </strong>
            <p>
              {emptyHint(
                activeFilter,
                query,
                comics.length,
                bookshelfMissing,
                baselineCompleted,
              )}
            </p>
          </div>
          {comics.length === 0 && onPickBookshelf && (
            <button
              type="button"
              className="primary-action"
              onClick={onPickBookshelf}
            >
              选择书架文件夹
            </button>
          )}
        </div>
      )}

      {editing && (
        <MetadataDialog
          comic={editing}
          onClose={() => setEditing(undefined)}
          onPickExternalCover={onPickExternalCover}
          onSetCoverBytes={onSetCoverBytes}
          onSave={(draft) => {
            onSaveMetadata?.(editing, draft);
            setEditing(undefined);
          }}
        />
      )}
    </section>
  );
});

function emptyTitle(
  filter: LibraryFilter,
  query: string,
  total: number,
  bookshelfMissing = false,
): string {
  if (query.trim()) {
    return "没有匹配的搜索结果";
  }
  if (total === 0) {
    return bookshelfMissing ? "找不到书架文件夹" : "书库还是空的";
  }
  switch (filter) {
    case "updated":
      return "没有未读完更新的漫画";
    case "favorited":
      return "还没有收藏";
    case "recent":
      return "还没有阅读记录";
    case "reading":
      return "没有正在追读的漫画";
    case "completed":
      return "还没有已完结漫画";
    case "missing":
      return "没有未匹配的漫画";
    default:
      return "暂无内容";
  }
}

function emptyHint(
  filter: LibraryFilter,
  query: string,
  total: number,
  bookshelfMissing = false,
  baselineCompleted = false,
): string {
  if (query.trim()) {
    return "换个关键词试试。";
  }
  if (total === 0) {
    return bookshelfMissing
      ? "选择漫画文件夹后再导入。"
      : baselineCompleted
        ? "点右上角「扫描书架」。"
        : "点右上角「导入现有书库」。不会改动或删除文件。";
  }
  switch (filter) {
    case "updated":
      return "所有最近更新的话数都已读完或已消除角标。";
    case "favorited":
      return "在封面上点 ★";
    case "recent":
      return "阅读后会出现在这里。";
    case "reading":
      return "阅读未完结章节的漫画会出现在这里。";
    case "completed":
      return "从漫画源自动同步完结状态或在编辑元数据中设为「已完结」后会出现在这里。";
    case "missing":
      return "全部书目都已匹配。";
    default:
      return "调整筛选后再试。";
  }
}

function BookCover({ comic }: { comic: LibraryComic }) {
  const [loaded, setLoaded] = useState(!comic.coverPath);
  const [failed, setFailed] = useState(false);

  useEffect(() => {
    setLoaded(!comic.coverPath);
    setFailed(false);
  }, [comic.coverPath]);

  if (comic.coverPath && !failed) {
    return (
      <img
        className={loaded ? "book-cover" : "book-cover is-loading"}
        src={toAssetUrl(comic.coverPath)}
        alt=""
        loading="lazy"
        onLoad={() => setLoaded(true)}
        onError={() => {
          setFailed(true);
          setLoaded(true);
        }}
      />
    );
  }

  return (
    <span className="book-tile" aria-hidden="true">
      <BookMarked size={28} />
    </span>
  );
}

function coverUpdateBadge(comic: LibraryComic): string | undefined {
  if (!comic.shelfUpdatedAt || !comic.localPath) {
    return undefined;
  }
  const note = comic.shelfUpdateNote?.trim();
  if (!note) {
    return undefined;
  }
  if (note === "新书") {
    return "新书";
  }
  const count = note.match(/^(?:新增|更新了)\s*(\d+)\s*话$/);
  if (count) {
    return `更新了${count[1]}话`;
  }
  return note;
}

function formatStructuredFilter(prefix: "author" | "tag", raw: string): string {
  const trimmed = raw.trim();
  if (!trimmed) {
    return "";
  }
  return /\s/.test(trimmed) ? `${prefix}:"${trimmed}"` : `${prefix}:${trimmed}`;
}

function statusLabel(comic: LibraryComic) {
  if (comic.scanStatus === "imported") {
    return "排队下载中";
  }
  if (comic.scanStatus === "missing") {
    return "未匹配";
  }
  return "待扫描";
}
