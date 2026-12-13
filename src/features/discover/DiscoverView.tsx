import { memo, useCallback, useEffect, useMemo, useRef, useState } from "react";
import "../../styles/discover.css";
import { convertFileSrc } from "@tauri-apps/api/core";
import {
  AlertCircle,
  AlertTriangle,
  BookMarked,
  BookOpen,
  Check,
  CheckCircle2,
  Compass,
  DownloadCloud,
  Filter,
  Flame,
  HardDriveDownload,
  Layers,
  Link2,
  ListChecks,
  RefreshCw,
  Search,
  Sparkles,
  WifiOff,
  X,
} from "lucide-react";
import { Select } from "../../components/Select";
import {
  shouldIgnoreModalEscape,
  useModalFocusTrap,
} from "../../hooks/useModalFocusTrap";
import {
  batchImportDiscoverMangas,
  discoverOnlineCatalog,
  listenDiscoverImportProgress,
  quickImportDiscoverManga,
} from "../../lib/api";
import type {
  BatchImportDiscoverResult,
  ComicCollection,
  DedupeMatchInfo,
  DiscoverBatchImportProgress,
  DiscoverCatalogResponse,
  DiscoverComicItem,
  DiscoverMode,
  DiscoverSourceFilter,
  SimilarLibraryMatch,
} from "../../lib/types";

interface DiscoverViewProps {
  bookshelfRoot: string;
  databasePath: string;
  collections: ComicCollection[];
  offlineMode: boolean;
  initialKeyword?: string;
  preferNativeWebp?: boolean;
  confirm?: (message: string) => Promise<boolean>;
  showToast: (message: string) => void;
  onImportSuccess: () => Promise<void> | void;
  onOpenManualImport: (uriOrUrl: string) => void;
  onOpenExistingComic: (
    comicId?: string | null,
    location?: string | null,
    uri?: string | null,
  ) => void;
  onOpenSettings: () => void;
  onConsumeInitialKeyword?: () => void;
}

type DiscoverSubTab = DiscoverMode | "batch-links";

const REGION_OPTIONS = [
  { value: "", label: "全部地区" },
  { value: "japan", label: "日漫" },
  { value: "korea", label: "韩漫" },
  { value: "china", label: "国漫" },
  { value: "west", label: "欧美" },
];

const THEME_OPTIONS = [
  { value: "", label: "全部题材" },
  { value: "rexue", label: "热血" },
  { value: "qihuan", label: "奇幻" },
  { value: "yishijie", label: "异世界" },
  { value: "lianai", label: "恋爱" },
  { value: "gaoxiao", label: "搞笑" },
  { value: "xuanyi", label: "悬疑" },
  { value: "kehuan", label: "科幻" },
  { value: "xiaoyuan", label: "校园" },
  { value: "maoxian", label: "冒险" },
  { value: "kongbu", label: "恐怖" },
  { value: "shenghuo", label: "生活" },
];

const STATUS_OPTIONS = [
  { value: "", label: "全部连载状态" },
  { value: "ongoing", label: "连载中" },
  { value: "completed", label: "已完结" },
];

function dedupeMatchToSimilar(
  dedupe?: DedupeMatchInfo | null,
): SimilarLibraryMatch[] {
  if (!dedupe || dedupe.status === "new" || !dedupe.matchedTitle) {
    return [];
  }
  return [
    {
      comicId: dedupe.matchedComicId ?? null,
      title: dedupe.matchedTitle,
      location: dedupe.matchedLocation ?? dedupe.matchedTitle,
      uri: dedupe.matchedUri ?? null,
      chapterCount: dedupe.matchedChapterCount,
      inActiveQueue: dedupe.status === "inQueue",
      similarity: dedupe.similarity ?? 0.9,
      reason: dedupe.reason ?? "书库中已有名字相似的漫画",
    },
  ];
}

function collectItemSimilarMatches(
  item: DiscoverComicItem,
): SimilarLibraryMatch[] {
  if (item.similarMatches && item.similarMatches.length > 0) {
    return item.similarMatches;
  }
  return dedupeMatchToSimilar(item.dedupe);
}

