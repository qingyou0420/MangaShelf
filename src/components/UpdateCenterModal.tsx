import { useEffect, useMemo, useRef, useState } from "react";
import {
  shouldIgnoreModalEscape,
  useModalFocusTrap,
} from "../hooks/useModalFocusTrap";
import {
  AlertCircle,
  CheckCircle2,
  FolderSync,
  GitMerge,
  Globe,
  HardDriveDownload,
  Link2,
  Play,
  RefreshCw,
  RotateCcw,
  Search,
  Square,
  Trash2,
  X,
} from "lucide-react";
import {
  checkMangaNetworkConnectivity,
  getMangaNetworkProxyConfig,
  setMangaNetworkProxyConfig,
} from "../lib/api";
import { formatSourceLabel } from "../lib/sources";
import type {
  MangaConOverview,
  MangaConTaskItem,
  MangaConUpdateItem,
  NetworkConnectivityReport,
  NetworkProxyMode,
  ParsedMangaUrlResult,
} from "../lib/types";
import { DedupBindPanel, type DedupBindSubView } from "./DedupBindPanel";
import { NetworkDiagnosticsPanel } from "./update-center/NetworkDiagnosticsPanel";
import { TaskQueuePanel } from "./update-center/TaskQueuePanel";
import { UrlImportPanel } from "./update-center/UrlImportPanel";

export type UpdateCenterTab =
  | "pending"
  | "tasks"
  | "gaps"
  | "import"
  | "dedup-bind";

interface UpdateCenterModalProps {
  isOpen: boolean;
  initialTab?: UpdateCenterTab;
  initialDedupBindSubView?: DedupBindSubView;
  initialImportUrl?: string;
  bookshelfRoot?: string;
  databasePath?: string;
  overview: MangaConOverview | null;
  isLoading: boolean;
  isWorking: boolean;
  autoCloseProcess: boolean;
  isScanningLibrary?: boolean;
  isParsingUrl?: boolean;
  parsedManga?: ParsedMangaUrlResult | null;
  parseError?: string | null;
  showToast?: (message: string) => void;
  confirm?: (message: string) => Promise<boolean>;
  onSyncLocations?: (locations: string[], quiet?: boolean) => Promise<void>;
  onClose: () => void;
  onRefresh: (includeLocalGaps?: boolean) => void;
  onToggleAutoClose: (enabled: boolean) => void;
  onToggleWebpOriginal: (saveWebpDirectly: boolean) => void;
  onQueueUpdates: (params: {
    selectedVolumeIds?: number[];
    includeLocalGaps?: boolean;
  }) => void;
  onRepairFailed: () => void;
  onResumeUnfinished: () => void;
  onClearFinished: () => void;
  onLaunchRemoteCheck: () => void;
  onStopProcess: () => void;
  onSyncUpdated: () => void;
  onFullScanLibrary: () => void;
  onOpenMangaByLocation?: (mangaLocation: string, uri?: string) => void;
  onPrioritizeManga?: (uri: string, mangaLocation: string) => void;
  onCancelTask?: (taskId: number, label: string) => void;
  onCancelMangaTasks?: (uri: string, mangaLocation: string) => void;
  onParseUrl?: (url: string) => Promise<ParsedMangaUrlResult | null>;
  onClearParsedManga?: () => void;
  onImportParsedManga?: (params: {
    selectedVolumeKeys: string[];
    addToFavorites: boolean;
    customLocation?: string;
  }) => Promise<boolean>;
}

const EMPTY_UPDATES: MangaConUpdateItem[] = [];
const EMPTY_TASKS: MangaConTaskItem[] = [];

function formatSourceFromUri(uri: string): string {
  return formatSourceLabel(uri, "compact") ?? "图源";
}

function formatUpdateTick(tick: number): string {
  if (!tick || tick <= 0) {
    return "未知";
  }
  const ms = tick > 1_000_000_000_000 ? tick : tick * 1000;
  const date = new Date(ms);
  if (Number.isNaN(date.getTime())) {
    return "未知";
  }
  return date.toLocaleString("zh-CN", { hour12: false });
}

