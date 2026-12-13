import { useCallback, useEffect, useMemo, useRef, useState } from "react";
import {
  AlertCircle,
  ArrowRight,
  BookOpen,
  CheckCircle2,
  EyeOff,
  FolderOpen,
  GitMerge,
  Layers,
  Link2,
  Play,
  RefreshCw,
  RotateCcw,
  Search,
  Sparkles,
  Square,
  Star,
} from "lucide-react";
import {
  applyMangaBatchBind,
  executeMangaDeduplicate,
  getMangaBatchBindState,
  listenBatchBindProgress,
  openPath,
  scanMangaDuplicates,
  startMangaBatchBindScan,
  stopMangaBatchBindScan,
} from "../lib/api";
import type {
  BatchBindStateReport,
  DeduplicateGroupPlan,
  DuplicateGroup,
  DuplicateMemberInfo,
  DuplicateScanReport,
  RemoteBindCandidate,
  UnlinkedComicBindItem,
} from "../lib/types";

export type DedupBindSubView = "dedup" | "bind";

const IGNORED_DUP_GROUPS_STORAGE_KEY = "manga-library.ignored-dup-groups.v1";

function readIgnoredDupGroupIds(): Set<string> {
  try {
    const raw = window.localStorage.getItem(IGNORED_DUP_GROUPS_STORAGE_KEY);
    if (!raw) {
      return new Set();
    }
    const parsed: unknown = JSON.parse(raw);
    if (!Array.isArray(parsed)) {
      return new Set();
    }
    return new Set(
      parsed.filter((item): item is string => typeof item === "string"),
    );
  } catch {
    return new Set();
  }
}

function writeIgnoredDupGroupIds(ids: Set<string>): void {
  try {
    if (ids.size === 0) {
      window.localStorage.removeItem(IGNORED_DUP_GROUPS_STORAGE_KEY);
    } else {
      window.localStorage.setItem(
        IGNORED_DUP_GROUPS_STORAGE_KEY,
        JSON.stringify([...ids]),
      );
    }
  } catch {
    // Ignore storage write errors in restricted environments
  }
}
type BindFilterMode =
  | "all"
  | "matched"
  | "duplicate"
  | "unscanned"
  | "no_match";

interface DedupBindPanelProps {
  bookshelfRoot: string;
  databasePath: string;
  initialSubView?: DedupBindSubView;
  showToast: (message: string) => void;
  confirm?: (message: string) => Promise<boolean>;
  onSyncLocations: (locations: string[], quiet?: boolean) => Promise<void>;
  onRefreshOverview: (includeLocalGaps?: boolean) => void;
  onOpenMangaByLocation?: (mangaLocation: string, uri?: string) => void;
}

function renderCandidateBadgeTone(sourceKey: string): string {
  if (sourceKey === "cp") {
    return "cp";
  }
  if (sourceKey === "mhg") {
    return "mhg";
  }
  return "other";
}

function formatMemberChapterMeta(member: DuplicateMemberInfo): string {
  const parts: string[] = [];
  parts.push(`正篇 ${member.regularChapterCount} 话`);
  if (member.tankobonCount > 0) {
    parts.push(`单行本 ${member.tankobonCount} 卷`);
  }
  if (member.chapterCount > member.regularChapterCount + member.tankobonCount) {
    parts.push(`共 ${member.chapterCount} 话`);
  }
  if (member.latestChapterTitle) {
    parts.push(`最新：${member.latestChapterTitle}`);
  }
  return parts.join(" · ");
}

function formatCandidateChapterMeta(cand: RemoteBindCandidate): string {
  const parts: string[] = [];
  if (cand.regularChapterCount > 0) {
    parts.push(`正篇 ${cand.regularChapterCount} 话`);
  } else if (cand.totalChapters > 0) {
    parts.push(`共 ${cand.totalChapters} 话`);
  } else if (!cand.latestChapter) {
    parts.push("单站命中 · 绑定时同步章节");
  }
  if (cand.tankobonCount > 0) {
    parts.push(`单行本 ${cand.tankobonCount} 卷`);
  }
  if (cand.latestChapter) {
    parts.push(`最新：${cand.latestChapter}`);
  }
  return parts.join(" · ");
}

