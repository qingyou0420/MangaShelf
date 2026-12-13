import { useEffect, useMemo, useRef, useState } from "react";
import {
  AlertCircle,
  AlertTriangle,
  ArrowDownUp,
  BookOpen,
  ClipboardPaste,
  Globe,
  HardDriveDownload,
  Link2,
  Search,
} from "lucide-react";
import { SUPPORTED_SOURCES_SUMMARY } from "../../lib/sources";
import type {
  ParsedMangaUrlResult,
  ParsedMangaVolume,
} from "../../lib/types";

interface UrlImportPanelProps {
  urlInput: string;
  isWorking: boolean;
  isParsingUrl: boolean;
  parsedManga: ParsedMangaUrlResult | null;
  parseError: string | null;
  overviewAvailable: boolean;
  saveWebpDirectly: boolean;
  onChangeUrlInput: (value: string) => void;
  onParseUrl?: (url: string) => Promise<ParsedMangaUrlResult | null>;
  onClearParsedManga?: () => void;
  onToggleWebpOriginal: (saveWebpDirectly: boolean) => void;
  onOpenNetworkDiagnostics: () => void;
  onOpenMangaByLocation?: (mangaLocation: string, uri?: string) => void;
  onImportParsedManga?: (params: {
    selectedVolumeKeys: string[];
    addToFavorites: boolean;
    customLocation?: string;
  }) => Promise<boolean>;
  onSwitchToTasksTab: () => void;
}

