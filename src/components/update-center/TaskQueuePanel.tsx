import { useEffect, useMemo, useState } from "react";
import { ArrowUpToLine, BookOpen, Clock, Trash2, X } from "lucide-react";
import { formatSourceLabel } from "../../lib/sources";
import type { MangaConTaskItem } from "../../lib/types";

const TASK_CHUNK_SIZE = 80;

interface TaskQueuePanelProps {
  recentTasks: MangaConTaskItem[];
  activeDownloadingTaskId?: number | null;
  isProcessRunning: boolean;
  isWorking?: boolean;
  pausedSources: string[];
  onOpenMangaByLocation?: (mangaLocation: string, uri?: string) => void;
  onPrioritizeManga?: (uri: string, mangaLocation: string) => void;
  onCancelTask?: (taskId: number, label: string) => void;
  onCancelMangaTasks?: (uri: string, mangaLocation: string) => void;
}

function formatTaskStatus(status: "active" | "failed" | "finished"): {
  label: string;
  tone: string;
} {
  switch (status) {
    case "finished":
      return { label: "已完成", tone: "done" };
    case "failed":
      return { label: "失败", tone: "error" };
    default:
      return { label: "进行中", tone: "active" };
  }
}

export function TaskQueuePanel({
  recentTasks,
  activeDownloadingTaskId,
  isProcessRunning,
  isWorking = false,
  pausedSources,
  onOpenMangaByLocation,
  onPrioritizeManga,
  onCancelTask,
  onCancelMangaTasks,
}: TaskQueuePanelProps) {
  const [visibleLimit, setVisibleLimit] = useState(TASK_CHUNK_SIZE);

  useEffect(() => {
    if (recentTasks.length <= TASK_CHUNK_SIZE && visibleLimit !== TASK_CHUNK_SIZE) {
      setVisibleLimit(TASK_CHUNK_SIZE);
    }
  }, [recentTasks.length, visibleLimit]);

  const { activeCountByUri, firstActiveTaskIdByUri } = useMemo(() => {
    const counts = new Map<string, number>();
    const firstIds = new Map<string, number>();
    for (const t of recentTasks) {
      if (t.status === "active") {
        counts.set(t.uri, (counts.get(t.uri) ?? 0) + 1);
        if (!firstIds.has(t.uri)) {
          firstIds.set(t.uri, t.taskId);
        }
      }
    }
    return { activeCountByUri: counts, firstActiveTaskIdByUri: firstIds };
  }, [recentTasks]);

  const renderedTasks =
    recentTasks.length > visibleLimit
      ? recentTasks.slice(0, visibleLimit)
      : recentTasks;

  return (
    <div className="update-tab-panel">
      {recentTasks.length === 0 ? (
        <div className="update-empty-state muted">
          <Clock size={18} aria-hidden="true" />
          <span>当前任务队列为空。</span>
        </div>
      ) : (
        <>
          <ul className="update-item-list">
            {renderedTasks.map((task) => {
              const baseBadge = formatTaskStatus(task.status);
              const sourcePrefix = task.uri.split(":")[0]?.trim() ?? "";
              const isSourceDeferred =
                task.status === "active" && pausedSources.includes(sourcePrefix);
              const donePages = task.downloadedPages ?? 0;
              const totalPages = task.totalPages ?? 0;
              const progressPct =
                task.status === "active" && totalPages > 0
                  ? Math.min(100, Math.round((donePages / totalPages) * 100))
                  : null;
              const isFirstActiveOfManga =
                task.status === "active" &&
                firstActiveTaskIdByUri.get(task.uri) === task.taskId;
              const mangaActiveCount = activeCountByUri.get(task.uri) ?? 0;

            let badgeLabel = baseBadge.label;
            let badgeTone = baseBadge.tone;
            if (task.status === "active") {
              if (totalPages > 0) {
                badgeLabel = `下载中 ${donePages}/${totalPages} 页 (${progressPct}%)`;
              } else if (donePages > 0 && !isSourceDeferred) {
                badgeLabel = `进行中 · 已存 ${donePages} 页`;
              } else if (
                activeDownloadingTaskId === task.taskId &&
                isProcessRunning
              ) {
                badgeLabel = "正在解析图片…";
              } else if (isSourceDeferred) {
                badgeLabel = "源受阻·已暂缓";
                badgeTone = "deferred";
              } else if (isProcessRunning) {
                badgeLabel = "排队等待中";
              } else {
                badgeLabel = "待继续";
              }
            }

            return (
              <li key={task.taskId} className="update-item-row">
                <div className="update-item-label">
                  <span className={`update-task-badge ${badgeTone}`}>
                    {badgeLabel}
                  </span>
                  <strong className="update-item-manga">
                    {task.mangaLocation}
                  </strong>
                  <span className="update-item-chapter">
                    {task.chapterTitle}
                  </span>
                </div>
                <div className="update-task-right">
                  {progressPct !== null && (
                    <div
                      className="update-task-progress-track"
                      aria-label={`下载进度 ${progressPct}%`}
                    >
                      <div
                        className="update-task-progress-fill"
                        style={{ width: `${progressPct}%` }}
                      />
                    </div>
                  )}
                  <span className="update-item-folder muted">
                    {formatSourceLabel(task.uri, "compact") ?? "图源"}
                  </span>
                  {task.status === "active" &&
                    isFirstActiveOfManga &&
                    onPrioritizeManga && (
                      <button
                        type="button"
                        className="secondary-action compact-action task-queue-ctrl-btn"
                        disabled={isWorking}
                        title={`将《${task.mangaLocation}》的所有排队章节移至队列最前`}
                        onClick={() =>
                          onPrioritizeManga(task.uri, task.mangaLocation)
                        }
                      >
                        <ArrowUpToLine size={13} aria-hidden="true" />
                        <span>置顶</span>
                      </button>
                    )}
                  {task.status === "active" &&
                    isFirstActiveOfManga &&
                    mangaActiveCount > 1 &&
                    onCancelMangaTasks && (
                      <button
                        type="button"
                        className="secondary-action compact-action task-queue-ctrl-btn danger"
                        disabled={isWorking}
                        title={`取消《${task.mangaLocation}》全部 ${mangaActiveCount} 个排队任务`}
                        onClick={() =>
                          onCancelMangaTasks(task.uri, task.mangaLocation)
                        }
                      >
                        <Trash2 size={12} aria-hidden="true" />
                        <span>取消本书</span>
                      </button>
                    )}
                  {task.status === "active" && onCancelTask && (
                    <button
                      type="button"
                      className="icon-action task-cancel-btn"
                      disabled={isWorking}
                      aria-label={`取消任务 ${task.mangaLocation} ${task.chapterTitle}`}
                      title={`取消此章节下载任务：${task.chapterTitle}`}
                      onClick={() =>
                        onCancelTask(
                          task.taskId,
                          `${task.mangaLocation} · ${task.chapterTitle}`,
                        )
                      }
                    >
                      <X size={13} aria-hidden="true" />
                    </button>
                  )}
                  {onOpenMangaByLocation && (
                    <button
                      type="button"
                      className="secondary-action compact-action task-open-manga-btn"
                      title={`在书架中打开《${task.mangaLocation}》`}
                      onClick={() =>
                        onOpenMangaByLocation(task.mangaLocation, task.uri)
                      }
                    >
                      <BookOpen size={13} aria-hidden="true" />
                      <span>查看</span>
                    </button>
                  )}
                </div>
              </li>
            );
          })}
          </ul>
          {recentTasks.length > visibleLimit && (
            <div className="list-chunk-footer">
              <span className="muted">
                已显示 {renderedTasks.length} / {recentTasks.length} 条任务
              </span>
              <div className="list-chunk-actions">
                <button
                  type="button"
                  className="secondary-action compact-action"
                  onClick={() =>
                    setVisibleLimit((prev) => prev + TASK_CHUNK_SIZE)
                  }
                >
                  加载更多 (+{TASK_CHUNK_SIZE} 条)
                </button>
                <button
                  type="button"
                  className="secondary-action compact-action"
                  onClick={() => setVisibleLimit(recentTasks.length)}
                >
                  展开全部 ({recentTasks.length} 条)
                </button>
              </div>
            </div>
          )}
        </>
      )}
    </div>
  );
}
