import { useCallback, useEffect, useMemo, useRef, useState } from "react";
import {
  BarChart3,
  BookMarked,
  Bookmark,
  Clock,
  Play,
  RefreshCw,
  Tag,
  User,
  X,
} from "lucide-react";
import {
  shouldIgnoreModalEscape,
  useModalFocusTrap,
} from "../../hooks/useModalFocusTrap";
import { getReadingInsights, toAssetUrl } from "../../lib/api";
import type { ReadingHistoryEntry, ReadingInsights } from "../../lib/types";

export interface ReadingInsightsModalProps {
  isOpen: boolean;
  databasePath: string;
  onClose: () => void;
  onContinueReading?: (entry: ReadingHistoryEntry) => void;
  onFilterAuthor?: (author: string) => void;
  onFilterTag?: (tag: string) => void;
}

function shortDateLabel(rawDate: string): string {
  const parts = rawDate.trim().split(/[-/]/);
  if (parts.length >= 3) {
    return `${parts[1]}-${parts[2].slice(0, 2)}`;
  }
  return rawDate.slice(-5);
}

function formatReadingDuration(seconds?: number): string {
  const safe = Math.max(0, Math.round(seconds ?? 0));
  if (safe === 0) {
    return "0 分钟";
  }
  if (safe < 60) {
    return "< 1 分钟";
  }
  const totalMinutes = Math.round(safe / 60);
  if (totalMinutes < 60) {
    return `${totalMinutes} 分钟`;
  }
  const hours = Math.floor(totalMinutes / 60);
  const mins = totalMinutes % 60;
  return mins > 0 ? `${hours} 小时 ${mins} 分` : `${hours} 小时`;
}

