import { memo, useEffect, useRef, useState } from "react";
import {
  checkLocalInstallerUpdates,
  clearLibraryCache,
  compactLibraryDatabase,
  configureLanServer,
  databaseStorageStats,
  exportLibraryBackup,
  getAppVersion,
  getDesktopIntegrationPrefs,
  getLanServerStatus,
  getMangaConUpdatePolicy,
  importLibraryBackup,
  isRecycleBinUnavailableError,
  libraryCacheStats,
  listenWebpSlimProgress,
  openLocalInstaller,
  openPath,
  packLooseChaptersToCbz,
  pickDirectory,
  setDesktopIntegrationPrefs,
  setMangaConUpdatePolicy,
  slimComicsToWebpCbz,
} from "../../lib/api";
import { Select } from "../../components/Select";
import type { ConfirmFn } from "../../hooks/useConfirm";
import {
  databasePathFor,
  loadCustomUpdateDir,
  loadReaderDefaults,
  loadTheme,
  saveCustomUpdateDir,
  saveReaderDefaults,
  saveTheme,
  saveUpdatePolicyPrefs,
} from "../../lib/defaults";
import type {
  CacheStats,
  DatabaseStorageStats,
  DesktopIntegrationPrefs,
  FitMode,
  LanServerStatus,
  LibraryPaths,
  LocalUpdateCheckResult,
  MangaConUpdatePolicy,
  ReadMode,
  ReaderDefaults,
  ReadingDirection,
  WebpSlimProgress,
  WebpSlimReport,
} from "../../lib/types";

interface SettingsViewProps {
  paths: LibraryPaths;
  mangaConDatabasePath?: string;
  onSavePaths?: (paths: LibraryPaths) => void;
  onNotify?: (message: string) => void;
  confirm?: ConfirmFn;
  /** When provided, skip loading version from backend (tests / shell). */
  appVersion?: string;
  theme?: "light" | "dark";
  onThemeChange?: (theme: "light" | "dark") => void;
  updatePolicy?: MangaConUpdatePolicy;
  policyLoaded?: boolean;
  policyLoadError?: string;
  onRetryPolicyLoad?: () => void;
  onUpdatePolicyChange?: (policy: MangaConUpdatePolicy) => void;
  onLibraryMutated?: () => Promise<void> | void;
  externalWebpSlimProgress?: WebpSlimProgress | null;
  isExternalWebpSlimming?: boolean;
  onWebpSlimRunningChange?: (running: boolean) => void;
}

const DEFAULT_LAN_PORT = 18765;

function matchesRecycleBinUnavailable(cause: unknown): boolean {
  if (typeof isRecycleBinUnavailableError === "function") {
    return isRecycleBinUnavailableError(cause);
  }
  const message = cause instanceof Error ? cause.message : String(cause ?? "");
  return message.includes("RECYCLE_BIN_UNAVAILABLE:");
}

