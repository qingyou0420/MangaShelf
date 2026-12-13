import { cleanup, render, screen, waitFor } from "@testing-library/react";
import userEvent from "@testing-library/user-event";
import { afterEach, beforeEach, describe, expect, it, vi } from "vitest";
import { getReadingInsights } from "../../lib/api";
import type { ReadingInsights } from "../../lib/types";
import { ReadingInsightsModal } from "./ReadingInsightsModal";

vi.mock("@tauri-apps/api/core", () => ({
  convertFileSrc: (path: string) => `asset://${path}`,
  invoke: vi.fn(),
}));

vi.mock("../../lib/api", async (importOriginal) => ({
  ...(await importOriginal<typeof import("../../lib/api")>()),
  getReadingInsights: vi.fn(),
}));

const getReadingInsightsMock = vi.mocked(getReadingInsights);

const sampleInsights: ReadingInsights = {
  totalComics: 128,
  completedComics: 24,
  readingComics: 19,
  unreadComics: 85,
  favoritedComics: 31,
  totalChapters: 4200,
  readChapters: 1260,
  totalBookmarks: 14,
  totalReadingSeconds: 7800,
  weekReadingSeconds: 2700,
  monthReadingSeconds: 5400,
  recentHistory: [
    {
      id: 901,
      comicId: "cp:meigongfan",
      comicName: "迷宫饭",
      coverPath: "E:\\书架\\迷宫饭\\cover.jpg",
      chapterId: "cp:meigongfan::第42话",
      chapterTitle: "第42话",
      pageIndex: 11,
      totalPages: 24,
      readAt: "2026-12-03 21:30:00",
    },
  ],
  topAuthors: [
    { author: "九井谅子", comicCount: 4, readComicCount: 3 },
    { author: "藤本树", comicCount: 3, readComicCount: 2 },
  ],
  topTags: [
    { tag: "奇幻", comicCount: 42 },
    { tag: "美食", comicCount: 18 },
  ],
  dailyActivity: [
    { date: "2026-12-02", chaptersTouched: 3, pagesRead: 68, readingSeconds: 900 },
    { date: "2026-12-03", chaptersTouched: 5, pagesRead: 112, readingSeconds: 1800 },
  ],
};

describe("ReadingInsightsModal", () => {
  beforeEach(() => {
    getReadingInsightsMock.mockReset();
    getReadingInsightsMock.mockResolvedValue(sampleInsights);
  });

  afterEach(() => {
    cleanup();
  });

  it("renders KPI overview, 14-day activity chart, rankings, and jumps directly to resume history entry", async () => {
    const user = userEvent.setup();
    const onClose = vi.fn();
    const onContinueReading = vi.fn();
    const onFilterAuthor = vi.fn();
    const onFilterTag = vi.fn();

    render(
      <ReadingInsightsModal
        isOpen
        databasePath={"E:\\书架\\manga-library.sqlite"}
        onClose={onClose}
        onContinueReading={onContinueReading}
        onFilterAuthor={onFilterAuthor}
        onFilterTag={onFilterTag}
      />,
    );

    await waitFor(() => {
      expect(getReadingInsightsMock).toHaveBeenCalledWith({
        databasePath: "E:\\书架\\manga-library.sqlite",
        limit: 60,
      });
    });

    expect(screen.getByTestId("insights-total-comics")).toHaveTextContent("128");
    expect(screen.getByTestId("insights-reading-breakdown")).toHaveTextContent(
      "24 / 19 / 85",
    );
    expect(screen.getByTestId("insights-chapters-progress")).toHaveTextContent(
      "1260 / 4200 话",
    );
    expect(screen.getByTestId("insights-total-bookmarks")).toHaveTextContent("14");
    expect(screen.getByTestId("insights-total-reading-time")).toHaveTextContent(
      "2 小时 10 分",
    );
    expect(screen.getByTestId("insights-period-reading-time")).toHaveTextContent(
      "近 7 天 45 分钟 · 30 天 1 小时 30 分",
    );
    expect(screen.getByText(/累计 180 页 · 涉及 8 话/)).toBeInTheDocument();
    expect(
      screen.getByTitle("2026-12-03：阅读 112 页（5 话 · 30 分钟）"),
    ).toBeInTheDocument();

    // Click author and tag ranking filters
    await user.click(screen.getByRole("button", { name: "九井谅子" }));
    expect(onFilterAuthor).toHaveBeenCalledWith("九井谅子");

    await user.click(screen.getByRole("button", { name: "美食" }));
    expect(onFilterTag).toHaveBeenCalledWith("美食");

    // Click one-click continue reading on timeline entry
    await user.click(
      screen.getByRole("button", { name: "续读 迷宫饭 第42话" }),
    );
    expect(onContinueReading).toHaveBeenCalledWith(
      sampleInsights.recentHistory[0],
    );
  });
});