export function UrlImportPanel({
  urlInput,
  isWorking,
  isParsingUrl,
  parsedManga,
  parseError,
  overviewAvailable,
  saveWebpDirectly,
  onChangeUrlInput,
  onParseUrl,
  onClearParsedManga,
  onToggleWebpOriginal,
  onOpenNetworkDiagnostics,
  onOpenMangaByLocation,
  onImportParsedManga,
  onSwitchToTasksTab,
}: UrlImportPanelProps) {
  const [importFilterQuery, setImportFilterQuery] = useState("");
  const [reverseChapters, setReverseChapters] = useState(false);
  const [addToFavorites, setAddToFavorites] = useState(true);
  const [customLocation, setCustomLocation] = useState("");
  const [sectionVisibleLimits, setSectionVisibleLimits] = useState<
    Record<string, number>
  >({});
  const [selectedImportKeys, setSelectedImportKeys] = useState<Set<string>>(
    () => new Set(),
  );
  const lastClickedKeyRef = useRef<string | null>(null);
  const urlInputRef = useRef<HTMLInputElement>(null);

  useEffect(() => {
    setSectionVisibleLimits({});
  }, [parsedManga, importFilterQuery]);

  useEffect(() => {
    const id = window.setTimeout(() => {
      urlInputRef.current?.focus();
    }, 40);
    return () => window.clearTimeout(id);
  }, []);

  useEffect(() => {
    if (!parsedManga) {
      setSelectedImportKeys(new Set());
      setCustomLocation("");
      lastClickedKeyRef.current = null;
      return;
    }
    const initial = new Set<string>();
    for (const sec of parsedManga.sections) {
      for (const vol of sec.volumes) {
        if (!vol.alreadyDownloaded && !vol.alreadyQueued) {
          initial.add(vol.key);
        }
      }
    }
    setSelectedImportKeys(initial);
    setCustomLocation(parsedManga.location);
    setAddToFavorites(true);
    lastClickedKeyRef.current = null;
  }, [parsedManga]);

  const allImportVolumesFlat = useMemo(() => {
    if (!parsedManga) {
      return [] as ParsedMangaVolume[];
    }
    const list: ParsedMangaVolume[] = [];
    for (const sec of parsedManga.sections) {
      for (const vol of sec.volumes) {
        list.push(vol);
      }
    }
    return list;
  }, [parsedManga]);

  const disambiguatedTitleMap = useMemo(() => {
    const map = new Map<string, string>();
    if (!parsedManga) {
      return map;
    }
    const counts = new Map<string, number>();
    for (const sec of parsedManga.sections) {
      for (const vol of sec.volumes) {
        if (map.has(vol.key)) {
          continue;
        }
        const norm = vol.title.trim().toLowerCase();
        const nextCount = (counts.get(norm) ?? 0) + 1;
        counts.set(norm, nextCount);
        map.set(
          vol.key,
          nextCount > 1
            ? `${vol.title.trim()} (${nextCount})`
            : vol.title.trim(),
        );
      }
    }
    return map;
  }, [parsedManga]);

  async function handlePasteAndParse() {
    try {
      const clip = await navigator.clipboard.readText();
      if (clip && clip.trim()) {
        onChangeUrlInput(clip.trim());
        if (onParseUrl) {
          await onParseUrl(clip.trim());
        }
      }
    } catch {
      urlInputRef.current?.focus();
    }
  }

  function toggleImportVolume(key: string, shiftKey: boolean) {
    setSelectedImportKeys((current) => {
      const next = new Set(current);
      const shouldSelect = !next.has(key);

      if (shiftKey && lastClickedKeyRef.current && parsedManga) {
        const flatKeys = allImportVolumesFlat.map((v) => v.key);
        const startIdx = flatKeys.indexOf(lastClickedKeyRef.current);
        const endIdx = flatKeys.indexOf(key);
        if (startIdx !== -1 && endIdx !== -1) {
          const [lo, hi] =
            startIdx <= endIdx ? [startIdx, endIdx] : [endIdx, startIdx];
          for (let i = lo; i <= hi; i += 1) {
            if (shouldSelect) {
              next.add(flatKeys[i]);
            } else {
              next.delete(flatKeys[i]);
            }
          }
          lastClickedKeyRef.current = key;
          return next;
        }
      }

      if (shouldSelect) {
        next.add(key);
      } else {
        next.delete(key);
      }
      lastClickedKeyRef.current = key;
      return next;
    });
  }

  function selectUndownloadedImportVolumes() {
    const next = new Set<string>();
    for (const vol of allImportVolumesFlat) {
      if (!vol.alreadyDownloaded && !vol.alreadyQueued) {
        next.add(vol.key);
      }
    }
    setSelectedImportKeys(next);
  }

  function selectAllImportVolumes() {
    setSelectedImportKeys(new Set(allImportVolumesFlat.map((v) => v.key)));
  }

  function invertImportVolumes() {
    setSelectedImportKeys((current) => {
      const next = new Set<string>();
      for (const vol of allImportVolumesFlat) {
        if (!current.has(vol.key)) {
          next.add(vol.key);
        }
      }
      return next;
    });
  }

  function toggleSectionVolumes(volumes: ParsedMangaVolume[]) {
    const allChecked =
      volumes.length > 0 &&
      volumes.every((v) => selectedImportKeys.has(v.key));
    setSelectedImportKeys((current) => {
      const next = new Set(current);
      for (const v of volumes) {
        if (allChecked) {
          next.delete(v.key);
        } else {
          next.add(v.key);
        }
      }
      return next;
    });
  }

  async function handleConfirmImport() {
    if (!parsedManga || !onImportParsedManga) {
      return;
    }
    const selectedKeys = Array.from(selectedImportKeys);
    const ok = await onImportParsedManga({
      selectedVolumeKeys: selectedKeys,
      addToFavorites,
      customLocation: customLocation.trim() || parsedManga.location,
    });
    if (ok && selectedKeys.length > 0) {
      onSwitchToTasksTab();
    }
  }

  const canConfirmImport =
    Boolean(parsedManga) &&
    !isWorking &&
    !isParsingUrl &&
    (addToFavorites || selectedImportKeys.size > 0);

  return (
    <div className="update-tab-panel update-import-panel">
      <form
        className="update-import-url-bar"
        onSubmit={(event) => {
          event.preventDefault();
          if (onParseUrl && urlInput.trim()) {
            void onParseUrl(urlInput);
          }
        }}
      >
        <label className="search-field compact update-import-url-field">
          <Link2 size={15} aria-hidden="true" />
          <input
            ref={urlInputRef}
            type="text"
            value={urlInput}
            placeholder="粘贴漫画详情页网址或源标识（如 https://www.copy4000.com/comic/... 或 cp:slug / mhg:id）"
            disabled={isParsingUrl || isWorking}
            onChange={(event) => onChangeUrlInput(event.target.value)}
          />
        </label>
        <button
          type="button"
          className="secondary-action"
          disabled={isParsingUrl || isWorking}
          onClick={() => void handlePasteAndParse()}
          title="从剪贴板粘贴网址并直接解析"
        >
          <ClipboardPaste size={14} aria-hidden="true" />
          粘贴并解析
        </button>
        <button
          type="submit"
          className="primary-action"
          disabled={isParsingUrl || isWorking || !urlInput.trim()}
        >
          {isParsingUrl ? "正在解析…" : "解析章节"}
        </button>
        {(parsedManga || urlInput) && onClearParsedManga && (
          <button
            type="button"
            className="secondary-action"
            disabled={isParsingUrl || isWorking}
            onClick={() => {
              onChangeUrlInput("");
              setImportFilterQuery("");
              onClearParsedManga();
            }}
          >
            清空
          </button>
        )}
      </form>

      {parseError && (
        <div className="update-import-error" role="alert">
          <AlertCircle size={15} aria-hidden="true" />
          <span style={{ flex: 1 }}>{parseError}</span>
          <button
            type="button"
            className="secondary-action compact"
            onClick={onOpenNetworkDiagnostics}
          >
            <Globe size={13} aria-hidden="true" />
            检测代理与出口
          </button>
        </div>
      )}

      {!parsedManga ? (
        <div className="update-empty-state update-import-empty muted">
          <Link2 size={18} aria-hidden="true" />
          <div>
            <p style={{ margin: "0 0 4px", color: "var(--ink)" }}>
              粘贴漫画详情页链接，即可直接解析全部章节、加入追更收藏并静默下载入库
            </p>
            <span>支持站点：{SUPPORTED_SOURCES_SUMMARY}</span>
          </div>
        </div>
      ) : (
        <div className="update-import-result">
          <div className="update-import-meta-card">
            {parsedManga.coverDataUrl && (
              <img
                className="update-import-cover-thumb"
                src={parsedManga.coverDataUrl}
                alt=""
              />
            )}
            <div className="update-import-meta-body">
              <div className="update-import-meta-main">
                <span className="update-source-tag">
                  {parsedManga.sourceLabel}
                </span>
                <strong className="update-import-manga-title">
                  {parsedManga.name}
                </strong>
                {parsedManga.finished !== undefined &&
                  parsedManga.finished !== null && (
                    <span
                      className={
                        parsedManga.finished
                          ? "update-task-badge done"
                          : "update-task-badge active"
                      }
                    >
                      {parsedManga.finished ? "已完结" : "连载中"}
                    </span>
                  )}
                {parsedManga.alreadyInFavorites && (
                  <span className="update-task-badge done">已在追更库</span>
                )}
                {parsedManga.authors.length > 0 && (
                  <span className="muted" style={{ fontSize: "12px" }}>
                    作者：{parsedManga.authors.join(" / ")}
                  </span>
                )}
              </div>
              <div className="update-import-meta-sub muted">
                <label className="update-import-location-field">
                  <span>保存目录：</span>
                  <input
                    type="text"
                    value={customLocation}
                    aria-label="保存目录"
                    disabled={isWorking}
                    onChange={(event) =>
                      setCustomLocation(event.target.value)
                    }
                  />
                </label>
                <span>
                  共 {parsedManga.totalChapters} 话 · 本地已有{" "}
                  {parsedManga.downloadedChapters} 话 · 已勾选{" "}
                  <strong style={{ color: "var(--accent)" }}>
                    {selectedImportKeys.size}
                  </strong>{" "}
                  话
                </span>
              </div>
            </div>
          </div>

          {(parsedManga.dedupeMatch &&
            parsedManga.dedupeMatch.status !== "new" &&
            !parsedManga.alreadyInFavorites) ||
          ((parsedManga.similarMatches?.length ?? 0) > 0 &&
            !parsedManga.alreadyInFavorites) ? (
            <div className="update-import-dedupe-banner" role="status">
              <AlertTriangle size={15} aria-hidden="true" />
              <span style={{ flex: 1 }}>
                {parsedManga.dedupeMatch &&
                parsedManga.dedupeMatch.status !== "new" ? (
                  <>
                    <strong>
                      {parsedManga.dedupeMatch.status === "inQueue"
                        ? "检测到该漫画已在下载队列中"
                        : parsedManga.dedupeMatch.status === "inLibrary"
                          ? "检测到书库中已有同书（可能是跨站同书）"
                          : "检测到书库中存在高度相似漫画"}
                    </strong>
                    {parsedManga.dedupeMatch.matchedTitle
                      ? `：《${parsedManga.dedupeMatch.matchedTitle}》`
                      : ""}
                    {parsedManga.dedupeMatch.matchedChapterCount > 0
                      ? `（本地已有 ${parsedManga.dedupeMatch.matchedChapterCount} 话）`
                      : ""}
                    {parsedManga.dedupeMatch.reason
                      ? ` · ${parsedManga.dedupeMatch.reason}`
                      : ""}
                  </>
                ) : (
                  <>
                    <strong>书库中已有名字类似的漫画：</strong>
                    {(parsedManga.similarMatches ?? [])
                      .slice(0, 3)
                      .map(
                        (m) =>
                          `《${m.title}》${m.chapterCount > 0 ? `（${m.chapterCount}话）` : ""}`,
                      )
                      .join("、")}
                  </>
                )}
              </span>
              {onOpenMangaByLocation &&
                (parsedManga.dedupeMatch?.matchedLocation ||
                  parsedManga.similarMatches?.[0]?.location) && (
                  <button
                    type="button"
                    className="secondary-action compact-action"
                    onClick={() =>
                      onOpenMangaByLocation(
                        (parsedManga.dedupeMatch?.matchedLocation ||
                          parsedManga.similarMatches?.[0]?.location)!,
                        parsedManga.dedupeMatch?.matchedUri ??
                          parsedManga.similarMatches?.[0]?.uri ??
                          undefined,
                      )
                    }
                  >
                    <BookOpen size={13} aria-hidden="true" />
                    查看书库已有
                  </button>
                )}
            </div>
          ) : null}

          <div className="update-list-toolbar update-import-toolbar">
            <label className="search-field compact">
              <Search size={14} aria-hidden="true" />
              <input
                type="search"
                value={importFilterQuery}
                placeholder="筛选章节标题…"
                onChange={(event) => setImportFilterQuery(event.target.value)}
              />
            </label>
            <div className="update-import-quick-btns">
              <button
                type="button"
                className="secondary-action"
                onClick={() => setReverseChapters((v) => !v)}
                title="切换章节列表显示顺序"
              >
                <ArrowDownUp size={13} aria-hidden="true" />
                {reverseChapters ? "倒序显示" : "正序显示"}
              </button>
              <button
                type="button"
                className="secondary-action"
                onClick={selectUndownloadedImportVolumes}
              >
                全选未下载
              </button>
              <button
                type="button"
                className="secondary-action"
                onClick={selectAllImportVolumes}
              >
                全选
              </button>
              <button
                type="button"
                className="secondary-action"
                onClick={invertImportVolumes}
              >
                反选
              </button>
              <button
                type="button"
                className="secondary-action"
                onClick={() => setSelectedImportKeys(new Set())}
              >
                不选
              </button>
            </div>
          </div>

          <div className="update-import-sections">
            {parsedManga.sections.map((section, secIndex) => {
              const q = importFilterQuery.trim().toLowerCase();
              const filteredVols = q
                ? section.volumes.filter((v) =>
                    v.title.toLowerCase().includes(q),
                  )
                : section.volumes;
              const displayVols = reverseChapters
                ? [...filteredVols].reverse()
                : filteredVols;
              if (displayVols.length === 0) {
                return null;
              }
              const allSecSelected = displayVols.every((v) =>
                selectedImportKeys.has(v.key),
              );
              const sectionKey = `${section.name ?? "default"}-${secIndex}`;
              const visibleLimit = sectionVisibleLimits[sectionKey] ?? 200;
              const renderedVols =
                displayVols.length > visibleLimit
                  ? displayVols.slice(0, visibleLimit)
                  : displayVols;
              return (
                <div
                  key={sectionKey}
                  className="update-import-section"
                >
                  <div className="update-import-section-header">
                    <strong>
                      {section.name || "章节列表"} ({displayVols.length})
                    </strong>
                    <button
                      type="button"
                      className="text-action"
                      onClick={() => toggleSectionVolumes(displayVols)}
                    >
                      {allSecSelected ? "取消本组" : "全选本组"}
                    </button>
                  </div>
                  <div className="update-import-chapter-grid">
                    {renderedVols.map((vol) => {
                      const checked = selectedImportKeys.has(vol.key);
                      const displayTitle =
                        disambiguatedTitleMap.get(vol.key) || vol.title;
                      return (
                        <label
                          key={vol.key}
                          className={[
                            "update-import-chapter-pill",
                            checked ? "checked" : "",
                            vol.alreadyDownloaded ? "downloaded" : "",
                          ]
                            .filter(Boolean)
                            .join(" ")}
                          title={`${displayTitle}${
                            vol.alreadyDownloaded
                              ? "（本地已存在）"
                              : vol.alreadyQueued
                                ? "（已在下载队列中）"
                                : "（按住 Shift 点击可连选区间）"
                          }`}
                          onClick={(event) => {
                            event.preventDefault();
                            toggleImportVolume(vol.key, event.shiftKey);
                          }}
                        >
                          <input
                            type="checkbox"
                            checked={checked}
                            readOnly
                          />
                          <span className="update-import-chapter-text">
                            {displayTitle}
                          </span>
                          {vol.alreadyDownloaded ? (
                            <span className="update-import-mini-tag done">
                              已存
                            </span>
                          ) : vol.alreadyQueued ? (
                            <span className="update-import-mini-tag active">
                              队列
                            </span>
                          ) : null}
                        </label>
                      );
                    })}
                  </div>
                  {displayVols.length > visibleLimit && (
                    <div className="list-chunk-footer">
                      <span className="muted">
                        已显示 {renderedVols.length} / {displayVols.length} 话
                      </span>
                      <div className="list-chunk-actions">
                        <button
                          type="button"
                          className="secondary-action compact-action"
                          onClick={() =>
                            setSectionVisibleLimits((prev) => ({
                              ...prev,
                              [sectionKey]: (prev[sectionKey] ?? 200) + 200,
                            }))
                          }
                        >
                          加载更多 (+200 话)
                        </button>
                        <button
                          type="button"
                          className="secondary-action compact-action"
                          onClick={() =>
                            setSectionVisibleLimits((prev) => ({
                              ...prev,
                              [sectionKey]: displayVols.length,
                            }))
                          }
                        >
                          展开全部 ({displayVols.length} 话)
                        </button>
                      </div>
                    </div>
                  )}
                </div>
              );
            })}
          </div>

          <div className="update-import-submit-bar">
            <div className="update-import-submit-options">
              <label className="update-checkbox">
                <input
                  type="checkbox"
                  checked={addToFavorites}
                  disabled={isWorking}
                  onChange={(event) =>
                    setAddToFavorites(event.target.checked)
                  }
                />
                <span>
                  {parsedManga.alreadyInFavorites
                    ? "同步更新连载追更目录"
                    : "同时加入连载追更收藏"}
                </span>
              </label>
              <label className="update-checkbox">
                <input
                  type="checkbox"
                  checked={saveWebpDirectly}
                  disabled={isWorking || !overviewAvailable}
                  onChange={(event) =>
                    onToggleWebpOriginal(event.target.checked)
                  }
                />
                <span>直存 WebP 原图</span>
              </label>
            </div>
            <button
              type="button"
              className="primary-action"
              disabled={!canConfirmImport}
              onClick={() => void handleConfirmImport()}
            >
              <HardDriveDownload size={15} aria-hidden="true" />
              {selectedImportKeys.size > 0
                ? `导入并开始下载（${selectedImportKeys.size} 话）`
                : "仅加入追更收藏（不下载章节）"}
            </button>
          </div>
        </div>
      )}
    </div>
  );
}