export function ReadingInsightsModal({
  isOpen,
  databasePath,
  onClose,
  onContinueReading,
  onFilterAuthor,
  onFilterTag,
}: ReadingInsightsModalProps) {
  const [insights, setInsights] = useState<ReadingInsights | null>(null);
  const [isLoading, setIsLoading] = useState(false);
  const [error, setError] = useState<string | null>(null);
  const dialogRef = useRef<HTMLDivElement>(null);
  useModalFocusTrap(dialogRef, isOpen);

  const fetchInsights = useCallback(async () => {
    if (!databasePath || typeof getReadingInsights !== "function") {
      return;
    }
    setIsLoading(true);
    setError(null);
    try {
      const data = await getReadingInsights({ databasePath, limit: 60 });
      setInsights(data);
    } catch (cause) {
      setError(cause instanceof Error ? cause.message : String(cause));
    } finally {
      setIsLoading(false);
    }
  }, [databasePath]);

  useEffect(() => {
    if (!isOpen) {
      return;
    }
    let cancelled = false;
    setIsLoading(true);
    setError(null);
    void Promise.resolve(getReadingInsights({ databasePath, limit: 60 }))
      .then((data) => {
        if (!cancelled) {
          setInsights(data);
        }
      })
      .catch((cause) => {
        if (!cancelled) {
          setError(cause instanceof Error ? cause.message : String(cause));
        }
      })
      .finally(() => {
        if (!cancelled) {
          setIsLoading(false);
        }
      });
    return () => {
      cancelled = true;
    };
  }, [isOpen, databasePath]);

  useEffect(() => {
    if (!isOpen) {
      return;
    }
    function onKeyDown(event: KeyboardEvent) {
      if (!shouldIgnoreModalEscape(event)) {
        onClose();
      }
    }
    window.addEventListener("keydown", onKeyDown);
    return () => window.removeEventListener("keydown", onKeyDown);
  }, [isOpen, onClose]);

  const dailyBuckets = useMemo(() => {
    const raw = insights?.dailyActivity ?? [];
    return raw.slice(-14);
  }, [insights]);

  const maxDailyPages = useMemo(
    () => Math.max(1, ...dailyBuckets.map((b) => b.pagesRead)),
    [dailyBuckets],
  );

  const totalRecentPages = useMemo(
    () => dailyBuckets.reduce((sum, b) => sum + b.pagesRead, 0),
    [dailyBuckets],
  );

  const totalRecentChapters = useMemo(
    () => dailyBuckets.reduce((sum, b) => sum + b.chaptersTouched, 0),
    [dailyBuckets],
  );

  const totalRecentSeconds = useMemo(
    () => dailyBuckets.reduce((sum, b) => sum + (b.readingSeconds ?? 0), 0),
    [dailyBuckets],
  );

  const maxAuthorCount = useMemo(
    () => Math.max(1, ...(insights?.topAuthors ?? []).map((a) => a.comicCount)),
    [insights],
  );

  const maxTagCount = useMemo(
    () => Math.max(1, ...(insights?.topTags ?? []).map((t) => t.comicCount)),
    [insights],
  );

  if (!isOpen) {
    return null;
  }

  const chapterPct =
    insights && insights.totalChapters > 0
      ? Math.min(
          100,
          Math.round((insights.readChapters / insights.totalChapters) * 100),
        )
      : 0;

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
        className="modal-dialog insights-modal"
        role="dialog"
        aria-modal="true"
        tabIndex={-1}
        aria-labelledby="reading-insights-title"
      >
        <div className="modal-header">
          <div className="insights-header-title">
            <BarChart3 size={18} aria-hidden="true" />
            <h2 id="reading-insights-title">阅读统计与足迹</h2>
          </div>
          <div className="insights-header-actions">
            <button
              type="button"
              className="secondary-action compact-action"
              disabled={isLoading}
              onClick={() => void fetchInsights()}
            >
              <RefreshCw
                size={13}
                className={isLoading ? "spin-icon" : ""}
                aria-hidden="true"
              />
              <span>{isLoading ? "刷新中…" : "刷新"}</span>
            </button>
            <button
              type="button"
              className="icon-action"
              aria-label="关闭阅读统计"
              onClick={onClose}
            >
              <X size={16} />
            </button>
          </div>
        </div>

        {error && (
          <div className="update-import-error" role="alert">
            <span>{error}</span>
          </div>
        )}

        {isLoading && !insights ? (
          <div className="insights-empty muted">正在汇总书库阅读数据…</div>
        ) : insights ? (
          <div className="insights-body">
            {/* Overview KPI Cards */}
            <div className="insights-kpi-grid" aria-label="藏书概览指标">
              <div className="insights-kpi-card">
                <span className="muted">藏书总数</span>
                <strong data-testid="insights-total-comics">
                  {insights.totalComics}
                </strong>
                <span className="insights-kpi-sub muted">
                  收藏 {insights.favoritedComics} 部
                </span>
              </div>
              <div className="insights-kpi-card">
                <span className="muted">阅读进度分布</span>
                <strong data-testid="insights-reading-breakdown">
                  {insights.completedComics} / {insights.readingComics} /{" "}
                  {insights.unreadComics}
                </strong>
                <span className="insights-kpi-sub muted">
                  已读完 · 在读 · 未读
                </span>
              </div>
              <div className="insights-kpi-card">
                <span className="muted">章节阅读完成度</span>
                <strong data-testid="insights-chapters-progress">
                  {insights.readChapters} / {insights.totalChapters} 话
                </strong>
                <div className="insights-mini-bar" aria-hidden="true">
                  <div
                    className="insights-mini-bar-fill"
                    style={{ width: `${chapterPct}%` }}
                  />
                </div>
              </div>
              <div className="insights-kpi-card">
                <span className="muted">页级书签</span>
                <strong data-testid="insights-total-bookmarks">
                  {insights.totalBookmarks}
                </strong>
                <span className="insights-kpi-sub muted">
                  <Bookmark size={11} aria-hidden="true" /> 已标记精彩页
                </span>
              </div>
              <div className="insights-kpi-card">
                <span className="muted">累计阅读时长</span>
                <strong data-testid="insights-total-reading-time">
                  {formatReadingDuration(insights.totalReadingSeconds)}
                </strong>
                <span
                  className="insights-kpi-sub muted"
                  data-testid="insights-period-reading-time"
                >
                  近 7 天 {formatReadingDuration(insights.weekReadingSeconds)} · 30 天{" "}
                  {formatReadingDuration(insights.monthReadingSeconds)}
                </span>
              </div>
            </div>

            {/* Recent 14-day bar chart */}
            <section className="insights-section" aria-label="最近 14 天阅读趋势">
              <div className="insights-section-head">
                <h3>最近 14 天阅读页数</h3>
                <span className="muted insights-section-meta">
                  累计 {totalRecentPages} 页 · 涉及 {totalRecentChapters} 话
                  {totalRecentSeconds > 0
                    ? ` · 阅读 ${formatReadingDuration(totalRecentSeconds)}`
                    : ""}
                </span>
              </div>
              {dailyBuckets.length === 0 ? (
                <p className="muted insights-empty-inline">
                  近 14 天暂无阅读记录，打开漫画阅读后将自动记录趋势。
                </p>
              ) : (
                <div
                  className="insights-bar-chart"
                  role="img"
                  aria-label={`最近 ${dailyBuckets.length} 天累计阅读 ${totalRecentPages} 页`}
                >
                  {dailyBuckets.map((bucket) => {
                    const heightPct =
                      bucket.pagesRead > 0
                        ? Math.max(
                            8,
                            Math.round((bucket.pagesRead / maxDailyPages) * 100),
                          )
                        : 2;
                    const readingMins =
                      bucket.readingSeconds && bucket.readingSeconds > 0
                        ? Math.max(1, Math.round(bucket.readingSeconds / 60))
                        : 0;
                    const durationHint =
                      readingMins > 0 ? ` · ${readingMins} 分钟` : "";
                    return (
                      <div
                        key={bucket.date}
                        className="insights-bar-col"
                        title={`${bucket.date}：阅读 ${bucket.pagesRead} 页（${bucket.chaptersTouched} 话${durationHint}）`}
                      >
                        <span className="insights-bar-value muted">
                          {bucket.pagesRead > 0 ? bucket.pagesRead : ""}
                        </span>
                        <div className="insights-bar-track">
                          <div
                            className={
                              bucket.pagesRead > 0
                                ? "insights-bar-fill active"
                                : "insights-bar-fill"
                            }
                            style={{ height: `${heightPct}%` }}
                          />
                        </div>
                        <span className="insights-bar-date muted">
                          {shortDateLabel(bucket.date)}
                        </span>
                      </div>
                    );
                  })}
                </div>
              )}
            </section>

            {/* Top authors & top tags */}
            <div className="insights-rankings-grid">
              <section className="insights-section" aria-label="常读作者排行">
                <div className="insights-section-head">
                  <h3>
                    <User size={14} aria-hidden="true" />
                    <span>常读作者</span>
                  </h3>
                </div>
                {insights.topAuthors.length === 0 ? (
                  <p className="muted insights-empty-inline">暂无作者统计</p>
                ) : (
                  <ul className="insights-rank-list">
                    {insights.topAuthors.slice(0, 8).map((item) => {
                      const pct = Math.max(
                        8,
                        Math.round((item.comicCount / maxAuthorCount) * 100),
                      );
                      return (
                        <li key={item.author} className="insights-rank-item">
                          <div className="insights-rank-row">
                            {onFilterAuthor ? (
                              <button
                                type="button"
                                className="linkish-button insights-rank-name"
                                onClick={() => onFilterAuthor(item.author)}
                              >
                                {item.author}
                              </button>
                            ) : (
                              <span className="insights-rank-name">
                                {item.author}
                              </span>
                            )}
                            <span className="muted insights-rank-count">
                              已读 {item.readComicCount} / {item.comicCount} 部
                            </span>
                          </div>
                          <div className="insights-mini-bar" aria-hidden="true">
                            <div
                              className="insights-mini-bar-fill"
                              style={{ width: `${pct}%` }}
                            />
                          </div>
                        </li>
                      );
                    })}
                  </ul>
                )}
              </section>

              <section className="insights-section" aria-label="高频题材标签">
                <div className="insights-section-head">
                  <h3>
                    <Tag size={14} aria-hidden="true" />
                    <span>高频题材</span>
                  </h3>
                </div>
                {insights.topTags.length === 0 ? (
                  <p className="muted insights-empty-inline">暂无标签统计</p>
                ) : (
                  <ul className="insights-rank-list">
                    {insights.topTags.slice(0, 8).map((item) => {
                      const pct = Math.max(
                        8,
                        Math.round((item.comicCount / maxTagCount) * 100),
                      );
                      return (
                        <li key={item.tag} className="insights-rank-item">
                          <div className="insights-rank-row">
                            {onFilterTag ? (
                              <button
                                type="button"
                                className="linkish-button insights-rank-name"
                                onClick={() => onFilterTag(item.tag)}
                              >
                                {item.tag}
                              </button>
                            ) : (
                              <span className="insights-rank-name">
                                {item.tag}
                              </span>
                            )}
                            <span className="muted insights-rank-count">
                              {item.comicCount} 部
                            </span>
                          </div>
                          <div className="insights-mini-bar" aria-hidden="true">
                            <div
                              className="insights-mini-bar-fill"
                              style={{ width: `${pct}%` }}
                            />
                          </div>
                        </li>
                      );
                    })}
                  </ul>
                )}
              </section>
            </div>

            {/* Complete Reading History Timeline */}
            <section className="insights-section" aria-label="阅读历史时间线">
              <div className="insights-section-head">
                <h3>
                  <Clock size={14} aria-hidden="true" />
                  <span>阅读历史时间线</span>
                </h3>
                <span className="muted insights-section-meta">
                  共 {insights.recentHistory.length} 条记录
                </span>
              </div>
              {insights.recentHistory.length === 0 ? (
                <p className="muted insights-empty-inline">
                  还没有阅读足迹，开始阅读漫画后将按时间顺序展示在这里。
                </p>
              ) : (
                <ul className="insights-history-list">
                  {insights.recentHistory.map((entry) => {
                    const displayPage = entry.pageIndex + 1;
                    const pageInfo =
                      entry.totalPages > 0
                        ? `第 ${displayPage} / ${entry.totalPages} 页`
                        : `第 ${displayPage} 页`;
                    return (
                      <li key={entry.id} className="insights-history-row">
                        <div className="insights-history-thumb">
                          {entry.coverPath ? (
                            <img
                              src={toAssetUrl(entry.coverPath)}
                              alt=""
                              loading="lazy"
                            />
                          ) : (
                            <BookMarked size={18} aria-hidden="true" />
                          )}
                        </div>
                        <div className="insights-history-info">
                          <strong className="insights-history-title">
                            {entry.comicName}
                          </strong>
                          <span className="insights-history-sub muted">
                            {entry.chapterTitle} · {pageInfo}
                          </span>
                          <span className="insights-history-time muted">
                            {entry.readAt}
                          </span>
                        </div>
                        {onContinueReading && (
                          <button
                            type="button"
                            className="secondary-action compact-action insights-continue-btn"
                            aria-label={`续读 ${entry.comicName} ${entry.chapterTitle}`}
                            onClick={() => onContinueReading(entry)}
                          >
                            <Play size={12} fill="currentColor" aria-hidden="true" />
                            <span>一键续读</span>
                          </button>
                        )}
                      </li>
                    );
                  })}
                </ul>
              )}
            </section>
          </div>
        ) : null}

        <div className="modal-actions">
          <button type="button" className="primary-action" onClick={onClose}>
            完成
          </button>
        </div>
      </div>
    </div>
  );
}