export function UpdateCenterModal({
  isOpen,
  initialTab = "pending",
  initialDedupBindSubView = "dedup",
  initialImportUrl,
  bookshelfRoot = "",
  databasePath = "",
  overview,
  isLoading,
  isWorking,
  autoCloseProcess,
  isScanningLibrary = false,
  isParsingUrl = false,
  parsedManga = null,
  parseError = null,
  showToast,
  confirm,
  onSyncLocations,
  onClose,
  onRefresh,
  onToggleAutoClose,
  onToggleWebpOriginal,
  onQueueUpdates,
  onRepairFailed,
  onResumeUnfinished,
  onClearFinished,
  onLaunchRemoteCheck,
  onStopProcess,
  onSyncUpdated,
  onFullScanLibrary,
  onOpenMangaByLocation,
  onPrioritizeManga,
  onCancelTask,
  onCancelMangaTasks,
  onParseUrl,
  onClearParsedManga,
  onImportParsedManga,
}: UpdateCenterModalProps) {
  const [activeTab, setActiveTab] = useState<UpdateCenterTab>(initialTab);
  const [selectedVolumeIds, setSelectedVolumeIds] = useState<Set<number>>(
    new Set(),
  );
  const [selectedGapIds, setSelectedGapIds] = useState<Set<number>>(new Set());
  const [gapFilterQuery, setGapFilterQuery] = useState("");
  const [includeLocalGaps, setIncludeLocalGaps] = useState(false);
  const [filterQuery, setFilterQuery] = useState("");
  const [pendingVisibleLimit, setPendingVisibleLimit] = useState(200);
  const [gapsVisibleLimit, setGapsVisibleLimit] = useState(200);
  const [urlInput, setUrlInput] = useState("");
  const dialogRef = useRef<HTMLDivElement>(null);
  useModalFocusTrap(dialogRef, isOpen);

  useEffect(() => {
    setPendingVisibleLimit(200);
  }, [filterQuery, isOpen]);

  useEffect(() => {
    setGapsVisibleLimit(200);
  }, [gapFilterQuery, isOpen]);

  // Network proxy & connectivity diagnostic state
  const [showNetworkPanel, setShowNetworkPanel] = useState(false);
  const [proxyMode, setProxyMode] = useState<NetworkProxyMode>("system");
  const [customProxyInput, setCustomProxyInput] = useState("");
  const [isProbingNetwork, setIsProbingNetwork] = useState(false);
  const [isSavingProxy, setIsSavingProxy] = useState(false);
  const [networkReport, setNetworkReport] =
    useState<NetworkConnectivityReport | null>(null);

  const pendingUpdates = overview?.pendingUpdates ?? EMPTY_UPDATES;
  const localGaps = overview?.localGaps ?? EMPTY_UPDATES;
  const recentTasks = overview?.taskStatus.recentTasks ?? EMPTY_TASKS;

  useEffect(() => {
    if (!isOpen) {
      return;
    }
    void Promise.resolve(getMangaNetworkProxyConfig?.())
      .then((cfg) => {
        if (cfg && typeof cfg === "object") {
          setProxyMode(cfg.mode);
          setCustomProxyInput(cfg.customUrl ?? "");
        }
      })
      .catch(() => undefined);
  }, [isOpen]);

  async function handleProbeConnectivity() {
    if (isProbingNetwork) {
      return;
    }
    setIsProbingNetwork(true);
    try {
      const report = await Promise.resolve(checkMangaNetworkConnectivity?.());
      if (report && typeof report === "object") {
        setNetworkReport(report);
        onRefresh(false);
      }
    } catch (cause) {
      showToast?.(cause instanceof Error ? cause.message : String(cause));
    } finally {
      setIsProbingNetwork(false);
    }
  }

  async function handleSaveProxyAndProbe(
    nextMode: NetworkProxyMode,
    nextCustomUrl?: string,
  ) {
    if (isSavingProxy) {
      return;
    }
    const urlToSave = (nextCustomUrl ?? customProxyInput).trim();
    if (nextMode === "custom" && !urlToSave) {
      showToast?.(
        "请填写本地代理地址（例如 http://127.0.0.1:7897 或 socks5://127.0.0.1:10808）",
      );
      return;
    }
    setIsSavingProxy(true);
    try {
      const saved = await Promise.resolve(
        setMangaNetworkProxyConfig?.({
          mode: nextMode,
          customUrl: urlToSave,
        }),
      );
      if (saved && typeof saved === "object") {
        setProxyMode(saved.mode);
        setCustomProxyInput(saved.customUrl);
      } else {
        setProxyMode(nextMode);
      }
      showToast?.(
        nextMode === "system"
          ? "已切换为跟随 Windows 系统代理，正在检测图源连通性…"
          : nextMode === "direct"
            ? "已切换为直连 / TUN 模式，正在检测图源连通性…"
            : `已保存自定义代理 ${saved?.customUrl ?? urlToSave}，正在检测图源连通性…`,
      );
      setIsProbingNetwork(true);
      try {
        const report = await Promise.resolve(checkMangaNetworkConnectivity?.());
        if (report && typeof report === "object") {
          setNetworkReport(report);
          onRefresh(false);
        }
      } finally {
        setIsProbingNetwork(false);
      }
    } catch (cause) {
      showToast?.(cause instanceof Error ? cause.message : String(cause));
    } finally {
      setIsSavingProxy(false);
    }
  }

  useEffect(() => {
    if (isOpen) {
      setActiveTab(initialTab);
    }
  }, [isOpen, initialTab]);

  useEffect(() => {
    if (isOpen && initialImportUrl?.trim()) {
      setUrlInput(initialImportUrl.trim());
    }
  }, [isOpen, initialImportUrl]);

  const seenPendingVolumeIdsRef = useRef<Set<number>>(new Set());
  const seenGapVolumeIdsRef = useRef<Set<number>>(new Set());

  useEffect(() => {
    if (!isOpen) {
      seenPendingVolumeIdsRef.current.clear();
      return;
    }
    setSelectedVolumeIds((prev) => {
      const activeIds = new Set(pendingUpdates.map((item) => item.volumeId));
      const next = new Set<number>();
      for (const id of prev) {
        if (activeIds.has(id)) {
          next.add(id);
        }
      }
      for (const id of activeIds) {
        if (!seenPendingVolumeIdsRef.current.has(id)) {
          seenPendingVolumeIdsRef.current.add(id);
          next.add(id);
        }
      }
      return next;
    });
  }, [isOpen, pendingUpdates]);

  useEffect(() => {
    if (!isOpen) {
      seenGapVolumeIdsRef.current.clear();
      return;
    }
    setSelectedGapIds((prev) => {
      const activeIds = new Set(localGaps.map((item) => item.volumeId));
      const next = new Set<number>();
      for (const id of prev) {
        if (activeIds.has(id)) {
          next.add(id);
        }
      }
      for (const id of activeIds) {
        if (!seenGapVolumeIdsRef.current.has(id)) {
          seenGapVolumeIdsRef.current.add(id);
          next.add(id);
        }
      }
      return next;
    });
  }, [isOpen, localGaps]);

  useEffect(() => {
    if (!isOpen) {
      return;
    }
    function handleKeyDown(event: KeyboardEvent) {
      if (!shouldIgnoreModalEscape(event)) {
        onClose();
      }
    }
    window.addEventListener("keydown", handleKeyDown);
    return () => window.removeEventListener("keydown", handleKeyDown);
  }, [isOpen, onClose]);

  const filteredPending = useMemo(() => {
    const q = filterQuery.trim().toLowerCase();
    if (!q) {
      return pendingUpdates;
    }
    return pendingUpdates.filter(
      (item) =>
        item.mangaName.toLowerCase().includes(q) ||
        item.location.toLowerCase().includes(q) ||
        item.chapterTitle.toLowerCase().includes(q),
    );
  }, [pendingUpdates, filterQuery]);

  const filteredGaps = useMemo(() => {
    const q = gapFilterQuery.trim().toLowerCase();
    if (!q) {
      return localGaps;
    }
    return localGaps.filter(
      (item) =>
        item.mangaName.toLowerCase().includes(q) ||
        item.location.toLowerCase().includes(q) ||
        item.chapterTitle.toLowerCase().includes(q),
    );
  }, [localGaps, gapFilterQuery]);

  if (!isOpen) {
    return null;
  }

  const activeTasks = overview?.taskStatus.activeTasks ?? 0;
  const finishedTasks = overview?.taskStatus.finishedTasks ?? 0;
  const failedTasks = overview?.taskStatus.failedTasks ?? 0;
  const totalTasks = overview?.taskStatus.totalTasks ?? 0;
  const localGapsCount = overview?.localGapsCount ?? 0;
  const saveWebpDirectly = overview ? !overview.webpToPng : true;
  const activeDownloadingTask =
    recentTasks.find((t) => t.status === "active") ?? null;

  const processStatusLabel = (() => {
    const checkProg = overview?.updateCheckProgress;
    if (checkProg) {
      if (checkProg.checkedCount === 0) {
        return checkProg.currentMangaName || "正在拉取全站最近更新目录索引…";
      }
      const foundSuffix =
        checkProg.newChaptersFound > 0
          ? ` · 新发现 ${checkProg.newChaptersFound} 话`
          : "";
      return `正在检测远端更新 (${checkProg.checkedCount}/${checkProg.totalCount}) · 《${checkProg.currentMangaName}》${foundSuffix}`;
    }
    if (!overview?.isProcessRunning) {
      return "后台服务待命";
    }
    if (!activeDownloadingTask) {
      return "后台服务运行中";
    }
    const done = activeDownloadingTask.downloadedPages ?? 0;
    const total = activeDownloadingTask.totalPages ?? 0;
    if (total > 0) {
      const pct = Math.min(100, Math.round((done / total) * 100));
      return `正在下载 ${activeDownloadingTask.chapterTitle} · ${done}/${total} 页 (${pct}%)`;
    }
    if (done > 0) {
      return `正在下载 ${activeDownloadingTask.chapterTitle} · 已存 ${done} 页`;
    }
    return `正在解析 ${activeDownloadingTask.chapterTitle}…`;
  })();

  function toggleOne(item: MangaConUpdateItem) {
    setSelectedVolumeIds((current) => {
      const next = new Set(current);
      if (next.has(item.volumeId)) {
        next.delete(item.volumeId);
      } else {
        next.add(item.volumeId);
      }
      return next;
    });
  }

  function toggleAllFiltered() {
    const allSelected =
      filteredPending.length > 0 &&
      filteredPending.every((item) => selectedVolumeIds.has(item.volumeId));
    setSelectedVolumeIds((current) => {
      const next = new Set(current);
      if (allSelected) {
        for (const item of filteredPending) {
          next.delete(item.volumeId);
        }
      } else {
        for (const item of filteredPending) {
          next.add(item.volumeId);
        }
      }
      return next;
    });
  }

  function toggleGapOne(item: MangaConUpdateItem) {
    setSelectedGapIds((current) => {
      const next = new Set(current);
      if (next.has(item.volumeId)) {
        next.delete(item.volumeId);
      } else {
        next.add(item.volumeId);
      }
      return next;
    });
  }

  function toggleAllFilteredGaps() {
    const allSelected =
      filteredGaps.length > 0 &&
      filteredGaps.every((item) => selectedGapIds.has(item.volumeId));
    setSelectedGapIds((current) => {
      const next = new Set(current);
      if (allSelected) {
        for (const item of filteredGaps) {
          next.delete(item.volumeId);
        }
      } else {
        for (const item of filteredGaps) {
          next.add(item.volumeId);
        }
      }
      return next;
    });
  }

  const queueCount =
    selectedVolumeIds.size + (includeLocalGaps ? localGaps.length : 0);

  return (
    <div
      className="modal-backdrop"
      role="presentation"
      onClick={(event) => {
        if (event.target === event.currentTarget) {
          onClose();
        }
      }}
    >
      <div
        ref={dialogRef}
        className="modal-dialog update-center-modal"
        role="dialog"
        aria-modal="true"
        tabIndex={-1}
        aria-labelledby="update-center-title"
      >
        <div className="modal-header">
          <div className="update-center-title-group">
            <h2 id="update-center-title">连载更新与增量同步中心</h2>
            <span
              className={
                overview?.isProcessRunning
                  ? "update-status-pill running"
                  : "update-status-pill idle"
              }
            >
              {processStatusLabel}
            </span>
          </div>
          <div className="network-header-actions">
            <button
              type="button"
              className={
                showNetworkPanel
                  ? "secondary-action compact active"
                  : "secondary-action compact"
              }
              onClick={() => {
                const next = !showNetworkPanel;
                setShowNetworkPanel(next);
                if (next && !networkReport && !isProbingNetwork) {
                  void handleProbeConnectivity();
                }
              }}
              title="配置代理端口并实时检测拷贝漫画与漫画柜连通性"
            >
              <Globe size={14} aria-hidden="true" />
              代理与连通性
            </button>
            <button
              type="button"
              className="icon-action"
              aria-label="关闭更新中心"
              onClick={onClose}
            >
              <X size={16} />
            </button>
          </div>
        </div>

        {showNetworkPanel && (
          <NetworkDiagnosticsPanel
            proxyMode={proxyMode}
            customProxyInput={customProxyInput}
            isProbingNetwork={isProbingNetwork}
            isSavingProxy={isSavingProxy}
            networkReport={networkReport}
            onSelectProxyMode={setProxyMode}
            onChangeCustomProxyInput={setCustomProxyInput}
            onSaveProxyAndProbe={(mode) => void handleSaveProxyAndProbe(mode)}
            onProbeConnectivity={() => void handleProbeConnectivity()}
          />
        )}

        <p className="update-center-subtitle muted">
          已关联 {overview?.totalTrackedMangas ?? 0} 部连载漫画 · 最近远端检测：
          {formatUpdateTick(overview?.maxUpdateTick ?? 0)} ·
          启动时与每隔 1 小时自动检测并入队下载新话，失败章节在其他话下载成功后自动重试
        </p>

        {activeTab !== "import" && activeTab !== "dedup-bind" && (
          <>
            <div className="update-center-stats">
              <button
                type="button"
                className={
                  activeTab === "pending"
                    ? "update-stat-card active"
                    : "update-stat-card"
                }
                onClick={() => setActiveTab("pending")}
              >
                <span>待更章节</span>
                <strong>{pendingUpdates.length}</strong>
              </button>
              <button
                type="button"
                className={
                  activeTab === "tasks"
                    ? "update-stat-card active"
                    : "update-stat-card"
                }
                onClick={() => setActiveTab("tasks")}
              >
                <span>活动队列 / 已完成</span>
                <strong>
                  {activeTasks} / {finishedTasks}
                </strong>
              </button>
              <button
                type="button"
                className={
                  activeTab === "gaps"
                    ? "update-stat-card active"
                    : "update-stat-card"
                }
                onClick={() => setActiveTab("gaps")}
              >
                <span>本地缺话</span>
                <strong>{localGapsCount}</strong>
              </button>
              <button
                type="button"
                className="update-stat-card"
                onClick={() => setActiveTab("import")}
              >
                <span>网址导入新书</span>
                <strong>
                  {parsedManga ? `${parsedManga.totalChapters} 话` : "粘贴链接"}
                </strong>
              </button>
              <button
                type="button"
                className="update-stat-card"
                onClick={() => setActiveTab("dedup-bind")}
              >
                <span>批量绑源 / 同书去重</span>
                <strong>一键择优</strong>
              </button>
            </div>

            <div className="update-center-options">
              <label className="update-checkbox">
                <input
                  type="checkbox"
                  checked={saveWebpDirectly}
                  disabled={isWorking || !overview?.available}
                  onChange={(event) =>
                    onToggleWebpOriginal(event.target.checked)
                  }
                />
                <span>直存 WebP 原图（不转 PNG，省空间 60%+）</span>
              </label>
              <label className="update-checkbox">
                <input
                  type="checkbox"
                  checked={includeLocalGaps}
                  disabled={isWorking}
                  onChange={(event) =>
                    setIncludeLocalGaps(event.target.checked)
                  }
                />
                <span>入队时同时补齐本地缺话（{localGapsCount} 话）</span>
              </label>
              <label className="update-checkbox">
                <input
                  type="checkbox"
                  checked={autoCloseProcess}
                  onChange={(event) => onToggleAutoClose(event.target.checked)}
                />
                <span>队列完成后自动关闭后台服务并同步书架</span>
              </label>
            </div>
          </>
        )}

        {activeTab !== "import" && activeTab !== "dedup-bind" && (
          <div className="update-center-actions">
            <button
              type="button"
              className="primary-action"
              disabled={isWorking || queueCount === 0}
              onClick={() =>
                onQueueUpdates({
                  selectedVolumeIds: Array.from(selectedVolumeIds),
                  includeLocalGaps,
                })
              }
            >
              <HardDriveDownload size={15} aria-hidden="true" />
              一键入队并启动更新（{queueCount} 话）
            </button>

            <button
              type="button"
              className="secondary-action"
              onClick={() => setActiveTab("import")}
            >
              <Link2 size={15} aria-hidden="true" />
              网址导入新书
            </button>

            <button
              type="button"
              className="secondary-action"
              onClick={() => setActiveTab("dedup-bind")}
              title="批量为未关联漫画绑定最优追更源，并对跨站同名/微差译名重复漫画一键择优去重"
            >
              <GitMerge size={15} aria-hidden="true" />
              批量绑源与去重
            </button>

            <button
              type="button"
              className="secondary-action"
              disabled={isWorking || isScanningLibrary}
              onClick={onSyncUpdated}
              title="只扫描有更新或新加入的漫画目录，秒级完成"
            >
              <FolderSync size={15} aria-hidden="true" />
              按需同步书架
            </button>

            <button
              type="button"
              className="secondary-action"
              disabled={isWorking || Boolean(overview?.updateCheckProgress)}
              onClick={onLaunchRemoteCheck}
            >
              <Play size={15} aria-hidden="true" />
              {overview?.updateCheckProgress
                ? `检测中 (${overview.updateCheckProgress.checkedCount}/${overview.updateCheckProgress.totalCount})`
                : "启动远端新话检测"}
            </button>

            {overview?.isProcessRunning && (
              <button
                type="button"
                className="secondary-action"
                disabled={isWorking}
                onClick={onStopProcess}
              >
                <Square size={14} aria-hidden="true" />
                停止后台服务
              </button>
            )}

            {activeTasks > 0 && !overview?.isProcessRunning && (
              <button
                type="button"
                className="secondary-action"
                disabled={isWorking}
                onClick={onResumeUnfinished}
              >
                <Play size={15} aria-hidden="true" />
                继续未完队列（{activeTasks}）
              </button>
            )}

            {failedTasks > 0 && (
              <button
                type="button"
                className="secondary-action"
                disabled={isWorking}
                onClick={onRepairFailed}
              >
                <RotateCcw size={15} aria-hidden="true" />
                重试失败章节（{failedTasks}）
              </button>
            )}

            {finishedTasks > 0 && (
              <button
                type="button"
                className="secondary-action"
                disabled={isWorking}
                onClick={onClearFinished}
              >
                <Trash2 size={15} aria-hidden="true" />
                清理已完成记录（{finishedTasks}）
              </button>
            )}
          </div>
        )}

        {activeTab !== "import" &&
          activeTab !== "dedup-bind" &&
          overview?.taskStatus.lastErrorMessage && (
            <div className="update-import-error" role="alert">
              <AlertCircle size={15} aria-hidden="true" />
              <span style={{ flex: 1 }}>
                {overview.taskStatus.lastErrorMessage}
              </span>
              <button
                type="button"
                className="secondary-action compact"
                onClick={() => {
                  setShowNetworkPanel(true);
                  void handleProbeConnectivity();
                }}
              >
                <Globe size={13} aria-hidden="true" />
                检测代理与出口
              </button>
            </div>
          )}

        <div className="update-center-tabs" role="tablist">
          <button
            type="button"
            role="tab"
            aria-selected={activeTab === "pending"}
            className={
              activeTab === "pending"
                ? "segmented-item active"
                : "segmented-item"
            }
            onClick={() => setActiveTab("pending")}
          >
            待更章节 ({pendingUpdates.length})
          </button>
          <button
            type="button"
            role="tab"
            aria-selected={activeTab === "tasks"}
            className={
              activeTab === "tasks" ? "segmented-item active" : "segmented-item"
            }
            onClick={() => setActiveTab("tasks")}
          >
            任务队列 ({totalTasks})
          </button>
          <button
            type="button"
            role="tab"
            aria-selected={activeTab === "gaps"}
            className={
              activeTab === "gaps" ? "segmented-item active" : "segmented-item"
            }
            onClick={() => setActiveTab("gaps")}
          >
            本地缺话 ({localGapsCount})
          </button>
          <button
            type="button"
            role="tab"
            aria-selected={activeTab === "import"}
            className={
              activeTab === "import"
                ? "segmented-item active"
                : "segmented-item"
            }
            onClick={() => setActiveTab("import")}
          >
            网址导入新书
          </button>
          <button
            type="button"
            role="tab"
            aria-selected={activeTab === "dedup-bind"}
            className={
              activeTab === "dedup-bind"
                ? "segmented-item active"
                : "segmented-item"
            }
            onClick={() => setActiveTab("dedup-bind")}
          >
            批量绑源与同书去重
          </button>
        </div>

        {activeTab === "pending" && (
          <div className="update-tab-panel">
            <div className="update-list-toolbar">
              <label className="search-field compact">
                <Search size={14} aria-hidden="true" />
                <input
                  type="search"
                  value={filterQuery}
                  placeholder="筛选待更漫画或章节…"
                  onChange={(event) => setFilterQuery(event.target.value)}
                />
              </label>
              <button
                type="button"
                className="secondary-action"
                disabled={filteredPending.length === 0}
                onClick={toggleAllFiltered}
              >
                {filteredPending.length > 0 &&
                filteredPending.every((item) =>
                  selectedVolumeIds.has(item.volumeId),
                )
                  ? "取消全选"
                  : "全选当前"}
              </button>
            </div>

            {filteredPending.length === 0 ? (
              <div className="update-empty-state muted">
                <CheckCircle2 size={18} aria-hidden="true" />
                <span>
                  {pendingUpdates.length === 0
                    ? "当前所有已检出的新章节均已入队或同步完毕。"
                    : "没有匹配的待更章节。"}
                </span>
              </div>
            ) : (
              <>
                <ul className="update-item-list">
                  {filteredPending.slice(0, pendingVisibleLimit).map((item) => {
                    const checked = selectedVolumeIds.has(item.volumeId);
                    return (
                      <li key={item.volumeId} className="update-item-row">
                        <label className="update-item-label">
                          <input
                            type="checkbox"
                            checked={checked}
                            onChange={() => toggleOne(item)}
                          />
                          <span className="update-source-tag">
                            {item.sourceLabel || formatSourceFromUri(item.uri)}
                          </span>
                          <strong className="update-item-manga">
                            {item.mangaName}
                          </strong>
                          <span className="update-item-chapter">
                            {item.chapterTitle}
                          </span>
                        </label>
                        <span className="update-item-folder muted">
                          {item.location}
                        </span>
                      </li>
                    );
                  })}
                </ul>
                {filteredPending.length > pendingVisibleLimit && (
                  <div className="list-chunk-footer">
                    <span className="muted">
                      已显示 {pendingVisibleLimit} / {filteredPending.length} 话待更章节
                    </span>
                    <div className="list-chunk-actions">
                      <button
                        type="button"
                        className="secondary-action compact-action"
                        onClick={() =>
                          setPendingVisibleLimit((prev) => prev + 200)
                        }
                      >
                        加载更多 (+200)
                      </button>
                      <button
                        type="button"
                        className="secondary-action compact-action"
                        onClick={() =>
                          setPendingVisibleLimit(filteredPending.length)
                        }
                      >
                        展开全部 ({filteredPending.length})
                      </button>
                    </div>
                  </div>
                )}
              </>
            )}
          </div>
        )}

        {activeTab === "tasks" && (
          <TaskQueuePanel
            recentTasks={recentTasks}
            activeDownloadingTaskId={activeDownloadingTask?.taskId}
            isProcessRunning={Boolean(overview?.isProcessRunning)}
            isWorking={isWorking}
            pausedSources={overview?.taskStatus.pausedSources ?? []}
            onOpenMangaByLocation={onOpenMangaByLocation}
            onPrioritizeManga={onPrioritizeManga}
            onCancelTask={onCancelTask}
            onCancelMangaTasks={onCancelMangaTasks}
          />
        )}

        {activeTab === "gaps" && (
          <div className="update-tab-panel">
            <div className="update-list-toolbar">
              {localGaps.length > 0 ? (
                <label className="search-field compact">
                  <Search size={14} aria-hidden="true" />
                  <input
                    type="search"
                    value={gapFilterQuery}
                    placeholder="筛选缺话漫画或章节…"
                    onChange={(event) => setGapFilterQuery(event.target.value)}
                  />
                </label>
              ) : (
                <span className="muted">
                  对照明细表与本地章节目录，快速找出漏下或空目录章节
                </span>
              )}
              <div className="update-import-quick-btns">
                {filteredGaps.length > 0 && (
                  <>
                    <button
                      type="button"
                      className="secondary-action"
                      disabled={isWorking}
                      onClick={toggleAllFilteredGaps}
                    >
                      {filteredGaps.every((item) =>
                        selectedGapIds.has(item.volumeId),
                      )
                        ? "取消全选"
                        : "全选缺话"}
                    </button>
                    <button
                      type="button"
                      className="primary-action"
                      disabled={isWorking || selectedGapIds.size === 0}
                      onClick={() =>
                        onQueueUpdates({
                          includeLocalGaps: true,
                          selectedVolumeIds: Array.from(selectedGapIds),
                        })
                      }
                    >
                      <HardDriveDownload size={14} aria-hidden="true" />
                      <span>补齐选中缺话 ({selectedGapIds.size})</span>
                    </button>
                  </>
                )}
                <button
                  type="button"
                  className="secondary-action"
                  disabled={isLoading || isWorking}
                  onClick={() => onRefresh(true)}
                >
                  <RefreshCw size={14} aria-hidden="true" />
                  立即检测本地缺话
                </button>
              </div>
            </div>
            {filteredGaps.length === 0 ? (
              <div className="update-empty-state muted">
                <AlertCircle size={18} aria-hidden="true" />
                <span>
                  {localGaps.length === 0
                    ? "未发现本地缺话（可点击右上角「立即检测本地缺话」进行深度核对）。"
                    : "没有匹配的本地缺话章节。"}
                </span>
              </div>
            ) : (
              <>
                <ul className="update-item-list">
                  {filteredGaps.slice(0, gapsVisibleLimit).map((item) => {
                    const checked = selectedGapIds.has(item.volumeId);
                    return (
                      <li key={item.volumeId} className="update-item-row">
                        <label className="update-item-label">
                          <input
                            type="checkbox"
                            checked={checked}
                            onChange={() => toggleGapOne(item)}
                          />
                          <span className="update-source-tag">
                            {item.sourceLabel || formatSourceFromUri(item.uri)}
                          </span>
                          <strong className="update-item-manga">
                            {item.mangaName}
                          </strong>
                          <span className="update-item-chapter">
                            {item.chapterTitle}
                          </span>
                        </label>
                        <span className="update-item-folder muted">
                          {item.location}
                        </span>
                      </li>
                    );
                  })}
                </ul>
                {filteredGaps.length > gapsVisibleLimit && (
                  <div className="list-chunk-footer">
                    <span className="muted">
                      已显示 {gapsVisibleLimit} / {filteredGaps.length} 话本地缺话
                    </span>
                    <div className="list-chunk-actions">
                      <button
                        type="button"
                        className="secondary-action compact-action"
                        onClick={() => setGapsVisibleLimit((prev) => prev + 200)}
                      >
                        加载更多 (+200)
                      </button>
                      <button
                        type="button"
                        className="secondary-action compact-action"
                        onClick={() => setGapsVisibleLimit(filteredGaps.length)}
                      >
                        展开全部 ({filteredGaps.length})
                      </button>
                    </div>
                  </div>
                )}
              </>
            )}
          </div>
        )}

        {activeTab === "import" && (
          <UrlImportPanel
            urlInput={urlInput}
            isWorking={isWorking}
            isParsingUrl={isParsingUrl}
            parsedManga={parsedManga}
            parseError={parseError}
            overviewAvailable={Boolean(overview?.available)}
            saveWebpDirectly={saveWebpDirectly}
            onChangeUrlInput={setUrlInput}
            onParseUrl={onParseUrl}
            onClearParsedManga={onClearParsedManga}
            onToggleWebpOriginal={onToggleWebpOriginal}
            onOpenNetworkDiagnostics={() => {
              setShowNetworkPanel(true);
              void handleProbeConnectivity();
            }}
            onOpenMangaByLocation={onOpenMangaByLocation}
            onImportParsedManga={onImportParsedManga}
            onSwitchToTasksTab={() => setActiveTab("tasks")}
          />
        )}

        {activeTab === "dedup-bind" && (
          <DedupBindPanel
            bookshelfRoot={bookshelfRoot}
            databasePath={databasePath}
            initialSubView={initialDedupBindSubView}
            showToast={showToast ?? (() => undefined)}
            confirm={confirm}
            onSyncLocations={onSyncLocations ?? (async () => undefined)}
            onRefreshOverview={onRefresh}
            onOpenMangaByLocation={onOpenMangaByLocation}
          />
        )}

        <div className="modal-actions update-center-footer">
          <button
            type="button"
            className="secondary-action"
            disabled={isScanningLibrary || isWorking}
            onClick={() => {
              onClose();
              onFullScanLibrary();
            }}
            title="仅在手动整理或重命名大量书架目录时使用"
          >
            全量重扫整个书架
          </button>
          <div className="update-footer-right">
            <button
              type="button"
              className="secondary-action"
              disabled={isLoading || isWorking}
              onClick={() => onRefresh(false)}
            >
              <RefreshCw size={14} aria-hidden="true" />
              {isLoading ? "刷新中…" : "刷新状态"}
            </button>
            <button
              type="button"
              className="primary-action"
              onClick={onClose}
            >
              完成
            </button>
          </div>
        </div>
      </div>
    </div>
  );
}