export const SettingsView = memo(function SettingsView({
  paths,
  mangaConDatabasePath,
  onSavePaths,
  onNotify,
  confirm,
  appVersion: appVersionProp,
  theme: themeProp,
  onThemeChange,
  updatePolicy: updatePolicyProp,
  policyLoaded,
  policyLoadError,
  onRetryPolicyLoad,
  onUpdatePolicyChange,
  onLibraryMutated,
  externalWebpSlimProgress,
  isExternalWebpSlimming,
  onWebpSlimRunningChange,
}: SettingsViewProps) {
  const [appVersion, setAppVersion] = useState(appVersionProp ?? "…");
  const [bookshelfRoot, setBookshelfRoot] = useState(paths.bookshelfRoot);
  const [databasePath, setDatabasePath] = useState(paths.databasePath);
  const [isCheckingUpdate, setIsCheckingUpdate] = useState(false);
  const [updateResult, setUpdateResult] = useState<LocalUpdateCheckResult>();
  const [updateError, setUpdateError] = useState<string>();
  const [isOpeningInstaller, setIsOpeningInstaller] = useState(false);
  const [openInstallerMessage, setOpenInstallerMessage] = useState<string>();
  const [isPicking, setIsPicking] = useState(false);
  const [readerDefaults, setReaderDefaults] = useState<ReaderDefaults>(
    loadReaderDefaults,
  );
  const [cacheStats, setCacheStats] = useState<CacheStats>();
  const [cacheMessage, setCacheMessage] = useState<string>();
  const [isClearingCache, setIsClearingCache] = useState(false);
  const [dbStats, setDbStats] = useState<DatabaseStorageStats>();
  const [dbMessage, setDbMessage] = useState<string>();
  const [isCompactingDb, setIsCompactingDb] = useState(false);
  const [isPackingCbz, setIsPackingCbz] = useState(false);
  const [packCbzMessage, setPackCbzMessage] = useState<string>();
  const [isSlimmingWebp, setIsSlimmingWebp] = useState(false);
  const [webpSlimProgress, setWebpSlimProgress] =
    useState<WebpSlimProgress | null>(null);
  const [webpSlimReport, setWebpSlimReport] = useState<WebpSlimReport | null>(
    null,
  );
  const [webpSlimMessage, setWebpSlimMessage] = useState<string>();
  const [lanStatus, setLanStatus] = useState<LanServerStatus | null>(null);
  const [lanPortInput, setLanPortInput] = useState<string>(
    String(DEFAULT_LAN_PORT),
  );
  const [lanPinInput, setLanPinInput] = useState<string>("");
  const [lanAllowProgressSync, setLanAllowProgressSync] =
    useState<boolean>(true);
  const lanFieldsDirtyRef = useRef<boolean>(false);
  const [isUpdatingLan, setIsUpdatingLan] = useState(false);
  const [lanMessage, setLanMessage] = useState<string>();
  const [desktopPrefs, setDesktopPrefs] = useState<DesktopIntegrationPrefs>({
    closeToTray: true,
    autoStart: false,
    startMinimizedToTray: true,
  });
  const [isUpdatingDesktopPrefs, setIsUpdatingDesktopPrefs] = useState(false);
  const [desktopPrefsMessage, setDesktopPrefsMessage] = useState<string>();
  const [isExportingBackup, setIsExportingBackup] = useState(false);
  const [isImportingBackup, setIsImportingBackup] = useState(false);
  const [backupMessage, setBackupMessage] = useState<string>();
  const [theme, setTheme] = useState<"light" | "dark">(themeProp ?? loadTheme);
  const [updatePolicy, setUpdatePolicy] = useState<MangaConUpdatePolicy>(
    updatePolicyProp ?? { offlineMode: false, skipTankobonAutoUpdate: true },
  );
  const [localPolicyLoaded, setLocalPolicyLoaded] = useState(Boolean(updatePolicyProp));
  const [savingPolicy, setSavingPolicy] = useState(false);
  const [policyError, setPolicyError] = useState<string>();
  const policyRevision = useRef(0);
  const policyDisabled = savingPolicy || !(policyLoaded ?? localPolicyLoaded);
  const [extraRoots, setExtraRoots] = useState<string[]>(
    paths.extraRoots ?? [],
  );
  const [customUpdateDir, setCustomUpdateDir] = useState<string>(() =>
    loadCustomUpdateDir(),
  );

  useEffect(() => {
    const revision = ++policyRevision.current;
    setSavingPolicy(false);
    setPolicyError(undefined);
    if (updatePolicyProp) {
      setUpdatePolicy(updatePolicyProp);
      setLocalPolicyLoaded(true);
      return;
    }
    setLocalPolicyLoaded(false);
    void getMangaConUpdatePolicy({ mangaConDatabasePath: paths.databasePath })
      .then((remote) => {
        if (policyRevision.current !== revision) return;
        setUpdatePolicy(remote);
        setLocalPolicyLoaded(true);
      })
      .catch((cause) => {
        if (policyRevision.current !== revision) return;
        const reason = cause instanceof Error ? cause.message : String(cause);
        setPolicyError(`读取追更策略失败。${reason}`);
      });
    return () => { policyRevision.current++; };
  }, [updatePolicyProp, paths.databasePath]);

  async function applyUpdatePolicy(next: MangaConUpdatePolicy) {
    if (policyDisabled) return;
    const revision = policyRevision.current;
    setSavingPolicy(true);
    setPolicyError(undefined);
    try {
      const saved = await setMangaConUpdatePolicy({
        ...next,
        mangaConDatabasePath: paths.databasePath,
      });
      if (policyRevision.current !== revision) return;
      const confirmed = saveUpdatePolicyPrefs({
        offlineMode: saved.offlineMode,
        skipTankobonAutoUpdate: saved.skipTankobonAutoUpdate,
        ...(saved.autoPackCbz === undefined ? {} : { autoPackCbz: saved.autoPackCbz }),
      });
      setUpdatePolicy(confirmed);
      onUpdatePolicyChange?.(confirmed);
    } catch (cause) {
      if (policyRevision.current !== revision) return;
      const reason = cause instanceof Error ? cause.message : String(cause);
      setPolicyError(`保存追更策略失败，已保留原设置。${reason}`);
    } finally {
      if (policyRevision.current === revision) setSavingPolicy(false);
    }
  }

  useEffect(() => {
    setBookshelfRoot(paths.bookshelfRoot);
    setDatabasePath(paths.databasePath);
    setExtraRoots(paths.extraRoots ?? []);
  }, [paths.bookshelfRoot, paths.databasePath, paths.extraRoots]);

  useEffect(() => {
    if (themeProp) {
      setTheme(themeProp);
    }
  }, [themeProp]);

  useEffect(() => {
    if (typeof getDesktopIntegrationPrefs !== "function") {
      return;
    }
    let cancelled = false;
    void Promise.resolve(getDesktopIntegrationPrefs())
      .then((prefs) => {
        if (!cancelled && prefs && typeof prefs === "object") {
          setDesktopPrefs({
            closeToTray: Boolean(prefs.closeToTray),
            autoStart: Boolean(prefs.autoStart),
            startMinimizedToTray: Boolean(prefs.startMinimizedToTray),
          });
        }
      })
      .catch(() => undefined);
    return () => {
      cancelled = true;
    };
  }, []);

  async function handleUpdateDesktopPrefs(
    patch: Partial<DesktopIntegrationPrefs>,
  ) {
    const next: DesktopIntegrationPrefs = {
      ...desktopPrefs,
      ...patch,
    };
    const prev = desktopPrefs;
    setDesktopPrefs(next);
    if (typeof setDesktopIntegrationPrefs !== "function") {
      return;
    }
    setIsUpdatingDesktopPrefs(true);
    setDesktopPrefsMessage(undefined);
    try {
      const saved = await setDesktopIntegrationPrefs(next);
      setDesktopPrefs(saved);
      if (patch.autoStart !== undefined) {
        setDesktopPrefsMessage(
          saved.autoStart
            ? "已开启开机自动启动，重启电脑后会自动运行。"
            : "已关闭开机自动启动。",
        );
      } else if (patch.closeToTray !== undefined) {
        setDesktopPrefsMessage(
          saved.closeToTray
            ? "已开启托盘常驻：关闭窗口时将最小化到右下角托盘继续运行。"
            : "已关闭托盘常驻：关闭窗口时将直接退出 MangaShelf。",
        );
      } else {
        setDesktopPrefsMessage("后台与启动设置已保存。");
      }
    } catch (cause) {
      setDesktopPrefs(prev);
      setDesktopPrefsMessage(
        cause instanceof Error ? cause.message : String(cause),
      );
    } finally {
      setIsUpdatingDesktopPrefs(false);
    }
  }

  useEffect(() => {
    if (typeof getLanServerStatus !== "function") {
      return;
    }
    let cancelled = false;
    let timer: number | undefined;
    const refresh = () => void Promise.resolve(getLanServerStatus())
      .then((status) => {
        if (!cancelled && status && typeof status === "object") {
          setLanStatus(status);
          if (status.waitingForLibrary) timer = window.setTimeout(refresh, 2000);
          if (!lanFieldsDirtyRef.current) {
            if (status.port > 0) {
              setLanPortInput(String(status.port));
            }
            setLanPinInput(status.pin ?? "");
            setLanAllowProgressSync(Boolean(status.allowProgressSync));
          }
        }
      })
      .catch(() => undefined);
    refresh();
    return () => {
      cancelled = true;
      window.clearTimeout(timer);
    };
  }, [paths.databasePath, lanStatus?.waitingForLibrary]);

  useEffect(() => {
    if (typeof listenWebpSlimProgress !== "function") {
      return;
    }
    let cancelled = false;
    let unlisten: (() => void) | undefined;
    void Promise.resolve(
      listenWebpSlimProgress((progress) => {
        if (!cancelled) {
          setWebpSlimProgress(progress);
        }
      }),
    )
      .then((fn) => {
        if (cancelled) {
          fn?.();
          return;
        }
        unlisten = fn;
      })
      .catch(() => undefined);
    return () => {
      cancelled = true;
      unlisten?.();
    };
  }, []);

  useEffect(() => {
    if (appVersionProp !== undefined) {
      setAppVersion(appVersionProp);
      return;
    }
    let cancelled = false;
    getAppVersion()
      .then((version) => {
        if (!cancelled) {
          setAppVersion(version);
        }
      })
      .catch(() => {
        if (!cancelled) {
          setAppVersion("未知");
        }
      });
    return () => {
      cancelled = true;
    };
  }, [appVersionProp]);

  function persistPaths(
    nextRoot: string,
    nextDatabase: string,
    nextExtras = extraRoots,
  ) {
    const next = {
      bookshelfRoot: nextRoot.trim(),
      databasePath: nextDatabase.trim() || databasePathFor(nextRoot),
      extraRoots: nextExtras,
    };
    const sameRoot = next.bookshelfRoot === paths.bookshelfRoot;
    const sameDatabase = next.databasePath === paths.databasePath;
    const sameExtras =
      JSON.stringify(next.extraRoots) === JSON.stringify(paths.extraRoots ?? []);
    setBookshelfRoot(next.bookshelfRoot);
    setDatabasePath(next.databasePath);
    if (sameRoot && sameDatabase && sameExtras) {
      return;
    }
    onSavePaths?.(next);
  }

  async function handlePickBookshelf() {
    setIsPicking(true);
    try {
      const picked = await pickDirectory();
      if (!picked) {
        return;
      }
      persistPaths(picked, databasePathFor(picked));
    } catch (error) {
      onNotify?.(
        error instanceof Error ? error.message : String(error ?? "无法选择文件夹"),
      );
    } finally {
      setIsPicking(false);
    }
  }

  async function handleCheckUpdate(overrideDir?: string) {
    const dir = (overrideDir ?? customUpdateDir).trim();
    setIsCheckingUpdate(true);
    setUpdateError(undefined);
    setOpenInstallerMessage(undefined);
    try {
      const result = await checkLocalInstallerUpdates(
        dir ? { searchPath: dir } : undefined,
      );
      setUpdateResult(result);
    } catch (error) {
      setUpdateResult(undefined);
      setUpdateError(
        error instanceof Error ? error.message : String(error ?? "检查失败"),
      );
    } finally {
      setIsCheckingUpdate(false);
    }
  }

  async function handlePickUpdateDir() {
    try {
      const picked = await pickDirectory();
      if (!picked) {
        return;
      }
      const saved = saveCustomUpdateDir(picked);
      setCustomUpdateDir(saved);
      await handleCheckUpdate(saved);
    } catch (error) {
      onNotify?.(
        error instanceof Error ? error.message : String(error ?? "无法选择更新包目录"),
      );
    }
  }

  async function handleOpenInstaller(path: string) {
    setIsOpeningInstaller(true);
    setOpenInstallerMessage(undefined);
    try {
      await openLocalInstaller(path);
      const isRemote =
        path.startsWith("http://") || path.startsWith("https://");
      setOpenInstallerMessage(
        isRemote
          ? "已开始下载并启动安装程序，请按向导完成更新。"
          : "已启动本地安装程序，请按向导完成更新。",
      );
    } catch (error) {
      setOpenInstallerMessage(
        error instanceof Error ? error.message : String(error ?? "无法打开安装包"),
      );
    } finally {
      setIsOpeningInstaller(false);
    }
  }

  async function handlePackLooseChapters() {
    if (isPackingCbz || typeof packLooseChaptersToCbz !== "function") {
      return;
    }
    if (confirm && !(await confirm(
      `将以下书架中的散图章节打包为 CBZ？\n${[bookshelfRoot, ...extraRoots].join("\n")}\n\n校验通过后原目录移入回收站。正在下载或含附件、子目录的章节会跳过。`,
      { title: "批量打包散图章节", confirmLabel: "开始打包" },
    ))) return;
    setIsPackingCbz(true);
    setPackCbzMessage(undefined);
    try {
      const report = await packLooseChaptersToCbz({
        bookshelfRoot,
        databasePath: paths.databasePath,
        extraRoots,
      });
      const skippedPart = (report.skippedActiveChapters > 0
        ? `，跳过 ${report.skippedActiveChapters} 个活跃下载章节` : "") +
        (report.skippedMixedChapters ? `，跳过 ${report.skippedMixedChapters} 个含附件或子目录的章节` : "");
      const message =
        report.packedChapters > 0
          ? `已将 ${report.packedComics} 部漫画的 ${report.packedChapters} 个散图章节打包为 .cbz${skippedPart}`
          : skippedPart
            ? `未发现可打包的空闲散图章节${skippedPart}`
            : "当前书架暂无需打包的散图章节";
      setPackCbzMessage(message);
      onNotify?.(message);
      if (report.packedChapters > 0) {
        await onLibraryMutated?.();
      }
    } catch (error) {
      const message =
        error instanceof Error ? error.message : String(error ?? "打包 .cbz 失败");
      setPackCbzMessage(message);
      onNotify?.(message);
    } finally {
      setIsPackingCbz(false);
    }
  }

  async function handleSlimComicsToWebp() {
    if (
      isSlimmingWebp ||
      isExternalWebpSlimming ||
      typeof slimComicsToWebpCbz !== "function"
    ) {
      return;
    }
    if (confirm && !(await confirm(
      `检查以下书架的散图和 CBZ，转换适合的 PNG/BMP 页面？\n${[bookshelfRoot, ...extraRoots].join("\n")}\n\n仅在像素校验通过且整章变小时，原位替换已有 CBZ，或将原散图目录移入回收站。跳过含附件的目录，高位深、动画和带额外元数据的图片保留原格式。请先备份原件。`,
      { title: "批量 WebP 瘦身", confirmLabel: "开始检查并转换" },
    ))) return;
    setIsSlimmingWebp(true);
    onWebpSlimRunningChange?.(true);
    setWebpSlimProgress(null);
    setWebpSlimReport(null);
    setWebpSlimMessage(undefined);
    const executeSlim = (forcePermanentDelete: boolean) =>
      slimComicsToWebpCbz(
        undefined,
        bookshelfRoot,
        extraRoots,
        forcePermanentDelete,
        databasePath || paths.databasePath,
        mangaConDatabasePath,
      );
    try {
      let report: WebpSlimReport;
      try {
        report = await executeSlim(false);
      } catch (error) {
        if (matchesRecycleBinUnavailable(error)) {
          const accepted = confirm
            ? await confirm(
                `当前磁盘不支持 Windows 回收站。继续将重新检查以下全部书架。每章优先尝试回收，仅在回收站不可用时永久删除已验证的原散图，无法撤销。\n${[bookshelfRoot, ...extraRoots].join("\n")}\n\n确认已备份并继续？`,
                {
                  title: "确认永久删除旧章节文件",
                  confirmLabel: "确认永久删除",
                  cancelLabel: "取消",
                  danger: true,
                },
              )
            : false;
          if (!accepted) {
            setWebpSlimMessage("已取消永久删除，已同步此前完成的瘦身结果");
            await onLibraryMutated?.();
            return;
          }
          report = await executeSlim(true);
        } else {
          throw error;
        }
      }
      setWebpSlimReport(report);
      const failedPart = (report.skippedMixedChapters ? `，其中含附件或子目录 ${report.skippedMixedChapters} 话` : "") +
        (report.failedChapters > 0 ? `，失败 ${report.failedChapters} 话` : "");
      const message =
        report.convertedChapters > 0
          ? `已完成 ${report.convertedChapters} 话 WebP 无损瘦身，节省 ${formatBytes(report.savedBytes)}（${formatBytes(report.bytesBefore)} → ${formatBytes(report.bytesAfter)}，跳过 ${report.skippedChapters} 话${failedPart}）`
          : `本次没有转换章节（跳过 ${report.skippedChapters} 话${failedPart}）`;
      setWebpSlimMessage(message);
      onNotify?.(message);
      if (report.convertedChapters > 0) {
        await onLibraryMutated?.();
      }
    } catch (error) {
      const message =
        error instanceof Error
          ? error.message
          : String(error ?? "WebP .cbz 瘦身失败");
      setWebpSlimMessage(message);
      onNotify?.(message);
    } finally {
      setIsSlimmingWebp(false);
      onWebpSlimRunningChange?.(false);
      setWebpSlimProgress(null);
    }
  }

  async function handleConfigureLanServer(overrides?: {
    enabled?: boolean;
    port?: number;
    pin?: string | null;
    allowProgressSync?: boolean;
  }) {
    if (isUpdatingLan || typeof configureLanServer !== "function") {
      return;
    }
    const parsedPort =
      overrides?.port ??
      Number.parseInt(lanPortInput.trim() || String(DEFAULT_LAN_PORT), 10);
    if (!Number.isFinite(parsedPort) || parsedPort < 1024 || parsedPort > 65535) {
      const msg = "端口需填写 1024～65535 之间的数字（默认 18765）";
      setLanMessage(msg);
      onNotify?.(msg);
      return;
    }
    const nextEnabled = overrides?.enabled ?? Boolean(lanStatus?.running);
    const trimmedPin =
      overrides?.pin !== undefined ? overrides.pin : lanPinInput.trim() || null;
    const nextAllowSync = overrides?.allowProgressSync ?? lanAllowProgressSync;
    setIsUpdatingLan(true);
    setLanMessage(undefined);
    try {
      const status = await configureLanServer(
        {
          enabled: nextEnabled,
          port: parsedPort,
          pin: trimmedPin,
          allowProgressSync: nextAllowSync,
        },
        bookshelfRoot,
        extraRoots,
      );
      setLanStatus(status);
      setLanPortInput(String(status.port || parsedPort));
      setLanPinInput(status.pin ?? trimmedPin ?? "");
      setLanAllowProgressSync(Boolean(status.allowProgressSync));
      const msg = status.running
        ? `局域网 OPDS 与轻阅读服务已启动（端口 ${status.port}）`
        : status.waitingForLibrary ? "正在等待书架完成首次扫描" : status.lastError || "局域网 OPDS 与轻阅读服务已停止";
      setLanMessage(msg);
      onNotify?.(msg);
    } catch (error) {
      const msg =
        error instanceof Error
          ? error.message
          : String(error ?? "配置局域网服务失败");
      setLanMessage(msg);
      onNotify?.(msg);
    } finally {
      setIsUpdatingLan(false);
    }
  }

  async function handleCopyLanUrl(url: string) {
    try {
      await navigator.clipboard?.writeText(url);
      const msg = `已复制地址：${url}`;
      setLanMessage(msg);
      onNotify?.(msg);
    } catch {
      const msg = `请手动复制地址：${url}`;
      setLanMessage(msg);
      onNotify?.(msg);
    }
  }

  async function handleExportBackup() {
    if (isExportingBackup || typeof exportLibraryBackup !== "function") {
      return;
    }
    setIsExportingBackup(true);
    setBackupMessage(undefined);
    try {
      const report = await exportLibraryBackup({ databasePath });
      if (!report) {
        return;
      }
      const message = `已导出书库备份（${report.comicCount} 部漫画 · ${report.collectionCount} 个书单 · ${report.bookmarkCount} 条书签）：${report.filePath}`;
      setBackupMessage(message);
      onNotify?.(message);
    } catch (error) {
      const message =
        error instanceof Error ? error.message : String(error ?? "导出备份失败");
      setBackupMessage(message);
      onNotify?.(message);
    } finally {
      setIsExportingBackup(false);
    }
  }

  async function handleImportBackup() {
    if (isImportingBackup || typeof importLibraryBackup !== "function") {
      return;
    }
    setIsImportingBackup(true);
    setBackupMessage(undefined);
    try {
      const report = await importLibraryBackup({ databasePath });
      if (!report) {
        return;
      }
      const message = `已恢复书库备份：${report.restoredComics} 部漫画 · ${report.restoredCollections} 个书单 · ${report.restoredBookmarks} 条书签${report.skippedChapterRecords ? `。跳过 ${report.skippedChapterRecords} 条无法唯一匹配的章节记录` : ""}`;
      setBackupMessage(message);
      onNotify?.(message);
      await onLibraryMutated?.();
    } catch (error) {
      const message =
        error instanceof Error ? error.message : String(error ?? "导入恢复备份失败");
      setBackupMessage(message);
      onNotify?.(message);
    } finally {
      setIsImportingBackup(false);
    }
  }

  const latest = updateResult?.latest;

  return (
    <section className="view" aria-labelledby="settings-title">
      <div className="view-header">
        <h1 id="settings-title">设置</h1>
      </div>

      <section className="panel settings-panel" aria-label="书架">
        <h2>书架</h2>
        <label className="settings-kv path-kv">
          <span>书架</span>
          <input
            value={bookshelfRoot}
            onChange={(event) => setBookshelfRoot(event.target.value)}
            onBlur={() => persistPaths(bookshelfRoot, databasePath)}
            aria-label="书架路径"
          />
        </label>
        <div className="settings-update-actions">
          <button
            type="button"
            className="compact-action primary-action"
            onClick={() => void handlePickBookshelf()}
            disabled={isPicking}
          >
            {isPicking ? "选择中…" : "选择文件夹"}
          </button>
          <button
            type="button"
            className="compact-action"
            onClick={() => void openPath(bookshelfRoot)}
          >
            打开文件夹
          </button>
        </div>
        <details className="settings-advanced">
          <summary>高级：索引库路径</summary>
          <label className="settings-kv path-kv">
            <span>索引库</span>
            <input
              value={databasePath}
              onChange={(event) => setDatabasePath(event.target.value)}
              onBlur={() => persistPaths(bookshelfRoot, databasePath)}
              aria-label="索引库路径"
            />
          </label>
          <p className="settings-hint">
            首次导入只建立索引，不会标记更新。之后只有新书和新话会排在前面并在封面标出更新。
          </p>
        </details>
        <p className="settings-hint">仅读取本地文件夹，不会修改或删除文件。</p>
        <div className="settings-update-actions">
          <button
            type="button"
            className="compact-action"
            onClick={() => {
              void pickDirectory().then((picked) => {
                if (!picked || extraRoots.includes(picked) || picked === bookshelfRoot) {
                  return;
                }
                const next = [...extraRoots, picked];
                setExtraRoots(next);
                persistPaths(bookshelfRoot, databasePath, next);
              });
            }}
          >
            添加额外书架
          </button>
        </div>
        {extraRoots.length > 0 && (
          <ul className="settings-extra-roots">
            {extraRoots.map((root) => (
              <li key={root}>
                <code>{root}</code>
                <button
                  type="button"
                  className="linkish-button"
                  onClick={() => {
                    const next = extraRoots.filter((item) => item !== root);
                    setExtraRoots(next);
                    persistPaths(bookshelfRoot, databasePath, next);
                  }}
                >
                  移除
                </button>
              </li>
            ))}
          </ul>
        )}
      </section>

      <section className="panel settings-panel" aria-label="阅读">
        <h2>阅读</h2>
        <div className="settings-kv">
          <span>方向</span>
          <Select
            label="默认阅读方向"
            value={readerDefaults.readingDirection}
            options={[
              { value: "ltr", label: "左开" },
              { value: "rtl", label: "右开" },
            ]}
            onChange={(readingDirection: ReadingDirection) => {
              setReaderDefaults(
                saveReaderDefaults({ ...readerDefaults, readingDirection }),
              );
            }}
          />
        </div>
        <div className="settings-kv">
          <span>适配</span>
          <Select
            label="默认页面适配"
            value={readerDefaults.fitMode}
            options={[
              { value: "contain", label: "适应" },
              { value: "width", label: "宽度" },
              { value: "height", label: "高度" },
              { value: "original", label: "原图" },
            ]}
            onChange={(fitMode: FitMode) => {
              setReaderDefaults(saveReaderDefaults({ ...readerDefaults, fitMode }));
            }}
          />
        </div>
        <div className="settings-kv">
          <span>模式</span>
          <Select
            label="默认阅读模式"
            value={readerDefaults.readMode}
            options={[
              { value: "page", label: "翻页" },
              { value: "scroll", label: "滚动" },
              { value: "spread", label: "双页" },
            ]}
            onChange={(readMode: ReadMode) => {
              setReaderDefaults(saveReaderDefaults({ ...readerDefaults, readMode }));
            }}
          />
        </div>
        <p className="settings-hint">只作用于还没有阅读记录的新书。</p>
      </section>

      <section className="panel settings-panel" aria-label="连载与离线策略">
        <h2>连载与离线策略</h2>
        {(policyLoadError || policyError) && (
          <p className="settings-update-msg" role="alert">
            {policyLoadError || policyError}
            {policyLoadError && onRetryPolicyLoad && (
              <button type="button" className="compact-action" onClick={onRetryPolicyLoad}>
                重新读取
              </button>
            )}
          </p>
        )}
        {policyDisabled && !policyLoadError && !policyError && (
          <p className="settings-hint" role="status">
            {savingPolicy ? "正在保存设置…" : "正在读取当前书架的设置…"}
          </p>
        )}
        <label className="update-checkbox settings-checkbox-row">
          <input
            type="checkbox"
            aria-label="纯离线模式"
            disabled={policyDisabled}
            checked={updatePolicy.offlineMode}
            onChange={(event) =>
              applyUpdatePolicy({
                ...updatePolicy,
                offlineMode: event.target.checked,
              })
            }
          />
          <span>
            纯离线模式（禁用启动时及每小时自动联网检测更新，仅保留本地书架阅读）
          </span>
        </label>
        <label className="update-checkbox settings-checkbox-row">
          <input
            type="checkbox"
            aria-label="跳过自动排队单行本"
            disabled={policyDisabled}
            checked={updatePolicy.skipTankobonAutoUpdate}
            onChange={(event) =>
              applyUpdatePolicy({
                ...updatePolicy,
                skipTankobonAutoUpdate: event.target.checked,
              })
            }
          />
          <span>
            连载检测自动跳过单行本整卷（当本地以单话为主时仅排入新单话）
          </span>
        </label>
        <label className="update-checkbox settings-checkbox-row">
          <input
            type="checkbox"
            aria-label="新下载章节自动无损封包为 .cbz"
            disabled={policyDisabled}
            checked={Boolean(updatePolicy.autoPackCbz)}
            onChange={(event) =>
              applyUpdatePolicy({
                ...updatePolicy,
                autoPackCbz: event.target.checked,
              })
            }
          />
          <span>
            新下载章节自动无损封包为 .cbz（内嵌 ComicInfo.xml）
          </span>
        </label>
      </section>

      <section className="panel settings-panel" aria-label="外观与缓存">
        <h2>外观与缓存</h2>
        <div className="settings-kv">
          <span>外观</span>
          <Select
            label="界面外观"
            value={theme}
            options={[
              { value: "light", label: "浅色" },
              { value: "dark", label: "夜间" },
            ]}
            onChange={(next) => {
              const resolved = next === "dark" ? "dark" : "light";
              setTheme(saveTheme(resolved));
              document.documentElement.dataset.theme = resolved;
              onThemeChange?.(resolved);
            }}
          />
        </div>
        <div className="settings-update-actions">
          <button
            type="button"
            className="compact-action"
            onClick={() => {
              void libraryCacheStats({
                bookshelfRoot,
                extraRoots,
              })
                .then(setCacheStats)
                .catch((error) => {
                  setCacheMessage(
                    error instanceof Error ? error.message : String(error),
                  );
                });
            }}
          >
            查看缓存
          </button>
          <button
            type="button"
            className="compact-action"
            disabled={isClearingCache}
            onClick={() => {
              setIsClearingCache(true);
              void clearLibraryCache({
                bookshelfRoot,
                extraRoots,
              })
                .then((stats) => {
                  setCacheStats(stats);
                  setCacheMessage(
                    `已清理 ${formatBytes(stats.freedBytes)}`,
                  );
                })
                .catch((error) => {
                  setCacheMessage(
                    error instanceof Error ? error.message : String(error),
                  );
                })
                .finally(() => setIsClearingCache(false));
            }}
          >
            {isClearingCache ? "清理中…" : "清理缓存"}
          </button>
          <button
            type="button"
            className="compact-action"
            onClick={() => {
              setDbMessage(undefined);
              void databaseStorageStats({ databasePath })
                .then(setDbStats)
                .catch((error) => {
                  setDbMessage(
                    error instanceof Error ? error.message : String(error),
                  );
                });
            }}
          >
            查看索引库体积
          </button>
          <button
            type="button"
            className="compact-action"
            disabled={isCompactingDb}
            onClick={() => {
              setIsCompactingDb(true);
              setDbMessage(undefined);
              void compactLibraryDatabase({ databasePath })
                .then((stats) => {
                  setDbStats(stats);
                  setDbMessage(
                    stats.freedBytes > 0
                      ? `已回收 ${formatBytes(stats.freedBytes)} 空间，当前体积 ${formatBytes(stats.fileBytes)}`
                      : `索引库已是紧凑状态（${formatBytes(stats.fileBytes)}）`,
                  );
                })
                .catch((error) => {
                  setDbMessage(
                    error instanceof Error ? error.message : String(error),
                  );
                })
                .finally(() => setIsCompactingDb(false));
            }}
          >
            {isCompactingDb ? "优化中…" : "压缩优化索引库"}
          </button>
          <button
            type="button"
            className="compact-action"
            disabled={isPackingCbz || isSlimmingWebp || Boolean(isExternalWebpSlimming)}
            onClick={() => void handlePackLooseChapters()}
          >
            {isPackingCbz ? "打包中…" : "将书架散图章节批量打包为 .cbz"}
          </button>
          <button
            type="button"
            className="compact-action"
            disabled={isSlimmingWebp || Boolean(isExternalWebpSlimming) || isPackingCbz}
            onClick={() => void handleSlimComicsToWebp()}
          >
            {isSlimmingWebp || isExternalWebpSlimming
              ? "WebP 瘦身中…"
              : "WebP .cbz 无损画质瘦身"}
          </button>
        </div>
        {cacheStats && (
          <p className="settings-hint">
            可清理缓存 {formatBytes(cacheStats.bytes)} · {cacheStats.folders} 项
            {(cacheStats.extractBytes !== undefined ||
              cacheStats.pageThumbsBytes !== undefined ||
              cacheStats.remoteCoversBytes !== undefined) &&
              `（解压 ${formatBytes(cacheStats.extractBytes ?? 0)} / 缩略图 ${formatBytes(cacheStats.pageThumbsBytes ?? 0)} / 发现封面 ${formatBytes(cacheStats.remoteCoversBytes ?? 0)}）`}
          </p>
        )}
        {cacheStats?.dedupTrashBytes !== undefined && (
          <p className="settings-hint">
            去重回收 {formatBytes(cacheStats.dedupTrashBytes)}，含自动封包前保留的原件。清理缓存时会保留这些文件。
            可按各书架下 .manga-library/dedup-trash 或旧版 .dedup_trash 中的清单手动还原。
          </p>
        )}
        {cacheMessage && (
          <p className="settings-update-msg" role="status">
            {cacheMessage}
          </p>
        )}
        {dbStats && (
          <p className="settings-hint" data-testid="db-storage-stats">
            索引库体积 {formatBytes(dbStats.fileBytes)} · 空闲页 {formatBytes(dbStats.freeBytes)}
          </p>
        )}
        {dbMessage && (
          <p className="settings-update-msg" role="status">
            {dbMessage}
          </p>
        )}
        {packCbzMessage && (
          <p
            className="settings-update-msg"
            data-testid="pack-cbz-status"
            role="status"
          >
            {packCbzMessage}
          </p>
        )}
        {(() => {
          const activeSlim = webpSlimProgress ?? externalWebpSlimProgress ?? null;
          const isSlimActive = isSlimmingWebp || Boolean(isExternalWebpSlimming);
          if (!isSlimActive && !activeSlim) {
            return null;
          }
          const isScanPhase = !activeSlim || activeSlim.current <= 0;
          let progressPct: number | null = null;
          if (activeSlim && activeSlim.current > 0 && activeSlim.total > 0) {
            progressPct = Math.min(
              100,
              Math.round((activeSlim.current / activeSlim.total) * 100),
            );
          } else if (activeSlim && activeSlim.current === 0) {
            const scanMatch = activeSlim.chapterTitle.match(/\((\d+)\/(\d+)\)/);
            if (scanMatch) {
              const cur = Number.parseInt(scanMatch[1], 10);
              const tot = Number.parseInt(scanMatch[2], 10);
              if (tot > 0) {
                progressPct = Math.min(100, Math.round((cur / tot) * 100));
              }
            }
          }
          return (
            <div
              className="settings-slim-progress"
              data-testid="webp-slim-progress"
              role="status"
            >
              <span>
                {!activeSlim
                  ? "正在扫描书架中可无损瘦身的章节…"
                  : isScanPhase
                    ? `WebP 瘦身扫描：${activeSlim.comicTitle} · ${activeSlim.chapterTitle}`
                    : `WebP 瘦身进度：${activeSlim.current}/${activeSlim.total} · ${activeSlim.comicTitle} · ${activeSlim.chapterTitle}（已省 ${formatBytes(activeSlim.savedBytes)}）`}
              </span>
              <div className="sidebar-task-bar">
                <div
                  className={
                    progressPct === null
                      ? "sidebar-task-bar-fill is-indeterminate"
                      : "sidebar-task-bar-fill"
                  }
                  style={
                    progressPct === null ? undefined : { width: `${progressPct}%` }
                  }
                />
              </div>
            </div>
          );
        })()}
        {webpSlimMessage && (
          <p
            className="settings-update-msg"
            data-testid="webp-slim-status"
            role="status"
          >
            {webpSlimMessage}
          </p>
        )}
        {webpSlimReport && webpSlimReport.convertedChapters > 0 && (
          <p className="settings-hint" data-testid="webp-slim-summary">
            体积变化：{formatBytes(webpSlimReport.bytesBefore)} →{" "}
            {formatBytes(webpSlimReport.bytesAfter)}（累计节省{" "}
            {formatBytes(webpSlimReport.savedBytes)}）
          </p>
        )}
      </section>

      <section
        className="panel settings-panel"
        aria-label="后台常驻与开机自启动"
      >
        <h2>后台常驻与开机自启动</h2>
        <p className="settings-hint">
          开启托盘常驻后，点关闭按钮会让 MangaShelf 留在右下角系统托盘继续提供局域网看漫与后台服务；右键托盘图标可随时彻底退出。
        </p>
        <label className="update-checkbox settings-checkbox-row">
          <input
            type="checkbox"
            aria-label="关闭主窗口时最小化到系统托盘常驻"
            checked={desktopPrefs.closeToTray}
            disabled={isUpdatingDesktopPrefs}
            onChange={(event) =>
              void handleUpdateDesktopPrefs({
                closeToTray: event.target.checked,
              })
            }
          />
          <span>关闭主窗口时最小化到系统托盘常驻后台</span>
        </label>
        <label className="update-checkbox settings-checkbox-row">
          <input
            type="checkbox"
            aria-label="开机自动启动 MangaShelf"
            checked={desktopPrefs.autoStart}
            disabled={isUpdatingDesktopPrefs}
            onChange={(event) =>
              void handleUpdateDesktopPrefs({
                autoStart: event.target.checked,
              })
            }
          />
          <span>开机自动启动 MangaShelf（可选）</span>
        </label>
        <label className="update-checkbox settings-checkbox-row">
          <input
            type="checkbox"
            aria-label="开机自启时静默最小化到托盘"
            checked={desktopPrefs.startMinimizedToTray}
            disabled={isUpdatingDesktopPrefs || !desktopPrefs.autoStart}
            onChange={(event) =>
              void handleUpdateDesktopPrefs({
                startMinimizedToTray: event.target.checked,
              })
            }
          />
          <span>开机自启时静默收进系统托盘，不主动弹出主窗口</span>
        </label>
        {desktopPrefsMessage && (
          <p
            className="settings-update-msg"
            data-testid="desktop-prefs-message"
            role="status"
          >
            {desktopPrefsMessage}
          </p>
        )}
      </section>

      <section
        className="panel settings-panel"
        aria-label="局域网 OPDS 与跨设备轻阅读服务"
      >
        <div className="settings-section-head-row">
          <h2>局域网 OPDS 与跨设备轻阅读服务</h2>
          <span
            className={
              lanStatus?.running
                ? "update-status-pill running"
                : "update-status-pill idle"
            }
            data-testid="lan-server-status"
          >
            {lanStatus?.running
              ? `运行中 · 端口 ${lanStatus.port}`
              : lanStatus?.waitingForLibrary ? "等待书架就绪" : "未启动"}
          </span>
        </div>
        <p className="settings-hint">
          {updatePolicy.offlineMode
            ? "纯离线模式下仍可仅在本地局域网内按需启停本服务，不访问外部网络，供同一 Wi-Fi 下的手机/平板直连看书。"
            : "在同一局域网内的手机、iPad 浏览器或 OPDS v1.2 客户端（Mihon / Panels / YACReader）免拷贝流式阅读本机书架。开启后软件启动会自动恢复运行，手机/平板登录后 90 天内免重新连接，添加到主屏幕即可点开直看。"}
        </p>
        <label className="update-checkbox settings-checkbox-row">
          <input
            type="checkbox"
            aria-label="启用局域网 OPDS 与轻阅读服务"
            checked={Boolean(lanStatus?.running || lanStatus?.waitingForLibrary)}
            disabled={isUpdatingLan}
            onChange={(event) =>
              void handleConfigureLanServer({ enabled: event.target.checked })
            }
          />
          <span>启用局域网 OPDS v1.2 与 Web 轻阅读服务</span>
        </label>
        <label className="settings-kv">
          <span>端口</span>
          <input
            type="number"
            min={1024}
            max={65535}
            value={lanPortInput}
            aria-label="局域网服务端口"
            disabled={isUpdatingLan}
            onChange={(event) => {
              lanFieldsDirtyRef.current = true;
              setLanPortInput(event.target.value);
            }}
          />
        </label>
        <label className="settings-kv">
          <span>访问 PIN 码</span>
          <input
            type="text"
            value={lanPinInput}
            aria-label="局域网访问 PIN 码"
            placeholder="可选，留空表示局域网免密访问"
            disabled={isUpdatingLan}
            onChange={(event) => {
              lanFieldsDirtyRef.current = true;
              setLanPinInput(event.target.value);
            }}
          />
        </label>
        <label className="update-checkbox settings-checkbox-row">
          <input
            type="checkbox"
            aria-label="允许跨端同步阅读进度"
            checked={lanAllowProgressSync}
            disabled={isUpdatingLan}
            onChange={(event) => {
              lanFieldsDirtyRef.current = true;
              setLanAllowProgressSync(event.target.checked);
            }}
          />
          <span>允许手机/平板浏览器将阅读进度写回电脑书库</span>
        </label>
        <div className="settings-update-actions">
          <button
            type="button"
            className="compact-action primary-action"
            disabled={isUpdatingLan}
            onClick={() =>
              void handleConfigureLanServer({
                enabled: true,
              })
            }
          >
            {isUpdatingLan
              ? "应用中…"
              : lanStatus?.running
                ? "保存并重启服务"
                : "启动局域网服务"}
          </button>
          {lanStatus?.running && (
            <button
              type="button"
              className="compact-action"
              disabled={isUpdatingLan}
              onClick={() => void handleConfigureLanServer({ enabled: false })}
            >
              停止服务
            </button>
          )}
        </div>
        {lanStatus?.running &&
          (lanStatus.urls.length > 0 || lanStatus.opdsUrls.length > 0) && (
            <div className="settings-lan-urls" data-testid="lan-server-urls">
              {lanStatus.urls.length > 0 && (
                <div className="settings-lan-url-group">
                  <span className="muted">Web 轻阅读地址</span>
                  <ul className="settings-extra-roots">
                    {lanStatus.urls.map((url) => (
                      <li key={url}>
                        <code>{url}</code>
                        <button
                          type="button"
                          className="linkish-button"
                          aria-label={`复制 Web 地址 ${url}`}
                          onClick={() => void handleCopyLanUrl(url)}
                        >
                          复制
                        </button>
                      </li>
                    ))}
                  </ul>
                </div>
              )}
              {lanStatus.opdsUrls.length > 0 && (
                <div className="settings-lan-url-group">
                  <span className="muted">OPDS v1.2 订阅地址</span>
                  <ul className="settings-extra-roots">
                    {lanStatus.opdsUrls.map((url) => (
                      <li key={url}>
                        <code>{url}</code>
                        <button
                          type="button"
                          className="linkish-button"
                          aria-label={`复制 OPDS 地址 ${url}`}
                          onClick={() => void handleCopyLanUrl(url)}
                        >
                          复制
                        </button>
                      </li>
                    ))}
                  </ul>
                </div>
              )}
            </div>
          )}
        {(lanMessage || lanStatus?.lastError) && (
          <p
            className={
              lanStatus?.lastError && !lanStatus.running
                ? "settings-update-msg error"
                : "settings-update-msg"
            }
            data-testid="lan-server-message"
            role="status"
          >
            {lanMessage || lanStatus?.lastError}
          </p>
        )}
      </section>

      <section className="panel settings-panel" aria-label="数据安全与备份">
        <h2>数据安全与备份</h2>
        <p className="settings-hint">
          将全部漫画元数据、收藏状态、阅读进度、自定义书单与页级书签导出为便携
          .json 备份文件。换机后请先扫描目标书架，再核对匹配数量并确认恢复。单份备份上限 128 MiB。
        </p>
        <div className="settings-update-actions">
          <button
            type="button"
            className="compact-action primary-action"
            disabled={isExportingBackup || isImportingBackup}
            onClick={() => void handleExportBackup()}
          >
            {isExportingBackup ? "导出中…" : "导出书库备份 (.json)"}
          </button>
          <button
            type="button"
            className="compact-action"
            disabled={isExportingBackup || isImportingBackup}
            onClick={() => void handleImportBackup()}
          >
            {isImportingBackup ? "恢复中…" : "导入恢复备份"}
          </button>
        </div>
        {backupMessage && (
          <p
            className="settings-update-msg"
            data-testid="backup-status"
            role="status"
          >
            {backupMessage}
          </p>
        )}
      </section>

      <section className="panel settings-panel" aria-label="关于">
        <h2>关于</h2>
        <div className="settings-kv">
          <span>版本</span>
          <strong data-testid="app-version">v{appVersion}</strong>
        </div>
        <div className="settings-update-row">
          <button
            type="button"
            className="compact-action"
            onClick={() => void handleCheckUpdate()}
            disabled={isCheckingUpdate || policyDisabled}
          >
            {isCheckingUpdate ? "检查中…" : "检查更新"}
          </button>
          <button
            type="button"
            className="compact-action"
            onClick={() => void handlePickUpdateDir()}
            disabled={isCheckingUpdate || policyDisabled}
          >
            选择更新包目录
          </button>
          {customUpdateDir && (
            <button
              type="button"
              className="compact-action"
              onClick={() => {
                saveCustomUpdateDir("");
                setCustomUpdateDir("");
              }}
            >
              清除自定义目录
            </button>
          )}
        </div>
        {customUpdateDir && (
          <p className="settings-hint">
            本地更新包目录：{customUpdateDir}
          </p>
        )}
        {updateError && (
          <p className="settings-update-msg error" role="alert">
            {updateError}
          </p>
        )}
        {updateResult && !updateError && (
          <div className="settings-update-result" aria-live="polite">
            {updateResult.hasUpdate && latest ? (
              <>
                <div className="settings-kv">
                  <span>可更新</span>
                  <strong data-testid="update-latest-version">
                    v{latest.version}
                  </strong>
                </div>
                <div className="settings-update-actions">
                  <button
                    type="button"
                    className="compact-action primary-action"
                    onClick={() => void handleOpenInstaller(latest.path)}
                    disabled={isOpeningInstaller}
                  >
                    {isOpeningInstaller ? "下载中…" : "下载并安装"}
                  </button>
                </div>
              </>
            ) : updateResult.packages.length > 0 ? (
              <p className="settings-update-msg" data-testid="update-status">
                已是最新（v{updateResult.currentVersion}）
              </p>
            ) : (
              <p className="settings-update-msg" data-testid="update-status">
                未找到更新包
              </p>
            )}
          </div>
        )}
        {openInstallerMessage && (
          <p className="settings-update-msg" role="status">
            {openInstallerMessage}
          </p>
        )}
      </section>
    </section>
  );
});

function formatBytes(bytes: number): string {
  if (bytes < 1024) {
    return `${bytes} B`;
  }
  if (bytes < 1024 * 1024) {
    return `${(bytes / 1024).toFixed(1)} KB`;
  }
  return `${(bytes / (1024 * 1024)).toFixed(1)} MB`;
}