export function DedupBindPanel({
  bookshelfRoot,
  databasePath,
  initialSubView = "dedup",
  showToast,
  confirm,
  onSyncLocations,
  onRefreshOverview,
  onOpenMangaByLocation,
}: DedupBindPanelProps) {
  const [subView, setSubView] = useState<DedupBindSubView>(initialSubView);

  // --- Sub-view 1: Cross-Site Deduplication State ---
  const [dupReport, setDupReport] = useState<DuplicateScanReport | null>(null);
  const [isScanningDups, setIsScanningDups] = useState(false);
  const [isExecutingDedup, setIsExecutingDedup] = useState(false);
  const [dedupWarnings, setDedupWarnings] = useState<string[]>([]);
  const [dupSearchQuery, setDupSearchQuery] = useState("");
  const [dupVisibleLimit, setDupVisibleLimit] = useState(40);
  const [selectedGroupIds, setSelectedGroupIds] = useState<Set<string>>(
    new Set(),
  );

  useEffect(() => {
    setDupVisibleLimit(40);
  }, [dupSearchQuery]);
  useEffect(() => {
    setDedupWarnings([]);
  }, [databasePath, bookshelfRoot]);
  const [winnerOverrides, setWinnerOverrides] = useState<
    Record<string, string>
  >({});
  const [ignoredGroupIds, setIgnoredGroupIds] = useState<Set<string>>(() =>
    readIgnoredDupGroupIds(),
  );
  const [mergeMissingChapters, setMergeMissingChapters] = useState(true);
  const [moveLoserFoldersToTrash, setMoveLoserFoldersToTrash] = useState(true);

  // --- Sub-view 2: Batch Remote Search & Bind State ---
  const [bindState, setBindState] = useState<BatchBindStateReport | null>(null);
  const [isLoadingBindState, setIsLoadingBindState] = useState(false);
  const [isApplyingBind, setIsApplyingBind] = useState(false);
  const [bindFilter, setBindFilter] = useState<BindFilterMode>("all");
  const [bindSearchQuery, setBindSearchQuery] = useState("");
  const [bindVisibleLimit, setBindVisibleLimit] = useState(120);
  const [skipDoujinOneshots, setSkipDoujinOneshots] = useState(true);

  useEffect(() => {
    setBindVisibleLimit(120);
  }, [bindFilter, bindSearchQuery]);
  const [queueNewRemoteChapters, setQueueNewRemoteChapters] = useState(false);
  const [selectedBindComicIds, setSelectedBindComicIds] = useState<Set<string>>(
    new Set(),
  );
  const [targetUriOverrides, setTargetUriOverrides] = useState<
    Record<string, string>
  >({});

  const loadDuplicateReport = useCallback(async () => {
    if (!bookshelfRoot || !databasePath) {
      return;
    }
    setIsScanningDups(true);
    try {
      const report = await scanMangaDuplicates({
        bookshelfRoot,
        databasePath,
      });
      const ignored = readIgnoredDupGroupIds();
      setIgnoredGroupIds(ignored);
      setDupReport(report);
      setSelectedGroupIds(
        new Set(
          report.groups
            .filter((g) => !ignored.has(g.groupId))
            .map((g) => g.groupId),
        ),
      );
      setWinnerOverrides({});
    } catch (cause) {
      showToast(cause instanceof Error ? cause.message : String(cause));
    } finally {
      setIsScanningDups(false);
    }
  }, [bookshelfRoot, databasePath, showToast]);

  const seenMatchedBindIdsRef = useRef<Set<string>>(new Set());
  const bindPollInFlightRef = useRef(false);

  const loadBindState = useCallback(
    async (autoSelectMatched = false) => {
      if (!databasePath) {
        return;
      }
      if (!autoSelectMatched && bindPollInFlightRef.current) {
        return;
      }
      bindPollInFlightRef.current = true;
      setIsLoadingBindState(true);
      try {
        const next = await getMangaBatchBindState({ databasePath });
        setBindState(next);
        if (autoSelectMatched) {
          const readyIds = new Set<string>();
          for (const item of next.items) {
            if (item.scanState === "matched" && item.recommendedUri) {
              readyIds.add(item.comicId);
            }
          }
          seenMatchedBindIdsRef.current = new Set(readyIds);
          setSelectedBindComicIds(readyIds);
        } else {
          setSelectedBindComicIds((prev) => {
            const validMatched = new Set<string>();
            for (const item of next.items) {
              if (item.scanState === "matched" && item.recommendedUri) {
                validMatched.add(item.comicId);
              }
            }
            const nextSet = new Set<string>();
            for (const id of prev) {
              if (validMatched.has(id)) {
                nextSet.add(id);
              }
            }
            // Auto-check only newly discovered matches (preserving user manual deselections)
            for (const id of validMatched) {
              if (!seenMatchedBindIdsRef.current.has(id)) {
                seenMatchedBindIdsRef.current.add(id);
                nextSet.add(id);
              }
            }
            return nextSet;
          });
        }
      } catch (cause) {
        showToast(cause instanceof Error ? cause.message : String(cause));
      } finally {
        bindPollInFlightRef.current = false;
        setIsLoadingBindState(false);
      }
    },
    [databasePath, showToast],
  );

  useEffect(() => {
    void loadDuplicateReport();
    void loadBindState(true);
  }, [loadDuplicateReport, loadBindState]);

  const isBatchScanRunning = Boolean(bindState?.progress.running);

  useEffect(() => {
    let cancelled = false;
    let unlisten: (() => void) | undefined;
    let lastMatchedCount = -1;
    void listenBatchBindProgress((prog) => {
      if (cancelled) {
        return;
      }
      setBindState((prev) => (prev ? { ...prev, progress: prog } : prev));
      if (!prog.running || prog.matchedCount !== lastMatchedCount) {
        lastMatchedCount = prog.matchedCount;
        void loadBindState(false);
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
  }, [loadBindState]);

  useEffect(() => {
    if (!isBatchScanRunning) {
      return;
    }
    const timer = window.setInterval(() => {
      void loadBindState(false);
    }, 2800);
    return () => window.clearInterval(timer);
  }, [isBatchScanRunning, loadBindState]);

  // --- Active (Non-Ignored) & Filtered Duplicate Groups ---
  const activeDupGroups = useMemo(() => {
    const groups = dupReport?.groups ?? [];
    return groups.filter((g) => !ignoredGroupIds.has(g.groupId));
  }, [dupReport, ignoredGroupIds]);

  const ignoredVisibleCount = useMemo(() => {
    const groups = dupReport?.groups ?? [];
    return groups.filter((g) => ignoredGroupIds.has(g.groupId)).length;
  }, [dupReport, ignoredGroupIds]);

  const filteredDupGroups = useMemo(() => {
    const q = dupSearchQuery.trim().toLowerCase();
    if (!q) {
      return activeDupGroups;
    }
    return activeDupGroups.filter(
      (g) =>
        g.canonicalTitle.toLowerCase().includes(q) ||
        g.matchReason.toLowerCase().includes(q) ||
        g.members.some(
          (m) =>
            m.name.toLowerCase().includes(q) ||
            m.location.toLowerCase().includes(q) ||
            m.authors.some((a) => a.toLowerCase().includes(q)),
        ),
    );
  }, [activeDupGroups, dupSearchQuery]);

  // --- Filtered Unlinked Bind Items ---
  const filteredBindItems = useMemo(() => {
    const items = bindState?.items ?? [];
    const q = bindSearchQuery.trim().toLowerCase();
    return items.filter((item) => {
      if (bindFilter === "matched" && item.scanState !== "matched") {
        return false;
      }
      if (
        bindFilter === "duplicate" &&
        item.scanState !== "duplicate_of_tracked"
      ) {
        return false;
      }
      if (bindFilter === "unscanned" && item.scanState !== "unscanned") {
        return false;
      }
      if (
        bindFilter === "no_match" &&
        item.scanState !== "no_match" &&
        item.scanState !== "error"
      ) {
        return false;
      }
      if (!q) {
        return true;
      }
      return (
        item.name.toLowerCase().includes(q) ||
        item.location.toLowerCase().includes(q) ||
        (item.cpCandidate?.name.toLowerCase().includes(q) ?? false) ||
        (item.mhgCandidate?.name.toLowerCase().includes(q) ?? false)
      );
    });
  }, [bindState, bindFilter, bindSearchQuery]);

  function effectiveWinnerId(group: DuplicateGroup): string {
    const preferred =
      winnerOverrides[group.groupId] || group.recommendedWinnerId;
    const preferredMember = group.members.find(
      (m) => m.comicId === preferred,
    );
    if (preferredMember?.onDisk) {
      return preferredMember.comicId;
    }
    return group.members.find((m) => m.onDisk)?.comicId ?? preferred;
  }

  function ignoreDupGroup(groupId: string, title: string) {
    setIgnoredGroupIds((prev) => {
      const next = new Set(prev);
      next.add(groupId);
      writeIgnoredDupGroupIds(next);
      return next;
    });
    setSelectedGroupIds((prev) => {
      const next = new Set(prev);
      next.delete(groupId);
      return next;
    });
    showToast(`已忽略《${title}》（标记为非同书，可随时在工具栏恢复）`);
  }

  function restoreAllIgnoredDupGroups() {
    const empty = new Set<string>();
    writeIgnoredDupGroupIds(empty);
    setIgnoredGroupIds(empty);
    if (dupReport) {
      setSelectedGroupIds(new Set(dupReport.groups.map((g) => g.groupId)));
    }
    showToast("已恢复所有被忽略的疑似重复组");
  }

  function effectiveBindUri(item: UnlinkedComicBindItem): string | null {
    return (
      targetUriOverrides[item.comicId] ??
      item.recommendedUri ??
      item.cpCandidate?.uri ??
      item.mhgCandidate?.uri ??
      null
    );
  }

  function toggleDupGroup(groupId: string) {
    setSelectedGroupIds((current) => {
      const next = new Set(current);
      if (next.has(groupId)) {
        next.delete(groupId);
      } else {
        next.add(groupId);
      }
      return next;
    });
  }

  function toggleAllFilteredDupGroups() {
    const allChecked =
      filteredDupGroups.length > 0 &&
      filteredDupGroups.every((g) => selectedGroupIds.has(g.groupId));
    setSelectedGroupIds((current) => {
      const next = new Set(current);
      for (const g of filteredDupGroups) {
        if (allChecked) {
          next.delete(g.groupId);
        } else {
          next.add(g.groupId);
        }
      }
      return next;
    });
  }

  async function handleExecuteDeduplicate() {
    if (!dupReport || isExecutingDedup) {
      return;
    }
    const plans: DeduplicateGroupPlan[] = [];
    for (const group of activeDupGroups) {
      if (!selectedGroupIds.has(group.groupId)) {
        continue;
      }
      const winnerId = effectiveWinnerId(group);
      const winnerMember = group.members.find((m) => m.comicId === winnerId);
      if (!winnerMember || !winnerMember.onDisk) {
        continue;
      }
      const loserIds = group.members
        .filter((m) => m.comicId !== winnerId)
        .map((m) => m.comicId);
      if (loserIds.length === 0) {
        continue;
      }
      const preferredRemoteUri =
        winnerMember.sourceUri ??
        group.recommendedRemoteUri ??
        group.members.find((m) => m.sourceUri)?.sourceUri ??
        null;
      plans.push({
        groupId: group.groupId,
        winnerComicId: winnerId,
        loserComicIds: loserIds,
        preferredRemoteUri,
      });
    }

    if (plans.length === 0) {
      showToast("请至少勾选一组拥有本地目录的主本进行去重合并");
      return;
    }

    if (confirm) {
      const ok = await confirm(
        `确认对已选的 ${plans.length} 组同书重复漫画执行一键择优去重吗？\n\n` +
          `• 按所选主本合并收藏、标签、书单、书签、阅读历史与进度。章节无法准确匹配时会停止整批去重。\n` +
          `${mergeMissingChapters ? "• 将副本独有的正篇复制到主本目录，需预留磁盘空间。\n" : ""}` +
          `${
            moveLoserFoldersToTrash
              ? "• 合并成功后将副本原目录移入所在书架的 .manga-library\\dedup-trash，恢复时需手动移回。"
              : "• 副本原目录将保留在原处。"
          }`,
      );
      if (!ok) {
        return;
      }
    }

    setIsExecutingDedup(true);
    setDedupWarnings([]);
    try {
      const res = await executeMangaDeduplicate({
        bookshelfRoot,
        databasePath,
        request: {
          plans,
          moveLoserFoldersToTrash,
          mergeMissingChapters,
        },
      });
      const warnings = res.trashMoveErrors ?? [];
      setDedupWarnings(warnings);
      try {
        await onSyncLocations(res.affectedLocations, true);
      } catch (cause) {
        const reason = cause instanceof Error ? cause.message : String(cause);
        setDedupWarnings([...warnings, `去重已提交，但书架同步失败，请重新扫描。${reason}`]);
        showToast("去重已提交，书架同步失败，请查看详情");
        return;
      }
      onRefreshOverview(false);
      await loadDuplicateReport();
      await loadBindState(false);
      const rescueNote =
        res.rescuedChapters > 0 ? `，抢救独有章节 ${res.rescuedChapters} 话` : "";
      const reboundNote =
        res.reboundWinners > 0 ? `，重绑追更源 ${res.reboundWinners} 条` : "";
      showToast(
        warnings.length
          ? `已合并 ${res.groupsProcessed} 组，${warnings.length} 项回收异常，请查看详情`
          : `已完成 ${res.groupsProcessed} 组同书去重（移除冗余书目 ${res.removedLibraryComics} 部、冗余追更 ${res.removedMangaconEntries} 条${reboundNote}${rescueNote}）`,
      );
    } catch (cause) {
      const message = cause instanceof Error ? cause.message : String(cause);
      setDedupWarnings([message]);
      showToast(message);
    } finally {
      setIsExecutingDedup(false);
    }
  }

  async function handleStartBindScan(onlyUnscanned: boolean) {
    try {
      const prog = await startMangaBatchBindScan({
        databasePath,
        onlyUnscanned,
        skipDoujinOneshots,
      });
      setBindState((prev) => (prev ? { ...prev, progress: prog } : prev));
      showToast(
        prog.totalCount > 0
          ? `已启动双站智能搜源（共 ${prog.totalCount} 部待检索，自动对比拷贝漫画与漫画柜话数与画质）`
          : "当前没有需要检索的未关联漫画",
      );
      await loadBindState(false);
    } catch (cause) {
      showToast(cause instanceof Error ? cause.message : String(cause));
    }
  }

  async function handleStopBindScan() {
    try {
      await stopMangaBatchBindScan();
      showToast("正在停止后台搜源，已匹配的缓存结果会自动保留");
      await loadBindState(false);
    } catch (cause) {
      showToast(cause instanceof Error ? cause.message : String(cause));
    }
  }

  function toggleBindItem(comicId: string) {
    setSelectedBindComicIds((current) => {
      const next = new Set(current);
      if (next.has(comicId)) {
        next.delete(comicId);
      } else {
        next.add(comicId);
      }
      return next;
    });
  }

  function toggleAllFilteredBindItems() {
    const selectable = filteredBindItems.filter(
      (item) =>
        item.scanState === "matched" && Boolean(effectiveBindUri(item)),
    );
    const allChecked =
      selectable.length > 0 &&
      selectable.every((item) => selectedBindComicIds.has(item.comicId));
    setSelectedBindComicIds((current) => {
      const next = new Set(current);
      for (const item of selectable) {
        if (allChecked) {
          next.delete(item.comicId);
        } else {
          next.add(item.comicId);
        }
      }
      return next;
    });
  }

  async function handleApplyBatchBind() {
    if (!bindState || isApplyingBind) {
      return;
    }
    const selections = [];
    for (const item of bindState.items) {
      if (!selectedBindComicIds.has(item.comicId)) {
        continue;
      }
      if (item.scanState !== "matched") {
        continue;
      }
      const uri = effectiveBindUri(item);
      if (!uri) {
        continue;
      }
      selections.push({
        comicId: item.comicId,
        location: item.location,
        targetUri: uri,
      });
    }

    if (selections.length === 0) {
      showToast("请先勾选已匹配到数据源的漫画");
      return;
    }

    setIsApplyingBind(true);
    try {
      const res = await applyMangaBatchBind({
        bookshelfRoot,
        databasePath,
        request: {
          selections,
          queueNewRemoteChapters,
        },
      });
      await onSyncLocations(res.affectedLocations, true);
      onRefreshOverview(false);
      await loadBindState(true);
      await loadDuplicateReport();
      const queueSuffix =
        res.queuedTasks > 0
          ? `，并自动入队下载 ${res.queuedTasks} 话新章节`
          : res.newRemoteChaptersMarked > 0
            ? `，发现 ${res.newRemoteChaptersMarked} 话远端更新已记入「待更章节」`
            : "";
      showToast(
        `成功绑定 ${res.boundCount} 部漫画追更源（复用原本地目录，0 重复下载${queueSuffix}）`,
      );
    } catch (cause) {
      showToast(cause instanceof Error ? cause.message : String(cause));
    } finally {
      setIsApplyingBind(false);
    }
  }

  const dupGroupCount = activeDupGroups.length;
  const bindReadyCount = bindState?.matchedReadyCount ?? 0;
  const bindProgress = bindState?.progress;
  const bindProgressPct =
    bindProgress && bindProgress.totalCount > 0
      ? Math.min(
          100,
          Math.round((bindProgress.scannedCount / bindProgress.totalCount) * 100),
        )
      : 0;

  return (
    <div className="update-tab-panel dedup-bind-panel">
      {/* Top Sub-View Switcher */}
      <div className="dedup-bind-mode-bar">
        <div className="segmented" role="tablist" aria-label="整理与绑源模式">
          <button
            type="button"
            role="tab"
            aria-selected={subView === "dedup"}
            className={
              subView === "dedup" ? "segmented-item active" : "segmented-item"
            }
            onClick={() => setSubView("dedup")}
          >
            <GitMerge size={14} aria-hidden="true" />
            <span>跨源同书一键去重 ({dupGroupCount})</span>
          </button>
          <button
            type="button"
            role="tab"
            aria-selected={subView === "bind"}
            className={
              subView === "bind" ? "segmented-item active" : "segmented-item"
            }
            onClick={() => setSubView("bind")}
          >
            <Sparkles size={14} aria-hidden="true" />
            <span>
              未关联漫画批量绑源 ({bindState?.totalUnlinked ?? 0} 未绑 ·{" "}
              {bindReadyCount} 可绑)
            </span>
          </button>
        </div>

        <span className="dedup-bind-rule-hint muted">
          择优准则：正篇最新话数与总话数优先 → 本地采样分辨率 / 拷贝 1500px 无水印原图与单行本兼顾
        </span>
      </div>

      {/* =================================================================== */}
      {/* SUB-VIEW 1: ONE-CLICK CROSS-SITE DEDUPLICATION                      */}
      {/* =================================================================== */}
      {subView === "dedup" && (
        <div className="dedup-subview">
          {dedupWarnings.length > 0 && (
            <div role="alert" className="bind-site-warning">
              <AlertCircle size={15} aria-hidden="true" />
              <div style={{ maxHeight: 100, overflowY: "auto", overflowWrap: "anywhere" }}>
                {dedupWarnings.map((warning, index) => (
                  <div key={index}>{warning}</div>
                ))}
              </div>
            </div>
          )}
          <div className="dedup-options-bar">
            <div className="dedup-options-checks">
              <label className="update-checkbox">
                <input
                  type="checkbox"
                  checked={mergeMissingChapters}
                  disabled={isExecutingDedup}
                  onChange={(e) => setMergeMissingChapters(e.target.checked)}
                />
                <span>自动抢救被清理目录中独有的正篇章节到保留主本</span>
              </label>
              <label className="update-checkbox">
                <input
                  type="checkbox"
                  checked={moveLoserFoldersToTrash}
                  disabled={isExecutingDedup}
                  onChange={(e) => setMoveLoserFoldersToTrash(e.target.checked)}
                />
                <span>
                  将冗余本地目录移入安全回收站（.manga-library\dedup-trash）
                </span>
              </label>
            </div>
            {dupReport && dupReport.trashedFolderCount > 0 && (
              <button
                type="button"
                className="secondary-action compact-action"
                onClick={() => {
                  void openPath(dupReport.trashDirPath).catch((cause) => {
                    showToast(
                      cause instanceof Error ? cause.message : String(cause),
                    );
                  });
                }}
                title={dupReport.trashDirPath}
              >
                <FolderOpen size={13} aria-hidden="true" />
                <span>去重回收站 ({dupReport.trashedFolderCount})</span>
              </button>
            )}
          </div>

          <div className="update-list-toolbar">
            <label className="search-field compact">
              <Search size={14} aria-hidden="true" />
              <input
                type="search"
                value={dupSearchQuery}
                placeholder="筛选同书重复组（支持繁简标题、译名、作者、目录名）…"
                onChange={(e) => setDupSearchQuery(e.target.value)}
              />
            </label>
            <div className="update-import-quick-btns">
              {ignoredVisibleCount > 0 && (
                <button
                  type="button"
                  className="secondary-action"
                  disabled={isExecutingDedup}
                  onClick={restoreAllIgnoredDupGroups}
                >
                  <RotateCcw size={13} aria-hidden="true" />
                  <span>恢复已忽略 ({ignoredVisibleCount})</span>
                </button>
              )}
              <button
                type="button"
                className="secondary-action"
                disabled={isScanningDups || isExecutingDedup}
                onClick={() => void loadDuplicateReport()}
              >
                <RefreshCw
                  size={13}
                  className={isScanningDups ? "spin-icon" : ""}
                  aria-hidden="true"
                />
                <span>{isScanningDups ? "扫描中…" : "重新检测"}</span>
              </button>
              <button
                type="button"
                className="secondary-action"
                disabled={filteredDupGroups.length === 0 || isExecutingDedup}
                onClick={toggleAllFilteredDupGroups}
              >
                {filteredDupGroups.length > 0 &&
                filteredDupGroups.every((g) => selectedGroupIds.has(g.groupId))
                  ? "取消全选"
                  : "全选当前"}
              </button>
              <button
                type="button"
                className="primary-action"
                disabled={
                  isExecutingDedup ||
                  isScanningDups ||
                  selectedGroupIds.size === 0
                }
                onClick={() => void handleExecuteDeduplicate()}
              >
                <GitMerge size={14} aria-hidden="true" />
                <span>
                  {isExecutingDedup
                    ? "正在择优合并…"
                    : `一键择优去重（已选 ${selectedGroupIds.size} 组）`}
                </span>
              </button>
            </div>
          </div>

          {isScanningDups && !dupReport ? (
            <div className="update-empty-state muted">
              <RefreshCw size={18} className="spin-icon" aria-hidden="true" />
              <span>正在深度比对繁简异体标题、跨站译名与本地采样分辨率…</span>
            </div>
          ) : filteredDupGroups.length === 0 ? (
            <div className="update-empty-state muted">
              <CheckCircle2 size={18} aria-hidden="true" />
              <span>
                {dupGroupCount === 0
                  ? "太棒了！当前书架与追更库未发现跨源重复或繁简重名漫画。"
                  : "没有匹配的重复漫画组。"}
              </span>
            </div>
          ) : (
            <div className="dedup-group-list">
              {(filteredDupGroups.length > dupVisibleLimit
                ? filteredDupGroups.slice(0, dupVisibleLimit)
                : filteredDupGroups
              ).map((group) => {
                const groupChecked = selectedGroupIds.has(group.groupId);
                const chosenWinnerId = effectiveWinnerId(group);
                return (
                  <div
                    key={group.groupId}
                    className={
                      groupChecked
                        ? "dedup-group-card selected"
                        : "dedup-group-card"
                    }
                  >
                    <div className="dedup-group-head">
                      <label className="dedup-group-title-label">
                        <input
                          type="checkbox"
                          checked={groupChecked}
                          disabled={isExecutingDedup}
                          onChange={() => toggleDupGroup(group.groupId)}
                        />
                        <strong className="dedup-group-title">
                          {group.canonicalTitle}
                        </strong>
                        <span className="update-source-tag">
                          {group.matchReason} ·{" "}
                          {Math.round(group.confidence * 100)}%
                        </span>
                      </label>
                      <div className="dedup-group-head-right">
                        <span className="dedup-winner-reason">
                          推荐依据：{group.winnerReason}
                        </span>
                        <button
                          type="button"
                          className="secondary-action compact-action"
                          disabled={isExecutingDedup}
                          onClick={() =>
                            ignoreDupGroup(group.groupId, group.canonicalTitle)
                          }
                          title="如果这两部其实是外传/续作或不同漫画，点击忽略此组（不改动任何文件）"
                        >
                          <EyeOff size={12} aria-hidden="true" />
                          <span>忽略此组（非同书）</span>
                        </button>
                      </div>
                    </div>

                    <div className="dedup-members-grid">
                      {group.members.map((member) => {
                        const isWinner = member.comicId === chosenWinnerId;
                        const canSelectAsWinner = member.onDisk;
                        return (
                          <div
                            key={member.comicId}
                            className={[
                              "dedup-member-card",
                              isWinner ? "is-winner" : "is-loser",
                              !member.onDisk ? "is-ghost" : "",
                            ]
                              .filter(Boolean)
                              .join(" ")}
                            onClick={() => {
                              if (canSelectAsWinner && !isExecutingDedup) {
                                setWinnerOverrides((prev) => ({
                                  ...prev,
                                  [group.groupId]: member.comicId,
                                }));
                              }
                            }}
                          >
                            <div className="dedup-member-top">
                              <div className="dedup-member-badges">
                                <input
                                  type="radio"
                                  name={`winner-${group.groupId}`}
                                  checked={isWinner}
                                  disabled={!canSelectAsWinner || isExecutingDedup}
                                  onChange={() => {
                                    if (canSelectAsWinner) {
                                      setWinnerOverrides((prev) => ({
                                        ...prev,
                                        [group.groupId]: member.comicId,
                                      }));
                                    }
                                  }}
                                  aria-label={`保留《${member.name}》为主本`}
                                />
                                <span
                                  className={
                                    isWinner
                                      ? "update-task-badge done"
                                      : "update-task-badge"
                                  }
                                >
                                  {isWinner ? "保留主本" : "待合并清理"}
                                </span>
                                <span
                                  className={`dedup-site-pill ${
                                    member.sourceUri?.startsWith("cp:")
                                      ? "cp"
                                      : member.sourceUri?.startsWith("mhg:")
                                        ? "mhg"
                                        : "local"
                                  }`}
                                >
                                  {member.sourceLabel}
                                </span>
                                {member.trackedInMangacon && (
                                  <span className="update-source-tag">
                                    已追更
                                  </span>
                                )}
                                {member.favorited && (
                                  <span className="dedup-fav-tag">
                                    <Star size={11} aria-hidden="true" />
                                    收藏
                                  </span>
                                )}
                              </div>

                              {member.onDisk && onOpenMangaByLocation && (
                                <button
                                  type="button"
                                  className="secondary-action compact-action"
                                  onClick={(e) => {
                                    e.stopPropagation();
                                    onOpenMangaByLocation(
                                      member.location,
                                      member.sourceUri ?? undefined,
                                    );
                                  }}
                                >
                                  <BookOpen size={12} aria-hidden="true" />
                                  <span>查看</span>
                                </button>
                              )}
                            </div>

                            <div className="dedup-member-name-row">
                              <strong>{member.name}</strong>
                              {member.authors.length > 0 && (
                                <span className="muted">
                                  {member.authors.join(" / ")}
                                </span>
                              )}
                            </div>

                            <div className="dedup-member-metrics">
                              <span>{formatMemberChapterMeta(member)}</span>
                              <span className="muted">
                                画质：{member.qualityLabel} · 目录：
                                {member.location}
                              </span>
                            </div>
                          </div>
                        );
                      })}
                    </div>
                  </div>
                );
              })}
              {filteredDupGroups.length > dupVisibleLimit && (
                <div className="list-chunk-footer">
                  <span className="muted">
                    已显示 {Math.min(dupVisibleLimit, filteredDupGroups.length)} /{" "}
                    {filteredDupGroups.length} 组重复漫画
                  </span>
                  <div className="list-chunk-actions">
                    <button
                      type="button"
                      className="secondary-action compact-action"
                      onClick={() => setDupVisibleLimit((prev) => prev + 40)}
                    >
                      加载更多 (+40 组)
                    </button>
                    <button
                      type="button"
                      className="secondary-action compact-action"
                      onClick={() => setDupVisibleLimit(filteredDupGroups.length)}
                    >
                      展开全部 ({filteredDupGroups.length} 组)
                    </button>
                  </div>
                </div>
              )}
            </div>
          )}
        </div>
      )}

      {/* =================================================================== */}
      {/* SUB-VIEW 2: BATCH REMOTE SEARCH & TRACKING BIND                     */}
      {/* =================================================================== */}
      {subView === "bind" && (
        <div className="bind-subview">
          {/* Control & Progress Banner */}
          <div className="bind-engine-banner">
            <div className="bind-engine-controls">
              {isBatchScanRunning ? (
                <button
                  type="button"
                  className="secondary-action"
                  onClick={() => void handleStopBindScan()}
                >
                  <Square size={13} aria-hidden="true" />
                  <span>暂停搜源（已缓存进度不丢失）</span>
                </button>
              ) : (
                <>
                  <button
                    type="button"
                    className="primary-action"
                    disabled={isApplyingBind || isLoadingBindState}
                    onClick={() => void handleStartBindScan(true)}
                  >
                    <Play size={14} aria-hidden="true" />
                    <span>
                      {bindState && bindState.unscannedCount > 0
                        ? `启动双站智能搜源匹配（待检 ${bindState.unscannedCount} 部）`
                        : (bindState?.partialCount ?? 0) > 0
                          ? `补齐双站比对（${bindState?.partialCount} 部单站命中）`
                          : "启动双站智能搜源匹配"}
                    </span>
                  </button>
                  {bindState && bindState.noMatchCount > 0 && (
                    <button
                      type="button"
                      className="secondary-action"
                      disabled={isApplyingBind}
                      onClick={() => void handleStartBindScan(false)}
                      title="对所有未绑定漫画（含之前未命中的条目）重新执行双站搜索"
                    >
                      <RefreshCw size={13} aria-hidden="true" />
                      <span>全量重扫未绑项</span>
                    </button>
                  )}
                </>
              )}

              <label className="update-checkbox">
                <input
                  type="checkbox"
                  checked={skipDoujinOneshots}
                  disabled={isBatchScanRunning}
                  onChange={(e) => setSkipDoujinOneshots(e.target.checked)}
                />
                <span>跳过单话同人/短篇 ([社团] / COMIC)</span>
              </label>

              <label className="update-checkbox">
                <input
                  type="checkbox"
                  checked={queueNewRemoteChapters}
                  disabled={isApplyingBind}
                  onChange={(e) => setQueueNewRemoteChapters(e.target.checked)}
                />
                <span>绑定同时自动下载远端更新话数（否则记入待更章节）</span>
              </label>
            </div>

            {bindProgress?.siteWarning && (
              <div className="bind-site-warning" role="status">
                <AlertCircle size={14} aria-hidden="true" />
                <span>{bindProgress.siteWarning}</span>
              </div>
            )}

            {bindProgress &&
              (bindProgress.running || bindProgress.totalCount > 0) && (
                <div className="bind-progress-strip">
                  <div className="bind-progress-text">
                    <span>
                      {bindProgress.running
                        ? `正在双站并发检索 (${bindProgress.scannedCount}/${bindProgress.totalCount}) · 已匹配 ${bindProgress.matchedCount} 部 · 当前：《${bindProgress.currentComicName}》`
                        : `最近一次搜源完成：已检索 ${bindProgress.scannedCount}/${bindProgress.totalCount} 部 · 命中 ${bindProgress.matchedCount} 部`}
                    </span>
                    <strong>{bindProgressPct}%</strong>
                  </div>
                  <div className="sidebar-task-bar">
                    <div
                      className="sidebar-task-bar-fill"
                      style={{ width: `${bindProgressPct}%` }}
                    />
                  </div>
                </div>
              )}
          </div>

          {/* Filter Pills + Search + Apply CTA */}
          <div className="update-list-toolbar bind-toolbar">
            <div className="segmented">
              <button
                type="button"
                className={
                  bindFilter === "all"
                    ? "segmented-item active"
                    : "segmented-item"
                }
                onClick={() => setBindFilter("all")}
              >
                全部 ({bindState?.totalUnlinked ?? 0})
              </button>
              <button
                type="button"
                className={
                  bindFilter === "matched"
                    ? "segmented-item active"
                    : "segmented-item"
                }
                onClick={() => setBindFilter("matched")}
              >
                可绑定 ({bindReadyCount})
              </button>
              <button
                type="button"
                className={
                  bindFilter === "duplicate"
                    ? "segmented-item active"
                    : "segmented-item"
                }
                onClick={() => setBindFilter("duplicate")}
              >
                与已追更同书 ({bindState?.duplicateOfTrackedCount ?? 0})
              </button>
              <button
                type="button"
                className={
                  bindFilter === "unscanned"
                    ? "segmented-item active"
                    : "segmented-item"
                }
                onClick={() => setBindFilter("unscanned")}
              >
                待搜源 ({bindState?.unscannedCount ?? 0})
              </button>
              <button
                type="button"
                className={
                  bindFilter === "no_match"
                    ? "segmented-item active"
                    : "segmented-item"
                }
                onClick={() => setBindFilter("no_match")}
              >
                未收录 ({bindState?.noMatchCount ?? 0})
              </button>
            </div>

            <label className="search-field compact">
              <Search size={14} aria-hidden="true" />
              <input
                type="search"
                value={bindSearchQuery}
                placeholder="搜索未关联漫画或候选译名…"
                onChange={(e) => setBindSearchQuery(e.target.value)}
              />
            </label>

            <div className="update-import-quick-btns">
              <button
                type="button"
                className="secondary-action"
                disabled={isApplyingBind}
                onClick={toggleAllFilteredBindItems}
              >
                全选/取消可绑
              </button>
              <button
                type="button"
                className="primary-action"
                disabled={isApplyingBind || selectedBindComicIds.size === 0}
                onClick={() => void handleApplyBatchBind()}
              >
                <Link2 size={14} aria-hidden="true" />
                <span>
                  {isApplyingBind
                    ? "正在写入追更库…"
                    : `一键绑定已选追更源（${selectedBindComicIds.size} 部）`}
                </span>
              </button>
            </div>
          </div>

          {filteredBindItems.length === 0 ? (
            <div className="update-empty-state muted">
              <Layers size={18} aria-hidden="true" />
              <span>
                {bindState?.totalUnlinked === 0
                  ? "本地书架中所有漫画均已关联追更源！"
                  : "当前筛选条件下暂无条目（可点击上方「启动双站智能搜源匹配」检索拷贝漫画与漫画柜）。"}
              </span>
            </div>
          ) : (
            <>
            <ul className="bind-item-list">
              {filteredBindItems.slice(0, bindVisibleLimit).map((item) => {
                const chosenUri = effectiveBindUri(item);
                const isMatched =
                  item.scanState === "matched" && Boolean(chosenUri);
                const checked =
                  isMatched && selectedBindComicIds.has(item.comicId);
                const candidates = [
                  item.cpCandidate,
                  item.mhgCandidate,
                ].filter((c): c is RemoteBindCandidate => Boolean(c));

                return (
                  <li
                    key={item.comicId}
                    className={
                      checked ? "bind-item-card selected" : "bind-item-card"
                    }
                  >
                    <div className="bind-item-header">
                      <label className="bind-item-title-label">
                        <input
                          type="checkbox"
                          checked={checked}
                          disabled={!isMatched || isApplyingBind}
                          onChange={() => toggleBindItem(item.comicId)}
                        />
                        <strong>{item.name}</strong>
                        <span className="muted">
                          本地 {item.localChapterCount} 话
                          {item.latestLocalChapter
                            ? ` · 最新：${item.latestLocalChapter}`
                            : ""}
                        </span>
                        {item.isLikelyDoujinOrOneshot && (
                          <span className="update-source-tag">单话/短篇</span>
                        )}
                      </label>

                      <div className="bind-item-state-right">
                        {item.scanState === "matched" && item.partialSites && (
                          <span
                            className="update-source-tag"
                            title="另一站点连接超时未参与本次比价，可直接绑定或待网络恢复后补齐双站比对"
                          >
                            单站先命中
                          </span>
                        )}
                        {item.scanState === "matched" && (
                          <span className="update-task-badge done">
                            已择优匹配
                          </span>
                        )}
                        {item.scanState === "duplicate_of_tracked" && (
                          <button
                            type="button"
                            className="secondary-action compact-action"
                            onClick={() => {
                              setSubView("dedup");
                              setDupSearchQuery(
                                item.duplicateTrackedName || item.name,
                              );
                            }}
                          >
                            <span>去重合并</span>
                            <ArrowRight size={12} aria-hidden="true" />
                          </button>
                        )}
                        {item.scanState === "unscanned" && (
                          <span className="update-task-badge">待搜源</span>
                        )}
                        {item.scanState === "error" && (
                          <span className="update-source-tag">
                            站点超时待重试
                          </span>
                        )}
                        {item.scanState === "no_match" && (
                          <span className="update-source-tag">双站未命中</span>
                        )}
                      </div>
                    </div>

                    {candidates.length > 0 && (
                      <div className="bind-candidates-row">
                        {candidates.map((cand) => {
                          const isSelectedUri = chosenUri === cand.uri;
                          return (
                            <button
                              key={cand.uri}
                              type="button"
                              disabled={
                                item.scanState !== "matched" || isApplyingBind
                              }
                              className={[
                                "bind-candidate-pill",
                                isSelectedUri ? "active" : "",
                              ]
                                .filter(Boolean)
                                .join(" ")}
                              onClick={() => {
                                setTargetUriOverrides((prev) => ({
                                  ...prev,
                                  [item.comicId]: cand.uri,
                                }));
                                if (!selectedBindComicIds.has(item.comicId)) {
                                  setSelectedBindComicIds((prev) => {
                                    const next = new Set(prev);
                                    next.add(item.comicId);
                                    return next;
                                  });
                                }
                              }}
                            >
                              <span
                                className={`dedup-site-pill ${renderCandidateBadgeTone(
                                  cand.sourceKey,
                                )}`}
                              >
                                {cand.sourceLabel}
                              </span>
                              <span className="bind-cand-title">
                                《{cand.name}》
                              </span>
                              <span className="bind-cand-meta">
                                {formatCandidateChapterMeta(cand)}
                              </span>
                              <span className="bind-cand-quality muted">
                                {cand.qualityTierNote}
                              </span>
                              {isSelectedUri && (
                                <span className="bind-cand-picked">当前选用</span>
                              )}
                            </button>
                          );
                        })}
                      </div>
                    )}

                    {item.selectionReason && (
                      <div className="bind-item-reason muted">
                        {item.scanState === "duplicate_of_tracked" && (
                          <AlertCircle size={12} aria-hidden="true" />
                        )}
                        <span>{item.selectionReason}</span>
                      </div>
                    )}
                  </li>
                );
              })}
            </ul>
            {filteredBindItems.length > bindVisibleLimit && (
              <div className="list-chunk-footer" data-testid="bind-load-more-bar">
                <span className="muted">
                  已显示 {Math.min(bindVisibleLimit, filteredBindItems.length)} /{" "}
                  {filteredBindItems.length} 部未绑定漫画
                </span>
                <div className="list-chunk-actions">
                  <button
                    type="button"
                    className="secondary-action compact-action"
                    onClick={() => setBindVisibleLimit((prev) => prev + 120)}
                  >
                    加载更多 (+120)
                  </button>
                  <button
                    type="button"
                    className="secondary-action compact-action"
                    onClick={() => setBindVisibleLimit(filteredBindItems.length)}
                  >
                    展开全部 ({filteredBindItems.length})
                  </button>
                </div>
              </div>
            )}
            </>
          )}
        </div>
      )}
    </div>
  );
}