export const DiscoverView = memo(function DiscoverView({
  bookshelfRoot,
  databasePath,
  collections,
  offlineMode,
  initialKeyword,
  preferNativeWebp = true,
  confirm,
  showToast,
  onImportSuccess,
  onOpenManualImport,
  onOpenExistingComic,
  onOpenSettings,
  onConsumeInitialKeyword,
}: DiscoverViewProps) {
  const [subTab, setSubTab] = useState<DiscoverSubTab>(
    initialKeyword?.trim() ? "search" : "ranking",
  );
  const [source, setSource] = useState<DiscoverSourceFilter>("all");
  const [searchInput, setSearchInput] = useState(initialKeyword?.trim() ?? "");
  const [activeKeyword, setActiveKeyword] = useState(
    initialKeyword?.trim() ?? "",
  );
  const [region, setRegion] = useState("");
  const [theme, setTheme] = useState("");
  const [statusFilter, setStatusFilter] = useState("");
  const [hideExisting, setHideExisting] = useState(true);
  const [page, setPage] = useState(1);
  const [targetCollectionId, setTargetCollectionId] = useState<string>("");

  const [catalog, setCatalog] = useState<DiscoverCatalogResponse | null>(null);
  const [isLoading, setIsLoading] = useState(false);
  const [loadError, setLoadError] = useState<string | null>(null);

  // Per-card active source variant override & busy state
  const [variantOverrides, setVariantOverrides] = useState<
    Record<string, string>
  >({});
  const [importingUris, setImportingUris] = useState<Set<string>>(
    () => new Set(),
  );
  const [selectedUris, setSelectedUris] = useState<Set<string>>(
    () => new Set(),
  );

  // Batch import state (shared by multi-select & batch-links tab)
  const [isBatchImporting, setIsBatchImporting] = useState(false);
  const [batchProgress, setBatchProgress] =
    useState<DiscoverBatchImportProgress | null>(null);
  const [batchResult, setBatchResult] =
    useState<BatchImportDiscoverResult | null>(null);
  const [batchLinksText, setBatchLinksText] = useState("");
  const [similarConfirm, setSimilarConfirm] = useState<{
    item: DiscoverComicItem;
    matches: SimilarLibraryMatch[];
    message?: string;
  } | null>(null);
  const similarModalRef = useRef<HTMLDivElement>(null);
  useModalFocusTrap(similarModalRef, Boolean(similarConfirm));

  const collectionOptions = useMemo(
    () => [
      { value: "", label: "不指定（仅正常入库）" },
      ...collections.map((col) => ({ value: col.id, label: col.name })),
    ],
    [collections],
  );

  const requestSeqRef = useRef(0);

  useEffect(() => {
    if (!similarConfirm) {
      return;
    }
    const onKeyDown = (event: KeyboardEvent) => {
      if (!shouldIgnoreModalEscape(event)) {
        setSimilarConfirm(null);
      }
    };
    window.addEventListener("keydown", onKeyDown);
    return () => window.removeEventListener("keydown", onKeyDown);
  }, [similarConfirm]);

  // React to external "搜作者新作" navigation from SeriesView
  useEffect(() => {
    const trimmed = initialKeyword?.trim() ?? "";
    if (!trimmed) {
      return;
    }
    setSearchInput(trimmed);
    setActiveKeyword(trimmed);
    setSubTab("search");
    setPage(1);
    onConsumeInitialKeyword?.();
  }, [initialKeyword, onConsumeInitialKeyword]);

  // Subscribe to backend batch import progress events
  useEffect(() => {
    let cancelled = false;
    let unlisten: (() => void) | undefined;
    void listenDiscoverImportProgress((prog) => {
      if (!cancelled) {
        setBatchProgress(prog);
      }
    }).then((fn) => {
      if (cancelled) {
        fn();
      } else {
        unlisten = fn;
      }
    });
    return () => {
      cancelled = true;
      unlisten?.();
    };
  }, []);

  const fetchCatalog = useCallback(async () => {
    if (offlineMode || subTab === "batch-links") {
      return;
    }
    if (subTab === "search" && !activeKeyword.trim()) {
      setCatalog({
        items: [],
        page: 1,
        hasMore: false,
        totalBeforeFilter: 0,
        hiddenDuplicateCount: 0,
        siteWarnings: [],
      });
      return;
    }
    const seq = ++requestSeqRef.current;
    setIsLoading(true);
    setLoadError(null);
    try {
      const response = await discoverOnlineCatalog({
        bookshelfRoot,
        libraryDatabasePath: databasePath,
        query: {
          mode: subTab,
          source,
          keyword: subTab === "search" ? activeKeyword.trim() : undefined,
          region: region || undefined,
          theme: theme || undefined,
          status: statusFilter || undefined,
          page,
          hideExisting,
        },
      });
      if (seq !== requestSeqRef.current) {
        return;
      }
      setCatalog(response);
      setSelectedUris(new Set());
    } catch (cause) {
      if (seq !== requestSeqRef.current) {
        return;
      }
      setLoadError(cause instanceof Error ? cause.message : String(cause));
    } finally {
      if (seq === requestSeqRef.current) {
        setIsLoading(false);
      }
    }
  }, [
    offlineMode,
    subTab,
    source,
    activeKeyword,
    region,
    theme,
    statusFilter,
    page,
    hideExisting,
    bookshelfRoot,
    databasePath,
  ]);

  useEffect(() => {
    void fetchCatalog();
  }, [fetchCatalog]);

  const items = catalog?.items ?? [];
  const selectableNewItems = useMemo(
    () => items.filter((item) => item.dedupe.status === "new"),
    [items],
  );

  function resolveActiveVariant(item: DiscoverComicItem) {
    const preferredUri = variantOverrides[item.uri];
    if (preferredUri) {
      const found = item.sources.find((s) => s.uri === preferredUri);
      if (found) {
        return found;
      }
    }
    return (
      item.sources[0] ?? {
        uri: item.uri,
        sourceKey: item.sourceKey,
        sourceLabel: item.sourceLabel,
        canonicalUrl: item.canonicalUrl,
        latestHint: item.latestHint,
        finished: item.finished,
        coverUrl: item.coverUrl,
      }
    );
  }

  function handleSubmitSearch(event: React.FormEvent) {
    event.preventDefault();
    const trimmed = searchInput.trim();
    if (!trimmed) {
      setActiveKeyword("");
      setSubTab("ranking");
      setPage(1);
      return;
    }
    setActiveKeyword(trimmed);
    setSubTab("search");
    setPage(1);
  }

  function toggleSelectCard(item: DiscoverComicItem) {
    setSelectedUris((prev) => {
      const next = new Set(prev);
      if (next.has(item.uri)) {
        next.delete(item.uri);
      } else {
        next.add(item.uri);
      }
      return next;
    });
  }

  function toggleSelectAllNew() {
    const allSelected =
      selectableNewItems.length > 0 &&
      selectableNewItems.every((item) => selectedUris.has(item.uri));
    if (allSelected) {
      setSelectedUris(new Set());
    } else {
      setSelectedUris(new Set(selectableNewItems.map((item) => item.uri)));
    }
  }

  async function handleQuickImport(
    item: DiscoverComicItem,
    forceDuplicate = false,
  ) {
    const variant = resolveActiveVariant(item);
    if (importingUris.has(item.uri)) {
      return;
    }
    if (!forceDuplicate) {
      const preMatches = collectItemSimilarMatches(item);
      if (preMatches.length > 0) {
        setSimilarConfirm({ item, matches: preMatches });
        return;
      }
    }
    setImportingUris((prev) => new Set(prev).add(item.uri));
    try {
      const res = await quickImportDiscoverManga({
        bookshelfRoot,
        libraryDatabasePath: databasePath,
        request: {
          uri: variant.uri,
          name: item.name,
          canonicalUrl: variant.canonicalUrl,
          coverUrl: variant.coverUrl ?? item.coverUrl ?? null,
          collectionId: targetCollectionId || null,
          favoriteInLibrary: false,
          chapterMode: "all",
          preferNativeWebp,
          forceDuplicate,
        },
      });

      if (res.status === "imported") {
        showToast(res.message);
        setCatalog((prev) => {
          if (!prev) {
            return prev;
          }
          const updatedItems = prev.items.map((entry) =>
            entry.uri === item.uri
              ? {
                  ...entry,
                  similarMatches: [],
                  dedupe: {
                    status: "inQueue" as const,
                    matchedComicId: res.comicId ?? null,
                    matchedTitle: res.name,
                    matchedLocation: res.location ?? null,
                    matchedUri: res.uri,
                    matchedChapterCount: 0,
                    similarity: 1,
                    reason: "已排入下载队列",
                  },
                }
              : entry,
          );
          return { ...prev, items: updatedItems };
        });
        setSelectedUris((prev) => {
          const next = new Set(prev);
          next.delete(item.uri);
          return next;
        });
        await onImportSuccess();
      } else if (
        res.status === "needs_confirmation" ||
        res.status === "duplicate_skipped"
      ) {
        const matches =
          res.similarMatches && res.similarMatches.length > 0
            ? res.similarMatches
            : dedupeMatchToSimilar(res.dedupeMatch);
        setCatalog((prev) => {
          if (!prev) {
            return prev;
          }
          return {
            ...prev,
            items: prev.items.map((entry) =>
              entry.uri === item.uri
                ? {
                    ...entry,
                    dedupe: res.dedupeMatch ?? entry.dedupe,
                    similarMatches:
                      matches.length > 0 ? matches : entry.similarMatches,
                  }
                : entry,
            ),
          };
        });
        if (!forceDuplicate && matches.length > 0) {
          setSimilarConfirm({
            item: {
              ...item,
              dedupe: res.dedupeMatch ?? item.dedupe,
              similarMatches: matches,
            },
            matches,
            message: res.message,
          });
        } else {
          showToast(res.message);
        }
      } else {
        showToast(res.message);
      }
    } catch (cause) {
      showToast(cause instanceof Error ? cause.message : String(cause));
    } finally {
      setImportingUris((prev) => {
        const next = new Set(prev);
        next.delete(item.uri);
        return next;
      });
    }
  }

  async function handleBatchImportSelected() {
    const targets = items.filter((item) => selectedUris.has(item.uri));
    if (targets.length === 0 || isBatchImporting) {
      return;
    }
    const similarTargets = targets
      .map((item) => ({ item, matches: collectItemSimilarMatches(item) }))
      .filter((entry) => entry.matches.length > 0);
    if (similarTargets.length > 0 && confirm) {
      const previewLines = similarTargets
        .slice(0, 6)
        .map(
          ({ item, matches }) =>
            `• 《${item.name}》 ↔ 书库已有《${matches[0].title}》（${matches[0].reason}）`,
        );
      if (similarTargets.length > 6) {
        previewLines.push(`…以及另外 ${similarTargets.length - 6} 部`);
      }
      const ok = await confirm(
        `已选漫画中有 ${similarTargets.length} 部在书库中存在名字类似的书：\n\n${previewLines.join("\n")}\n\n确认继续批量入库吗？（含名字相似或已重复的漫画会在批量入库中自动跳过，如需单独下载可点击对应卡片确认。）`,
      );
      if (!ok) {
        return;
      }
    }
    setIsBatchImporting(true);
    setBatchResult(null);
    setBatchProgress({
      current: 0,
      total: targets.length,
      currentTitle: targets[0]?.name ?? "",
      imported: 0,
      duplicateSkipped: 0,
      failed: 0,
    });
    try {
      const result = await batchImportDiscoverMangas({
        bookshelfRoot,
        libraryDatabasePath: databasePath,
        request: {
          items: targets.map((item) => {
            const v = resolveActiveVariant(item);
            return {
              uri: v.uri,
              name: item.name,
              canonicalUrl: v.canonicalUrl,
              coverUrl: v.coverUrl ?? item.coverUrl ?? null,
            };
          }),
          collectionId: targetCollectionId || null,
          favoriteInLibrary: false,
          chapterMode: "all",
          preferNativeWebp,
          forceDuplicate: false,
        },
      });
      setBatchResult(result);
      showToast(
        `批量入库完成：新增 ${result.importedCount} 部（共排入 ${result.totalChaptersQueued} 话/卷），跳过重复 ${result.duplicateSkippedCount} 部${result.failedCount > 0 ? `，失败 ${result.failedCount} 部` : ""}`,
      );
      setSelectedUris(new Set());
      if (result.importedCount > 0) {
        await onImportSuccess();
        void fetchCatalog();
      }
    } catch (cause) {
      showToast(cause instanceof Error ? cause.message : String(cause));
    } finally {
      setIsBatchImporting(false);
    }
  }

  async function handleBatchImportFromLinks() {
    const lines = batchLinksText
      .split(/\r?\n/)
      .map((line) => line.trim())
      .filter((line) => line.length > 0 && !line.startsWith("#"));
    const uniqueLines = Array.from(new Set(lines));
    if (uniqueLines.length === 0 || isBatchImporting) {
      return;
    }
    setIsBatchImporting(true);
    setBatchResult(null);
    setBatchProgress({
      current: 0,
      total: uniqueLines.length,
      currentTitle: uniqueLines[0],
      imported: 0,
      duplicateSkipped: 0,
      failed: 0,
    });
    try {
      const result = await batchImportDiscoverMangas({
        bookshelfRoot,
        libraryDatabasePath: databasePath,
        request: {
          items: uniqueLines.map((uri) => ({ uri })),
          collectionId: targetCollectionId || null,
          favoriteInLibrary: false,
          chapterMode: "all",
          preferNativeWebp,
          forceDuplicate: false,
        },
      });
      setBatchResult(result);
      showToast(
        `批量链接入库完成：新增 ${result.importedCount} 部（共 ${result.totalChaptersQueued} 话/卷），跳过重复 ${result.duplicateSkippedCount} 部${result.failedCount > 0 ? `，失败 ${result.failedCount} 部` : ""}`,
      );
      if (result.importedCount > 0) {
        await onImportSuccess();
      }
    } catch (cause) {
      showToast(cause instanceof Error ? cause.message : String(cause));
    } finally {
      setIsBatchImporting(false);
    }
  }

  if (offlineMode) {
    return (
      <section className="view discover-view" aria-labelledby="discover-title">
        <div className="view-header">
          <div className="discover-title-row">
            <Compass size={20} aria-hidden="true" />
            <h1 id="discover-title">发现新漫</h1>
          </div>
        </div>
        <div className="panel discover-offline-card">
          <WifiOff size={28} aria-hidden="true" />
          <h2>当前处于纯离线阅读模式</h2>
          <p className="muted">
            已暂停全部在线榜单、全站搜索与后台追更请求，确保完全零联网。如需浏览在线源并一键入库新漫，可前往设置关闭纯离线模式。
          </p>
          <button
            type="button"
            className="primary-action"
            onClick={onOpenSettings}
          >
            前往设置调整离线策略
          </button>
        </div>
      </section>
    );
  }

  const parsedBatchLinkCount = batchLinksText
    .split(/\r?\n/)
    .map((s) => s.trim())
    .filter((s) => s.length > 0 && !s.startsWith("#")).length;

  return (
    <section className="view discover-view" aria-labelledby="discover-title">
      <div className="view-header discover-header">
        <div className="discover-title-row">
          <Compass size={20} aria-hidden="true" />
          <h1 id="discover-title">发现新漫</h1>
          <span className="muted discover-subtitle">
            实时防重 · 全部章节与单行本一键排入 · 正常入库到书架
          </span>
        </div>

        <form className="discover-search-form" onSubmit={handleSubmitSearch}>
          <label className="search-field discover-search-field">
            <Search size={15} aria-hidden="true" />
            <input
              type="search"
              value={searchInput}
              placeholder="搜索漫画书名、别名或作者名…"
              aria-label="搜索在线漫画"
              onChange={(event) => setSearchInput(event.target.value)}
            />
            {searchInput && (
              <button
                type="button"
                className="icon-action compact-clear-btn"
                aria-label="清空搜索词"
                onClick={() => {
                  setSearchInput("");
                  setActiveKeyword("");
                  if (subTab === "search") {
                    setSubTab("ranking");
                  }
                  setPage(1);
                }}
              >
                <X size={13} />
              </button>
            )}
          </label>
          <button type="submit" className="primary-action compact-action">
            搜索全站
          </button>
        </form>
      </div>

      {/* Mode tabs + Source selector */}
      <div className="discover-nav-bar">
        <div className="segmented-control" role="tablist" aria-label="发现模式">
          <button
            type="button"
            role="tab"
            aria-selected={subTab === "ranking"}
            className={
              subTab === "ranking" ? "segmented-item active" : "segmented-item"
            }
            onClick={() => {
              setSubTab("ranking");
              setPage(1);
            }}
          >
            <Flame size={14} aria-hidden="true" />
            热门排行
          </button>
          <button
            type="button"
            role="tab"
            aria-selected={subTab === "latest"}
            className={
              subTab === "latest" ? "segmented-item active" : "segmented-item"
            }
            onClick={() => {
              setSubTab("latest");
              setPage(1);
            }}
          >
            <Sparkles size={14} aria-hidden="true" />
            最近更新
          </button>
          <button
            type="button"
            role="tab"
            aria-selected={subTab === "category"}
            className={
              subTab === "category" ? "segmented-item active" : "segmented-item"
            }
            onClick={() => {
              setSubTab("category");
              setPage(1);
            }}
          >
            <Filter size={14} aria-hidden="true" />
            分类筛选
          </button>
          {activeKeyword.trim() && (
            <button
              type="button"
              role="tab"
              aria-selected={subTab === "search"}
              className={
                subTab === "search" ? "segmented-item active" : "segmented-item"
              }
              onClick={() => {
                setSubTab("search");
                setPage(1);
              }}
            >
              <Search size={14} aria-hidden="true" />
              搜索：{activeKeyword}
            </button>
          )}
          <button
            type="button"
            role="tab"
            aria-selected={subTab === "batch-links"}
            className={
              subTab === "batch-links"
                ? "segmented-item active"
                : "segmented-item"
            }
            onClick={() => setSubTab("batch-links")}
          >
            <Link2 size={14} aria-hidden="true" />
            批量链接导入
          </button>
        </div>

        {subTab !== "batch-links" && (
          <div className="discover-source-group">
            <div className="segmented-control" role="group" aria-label="来源切换">
              {(
                [
                  { id: "all", label: "双站聚合" },
                  { id: "cp", label: "拷贝漫画" },
                  { id: "mhg", label: "漫画柜" },
                ] as const
              ).map((opt) => (
                <button
                  key={opt.id}
                  type="button"
                  className={
                    source === opt.id
                      ? "segmented-item active"
                      : "segmented-item"
                  }
                  onClick={() => {
                    setSource(opt.id);
                    setPage(1);
                  }}
                >
                  {opt.label}
                </button>
              ))}
            </div>
            <button
              type="button"
              className="secondary-action compact-action"
              disabled={isLoading}
              onClick={() => void fetchCatalog()}
              title="刷新在线列表"
            >
              <RefreshCw
                size={14}
                className={isLoading ? "spin-icon" : ""}
                aria-hidden="true"
              />
              刷新
            </button>
          </div>
        )}
      </div>

      {/* Filter & Dedupe Bar */}
      <div className="discover-filter-bar">
        {subTab !== "batch-links" && subTab !== "search" && (
          <div className="discover-filter-controls">
            <div className="discover-pill-row" role="group" aria-label="地区筛选">
              {REGION_OPTIONS.map((opt) => (
                <button
                  key={opt.value || "all"}
                  type="button"
                  className={
                    region === opt.value
                      ? "discover-chip active"
                      : "discover-chip"
                  }
                  onClick={() => {
                    setRegion(opt.value);
                    setPage(1);
                  }}
                >
                  {opt.label}
                </button>
              ))}
            </div>
            <Select
              className="discover-select-wrap"
              label="题材筛选"
              value={theme}
              options={THEME_OPTIONS}
              onChange={(next) => {
                setTheme(next);
                setPage(1);
              }}
            />
            <Select
              className="discover-select-wrap"
              label="连载状态筛选"
              value={statusFilter}
              options={STATUS_OPTIONS}
              onChange={(next) => {
                setStatusFilter(next);
                setPage(1);
              }}
            />
          </div>
        )}

        <div className="discover-dedupe-controls">
          {collections.length > 0 && (
            <div className="discover-collection-picker">
              <span className="muted">入库书单：</span>
              <Select
                className="discover-select-wrap"
                label="导入到指定书单"
                value={targetCollectionId}
                options={collectionOptions}
                onChange={setTargetCollectionId}
              />
            </div>
          )}

          {subTab !== "batch-links" && (
            <label className="update-checkbox discover-hide-dup-toggle">
              <input
                type="checkbox"
                checked={hideExisting}
                onChange={(event) => setHideExisting(event.target.checked)}
              />
              <span>自动排除书库已有漫画</span>
              {catalog && catalog.hiddenDuplicateCount > 0 && (
                <span className="discover-hidden-pill">
                  已排除 {catalog.hiddenDuplicateCount} 部书库已有
                </span>
              )}
            </label>
          )}
        </div>
      </div>

      {/* Live Batch Import Progress Banner */}
      {isBatchImporting && batchProgress && (
        <div
          className="discover-progress-banner"
          role="status"
          aria-live="polite"
        >
          <RefreshCw size={15} className="spin-icon" aria-hidden="true" />
          <div className="discover-progress-text">
            <strong>
              正在批量防重入库 ({batchProgress.current}/{batchProgress.total})
              {batchProgress.currentTitle
                ? ` · ${batchProgress.currentTitle}`
                : ""}
            </strong>
            <span className="muted">
              已入库 {batchProgress.imported} 部 · 自动跳过重复{" "}
              {batchProgress.duplicateSkipped} 部
              {batchProgress.failed > 0
                ? ` · 失败 ${batchProgress.failed} 部`
                : ""}
            </span>
          </div>
        </div>
      )}

      {/* Batch Result Summary */}
      {!isBatchImporting && batchResult && (
        <div className="discover-result-banner" role="status">
          <CheckCircle2 size={16} aria-hidden="true" />
          <div className="discover-progress-text">
            <strong>
              批量入库完成：新增 {batchResult.importedCount} 部（共排入{" "}
              {batchResult.totalChaptersQueued} 话/卷），跳过重复{" "}
              {batchResult.duplicateSkippedCount} 部
              {batchResult.failedCount > 0
                ? `，失败 ${batchResult.failedCount} 部`
                : ""}
            </strong>
            {batchResult.results.some((r) => r.status !== "imported") && (
              <span className="muted">
                {batchResult.results
                  .filter((r) => r.status !== "imported")
                  .slice(0, 3)
                  .map((r) => `${r.name}: ${r.message}`)
                  .join("；")}
              </span>
            )}
          </div>
          <button
            type="button"
            className="icon-action"
            aria-label="关闭批量结果提示"
            onClick={() => setBatchResult(null)}
          >
            <X size={14} />
          </button>
        </div>
      )}

      {/* Batch Multi-Line Links Panel */}
      {subTab === "batch-links" ? (
        <div className="panel discover-batch-links-panel">
          <h2>批量链接防重入库</h2>
          <p className="muted">
            每行粘贴一个漫画详情页网址或源标识（支持拷贝漫画、漫画柜、动漫屋、Mangabz、Bato 等，也支持{" "}
            <code>cp:slug</code> / <code>mhg:12345</code>{" "}
            简写）。系统会自动逐一与书库和下载队列比对去重，新漫自动排入全部章节与单行本并正常入库到书架。
          </p>
          <textarea
            className="discover-batch-textarea"
            rows={8}
            value={batchLinksText}
            disabled={isBatchImporting}
            placeholder={
              "https://www.copy20.com/comic/zangsongdefulilian\nhttps://www.manhuagui.com/comic/38022/\ncp:bocchi"
            }
            aria-label="批量漫画链接输入框"
            onChange={(event) => setBatchLinksText(event.target.value)}
          />
          <div className="discover-batch-links-actions">
            <span className="muted">
              已识别 {parsedBatchLinkCount} 条链接
            </span>
            <div className="discover-batch-links-buttons">
              <button
                type="button"
                className="secondary-action"
                disabled={isBatchImporting || !batchLinksText}
                onClick={() => setBatchLinksText("")}
              >
                清空
              </button>
              <button
                type="button"
                className="primary-action"
                disabled={isBatchImporting || parsedBatchLinkCount === 0}
                onClick={() => void handleBatchImportFromLinks()}
              >
                <HardDriveDownload size={15} aria-hidden="true" />
                {isBatchImporting
                  ? "正在防重入库…"
                  : `一键防重批量入库 (${parsedBatchLinkCount} 条)`}
              </button>
            </div>
          </div>
        </div>
      ) : (
        <>
          {/* Site Warnings / Error */}
          {(loadError ||
            (catalog && catalog.siteWarnings.length > 0)) && (
            <div className="update-import-error" role="alert">
              <AlertCircle size={15} aria-hidden="true" />
              <span>
                {loadError || catalog?.siteWarnings.join("；")}
              </span>
            </div>
          )}

          {/* Batch Multi-Select Bar */}
          {selectableNewItems.length > 0 && (
            <div className="discover-batch-toolbar">
              <div className="discover-batch-left">
                <button
                  type="button"
                  className="secondary-action compact-action"
                  disabled={isBatchImporting}
                  onClick={toggleSelectAllNew}
                >
                  <ListChecks size={14} aria-hidden="true" />
                  {selectableNewItems.every((item) =>
                    selectedUris.has(item.uri),
                  )
                    ? "取消全选本页"
                    : `全选本页新漫 (${selectableNewItems.length})`}
                </button>
                <span className="muted">
                  已选 <strong>{selectedUris.size}</strong> 部新漫
                </span>
              </div>
              <button
                type="button"
                className="primary-action compact-action"
                disabled={selectedUris.size === 0 || isBatchImporting}
                onClick={() => void handleBatchImportSelected()}
              >
                <HardDriveDownload size={14} aria-hidden="true" />
                一键批量入库并下载 ({selectedUris.size} 部)
              </button>
            </div>
          )}

          {/* Main Grid */}
          {isLoading ? (
            <div className="discover-grid" aria-busy="true">
              {Array.from({ length: 12 }).map((_, idx) => (
                <div key={idx} className="discover-card skeleton">
                  <div className="discover-card-cover skeleton-box" />
                  <div className="discover-card-body">
                    <div className="skeleton-line wide" />
                    <div className="skeleton-line short" />
                  </div>
                </div>
              ))}
            </div>
          ) : items.length === 0 ? (
            <div className="panel discover-empty-state">
              <Compass size={26} aria-hidden="true" />
              {catalog &&
              catalog.hiddenDuplicateCount > 0 &&
              hideExisting ? (
                <>
                  <h3>本页 {catalog.hiddenDuplicateCount} 部漫画均已在书库或下载队列中</h3>
                  <p className="muted">
                    可以点击「下一页」继续发现未入库新漫，或取消勾选「自动排除书库已有漫画」查看全部结果。
                  </p>
                  <div className="discover-empty-actions">
                    <button
                      type="button"
                      className="secondary-action"
                      onClick={() => setHideExisting(false)}
                    >
                      显示已过滤的 {catalog.hiddenDuplicateCount} 部漫画
                    </button>
                    {catalog.hasMore && (
                      <button
                        type="button"
                        className="primary-action"
                        onClick={() => setPage((p) => p + 1)}
                      >
                        浏览下一页
                      </button>
                    )}
                  </div>
                </>
              ) : (
                <>
                  <h3>暂无符合条件的在线漫画</h3>
                  <p className="muted">
                    请尝试更换关键词、切换站点或放宽地区与题材筛选条件。
                  </p>
                </>
              )}
            </div>
          ) : (
            <div className="discover-grid">
              {items.map((item) => {
                const variant = resolveActiveVariant(item);
                const isNew = item.dedupe.status === "new";
                const isQueued = item.dedupe.status === "inQueue";
                const isInLib = item.dedupe.status === "inLibrary";
                const isSuspected =
                  item.dedupe.status === "suspectedDuplicate";
                const isSelected = selectedUris.has(item.uri);
                const isImporting = importingUris.has(item.uri);
                const similarMatches = item.similarMatches ?? [];
                const hasSimilarWarning = isNew && similarMatches.length > 0;
                const coverSrc = item.coverLocalPath
                  ? convertFileSrc(item.coverLocalPath)
                  : undefined;

                return (
                  <article
                    key={item.uri}
                    className={[
                      "discover-card",
                      isSelected ? "selected" : "",
                      isInLib || isQueued ? "already-owned" : "",
                    ]
                      .filter(Boolean)
                      .join(" ")}
                  >
                    <div className="discover-card-cover">
                      {coverSrc ? (
                        <img src={coverSrc} alt="" loading="lazy" />
                      ) : (
                        <div className="book-tile" aria-hidden="true">
                          <BookMarked size={28} />
                        </div>
                      )}

                      {isNew && (
                        <button
                          type="button"
                          className={
                            isSelected
                              ? "discover-select-check checked"
                              : "discover-select-check"
                          }
                          aria-label={`${isSelected ? "取消选择" : "选择"} ${item.name}`}
                          onClick={() => toggleSelectCard(item)}
                        >
                          {isSelected && <Check size={13} />}
                        </button>
                      )}

                      <span
                        className={`discover-dedupe-badge ${hasSimilarWarning ? "similar" : item.dedupe.status}`}
                        title={
                          hasSimilarWarning
                            ? `书库已有类似：《${similarMatches[0].title}》（${similarMatches[0].reason}）`
                            : (item.dedupe.reason ?? undefined)
                        }
                      >
                        {hasSimilarWarning
                          ? "书库有类似书"
                          : isNew
                            ? "新漫"
                            : isQueued
                              ? "排队中"
                              : isInLib
                                ? item.dedupe.matchedChapterCount > 0
                                  ? `已在库 · ${item.dedupe.matchedChapterCount} 话`
                                  : "已在书库"
                                : "疑似同书"}
                      </span>

                      {variant.finished !== undefined &&
                        variant.finished !== null && (
                          <span
                            className={`discover-status-chip ${variant.finished ? "completed" : "ongoing"}`}
                          >
                            {variant.finished ? "完结" : "连载"}
                          </span>
                        )}
                    </div>

                    <div className="discover-card-body">
                      <h3 className="discover-card-title" title={item.name}>
                        {item.name}
                      </h3>
                      <p className="discover-card-meta muted">
                        {item.authors.length > 0
                          ? item.authors.slice(0, 2).join(" / ")
                          : variant.sourceLabel}
                        {variant.latestHint ? ` · ${variant.latestHint}` : ""}
                      </p>

                      {/* Cross-site variant pills */}
                      <div className="discover-variant-row">
                        {item.sources.map((src) => {
                          const active = src.uri === variant.uri;
                          return (
                            <button
                              key={src.uri}
                              type="button"
                              className={
                                active
                                  ? "discover-source-pill active"
                                  : "discover-source-pill"
                              }
                              title={`使用 ${src.sourceLabel} 源 (${src.uri})`}
                              onClick={() =>
                                setVariantOverrides((prev) => ({
                                  ...prev,
                                  [item.uri]: src.uri,
                                }))
                              }
                            >
                              {src.sourceLabel}
                            </button>
                          );
                        })}
                      </div>

                      {isSuspected && item.dedupe.matchedTitle ? (
                        <p className="discover-dup-hint">
                          与《{item.dedupe.matchedTitle}》高度相似（
                          {item.dedupe.reason ?? "同书疑似"}）
                        </p>
                      ) : hasSimilarWarning ? (
                        <p className="discover-dup-hint">
                          书库有类似：《{similarMatches[0].title}》
                          {similarMatches[0].chapterCount > 0
                            ? `（${similarMatches[0].chapterCount} 话）`
                            : ""}
                          {similarMatches.length > 1
                            ? ` 等 ${similarMatches.length} 部`
                            : ""}{" "}
                          · {similarMatches[0].reason}
                        </p>
                      ) : null}

                      <div className="discover-card-actions">
                        {isNew ? (
                          <>
                            <button
                              type="button"
                              className="primary-action compact-action discover-import-btn"
                              disabled={isImporting || isBatchImporting}
                              onClick={() => void handleQuickImport(item, false)}
                            >
                              <DownloadCloud size={14} aria-hidden="true" />
                              {isImporting ? "入库中…" : "一键入库并下载"}
                            </button>
                            <button
                              type="button"
                              className="secondary-action compact-action"
                              disabled={isImporting || isBatchImporting}
                              title="打开章节选择列表手动挑章导入"
                              onClick={() => onOpenManualImport(variant.uri)}
                            >
                              <Layers size={13} aria-hidden="true" />
                              选章
                            </button>
                          </>
                        ) : isSuspected ? (
                          <>
                            <button
                              type="button"
                              className="secondary-action compact-action discover-import-btn"
                              onClick={() =>
                                onOpenExistingComic(
                                  item.dedupe.matchedComicId,
                                  item.dedupe.matchedLocation,
                                  item.dedupe.matchedUri,
                                )
                              }
                            >
                              <BookOpen size={14} aria-hidden="true" />
                              查看已有
                            </button>
                            <button
                              type="button"
                              className="secondary-action compact-action"
                              disabled={isImporting || isBatchImporting}
                              title="确认不是同一部漫画，强制一键入库并下载"
                              onClick={() => void handleQuickImport(item, true)}
                            >
                              {isImporting ? "入库中…" : "仍要入库"}
                            </button>
                          </>
                        ) : (
                          <>
                            <button
                              type="button"
                              className="secondary-action compact-action discover-import-btn"
                              onClick={() =>
                                onOpenExistingComic(
                                  item.dedupe.matchedComicId,
                                  item.dedupe.matchedLocation,
                                  item.dedupe.matchedUri,
                                )
                              }
                            >
                              <BookOpen size={14} aria-hidden="true" />
                              {isQueued ? "查看队列/书库" : "查看书库"}
                            </button>
                            <button
                              type="button"
                              className="secondary-action compact-action"
                              title="打开章节选择列表补下章节"
                              onClick={() => onOpenManualImport(variant.uri)}
                            >
                              选章
                            </button>
                          </>
                        )}
                      </div>
                    </div>
                  </article>
                );
              })}
            </div>
          )}

          {/* Pagination Footer */}
          {catalog && (page > 1 || catalog.hasMore) && (
            <div className="discover-pagination">
              <button
                type="button"
                className="secondary-action"
                disabled={page <= 1 || isLoading}
                onClick={() => setPage((p) => Math.max(1, p - 1))}
              >
                上一页
              </button>
              <span className="muted">第 {page} 页</span>
              <button
                type="button"
                className="secondary-action"
                disabled={!catalog.hasMore || isLoading}
                onClick={() => setPage((p) => p + 1)}
              >
                下一页
              </button>
            </div>
          )}
        </>
      )}

      {similarConfirm && (
        <div
          className="modal-backdrop confirm-backdrop"
          role="presentation"
          onClick={() => setSimilarConfirm(null)}
        >
          <div
            ref={similarModalRef}
            className="modal-dialog discover-similar-modal"
            role="dialog"
            aria-modal="true"
            tabIndex={-1}
            aria-labelledby="discover-similar-title"
            onClick={(event) => event.stopPropagation()}
          >
            <div className="modal-header">
              <div className="discover-similar-head">
                <AlertTriangle
                  size={18}
                  className="discover-similar-icon"
                  aria-hidden="true"
                />
                <h2 id="discover-similar-title">书库中已有名字类似的漫画</h2>
              </div>
              <button
                type="button"
                className="icon-action"
                aria-label="关闭相似漫画提示"
                onClick={() => setSimilarConfirm(null)}
              >
                <X size={16} />
              </button>
            </div>

            <p className="discover-similar-lead">
              即将下载<strong>《{similarConfirm.item.name}》</strong>
              ，系统检测到书库或下载队列中已有以下名字相似的作品，请确认是否仍要继续下载：
            </p>
            {similarConfirm.message && (
              <p className="discover-similar-note muted">
                {similarConfirm.message}
              </p>
            )}

            <ul className="discover-similar-list">
              {similarConfirm.matches.map((match, idx) => (
                <li
                  key={`${match.comicId ?? match.uri ?? match.title}-${idx}`}
                  className="discover-similar-row"
                >
                  <div className="discover-similar-row-info">
                    <div className="discover-similar-row-title">
                      <strong>《{match.title}》</strong>
                      <span className="discover-similar-score">
                        {Math.round(match.similarity * 100)}%
                      </span>
                      <span className="discover-similar-state">
                        {match.inActiveQueue
                          ? "下载队列中"
                          : match.chapterCount > 0
                            ? `已在库 · ${match.chapterCount} 话`
                            : "已在书库"}
                      </span>
                    </div>
                    <span className="muted discover-similar-reason">
                      {match.reason}
                    </span>
                  </div>
                  <button
                    type="button"
                    className="secondary-action compact-action"
                    onClick={() => {
                      setSimilarConfirm(null);
                      onOpenExistingComic(
                        match.comicId,
                        match.location,
                        match.uri,
                      );
                    }}
                  >
                    <BookOpen size={13} aria-hidden="true" />
                    查看书库
                  </button>
                </li>
              ))}
            </ul>

            <div className="modal-actions">
              <button
                type="button"
                className="secondary-action"
                onClick={() => setSimilarConfirm(null)}
              >
                放弃下载
              </button>
              <button
                type="button"
                className="primary-action"
                onClick={() => {
                  const target = similarConfirm.item;
                  setSimilarConfirm(null);
                  void handleQuickImport(target, true);
                }}
              >
                <DownloadCloud size={14} aria-hidden="true" />
                继续下载入库
              </button>
            </div>
          </div>
        </div>
      )}
    </section>
  );
});
