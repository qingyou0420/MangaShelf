import { cleanup, fireEvent, render, screen, waitFor, within } from "@testing-library/react";
import userEvent from "@testing-library/user-event";
import { afterEach, describe, expect, it, vi } from "vitest";
import type { LibraryComic, LocalChapter } from "../../lib/types";
import { SERIES_CHAPTER_SORT_DESC_KEY, SeriesView } from "./SeriesView";

vi.mock("@tauri-apps/api/core", () => ({
  convertFileSrc: (path: string) => `asset://${path}`,
}));

const comic: LibraryComic = {
  id: "local:a",
  name: "已匹配书",
  location: "已匹配书",
  tags: ["标签"],
  author: "作者",
  chapterCount: 2,
  imageCount: 20,
  readProgressPage: 3,
  lastReadChapterId: "local:a::第01话",
  lastReadChapterTitle: "第01话",
  lastReadAt: "2026-08-17 12:00:00",
  scanStatus: "matched",
  localPath: "E:\\书架\\已匹配书",
  favorited: false,
  readingDirection: "ltr",
  fitMode: "contain",
};

const chapters: LocalChapter[] = [
  {
    id: "local:a::第01话",
    comicId: "local:a",
    title: "第01话",
    path: "E:\\书架\\已匹配书\\第01话",
    ordinal: 1,
    pageCount: 10,
    readProgressPage: 3,
    specialKind: "regular",
  },
  {
    id: "local:a::第02话",
    comicId: "local:a",
    title: "第02话",
    path: "E:\\书架\\已匹配书\\第02话",
    ordinal: 2,
    pageCount: 10,
    readProgressPage: 0,
    specialKind: "regular",
  },
];

afterEach(() => {
  window.localStorage.removeItem(SERIES_CHAPTER_SORT_DESC_KEY);
  cleanup();
});

describe("SeriesView", () => {
  it("shows metadata, defaults to reverse chapter order (latest first), and toggles sort order", async () => {
    const user = userEvent.setup();
    const onRead = vi.fn();
    const onBack = vi.fn();
    render(
      <SeriesView
        comic={comic}
        chapters={chapters}
        onBack={onBack}
        onRead={onRead}
      />,
    );

    expect(screen.getByRole("heading", { name: "已匹配书" })).toBeInTheDocument();
    expect(screen.getByText("作者")).toBeInTheDocument();
    expect(screen.getByText(/上次读到 第01话/)).toBeInTheDocument();

    // Default sort is descending: 第02话 before 第01话
    const list = screen.getByRole("list");
    const itemsDesc = within(list).getAllByRole("button");
    expect(itemsDesc[0]).toHaveTextContent("第02话");
    expect(itemsDesc[1]).toHaveTextContent("第01话");

    // Toggle to ascending: 第01话 before 第02话
    const sortBtn = screen.getByRole("button", { name: /章节排序/ });
    expect(sortBtn).toHaveTextContent("话数倒序 ↓");
    await user.click(sortBtn);
    expect(sortBtn).toHaveTextContent("话数正序 ↑");
    const itemsAsc = within(list).getAllByRole("button");
    expect(itemsAsc[0]).toHaveTextContent("第01话");
    expect(itemsAsc[1]).toHaveTextContent("第02话");

    await user.click(screen.getByRole("button", { name: "继续阅读" }));
    expect(onRead).toHaveBeenCalledWith(comic);

    await user.click(screen.getByRole("button", { name: /第02话/ }));
    expect(onRead).toHaveBeenLastCalledWith(comic, chapters[1]);

    await user.click(screen.getByRole("button", { name: "返回" }));
    expect(onBack).toHaveBeenCalled();
  });

  it("filters chapters by kind", async () => {
    const user = userEvent.setup();
    render(
      <SeriesView
        comic={comic}
        chapters={[
          ...chapters,
          {
            id: "local:a::第01卷",
            comicId: "local:a",
            title: "第01卷",
            path: "E:\\书架\\已匹配书\\第01卷",
            ordinal: 1,
            pageCount: 80,
            readProgressPage: 0,
            specialKind: "volume",
          },
        ]}
      />,
    );

    expect(screen.getByRole("button", { name: /第01卷/ })).toBeInTheDocument();
    await user.click(screen.getByLabelText("章节类型"));
    await user.click(screen.getByRole("option", { name: "卷" }));
    expect(screen.getByRole("button", { name: /第01卷/ })).toBeInTheDocument();
    expect(screen.queryByRole("button", { name: /第01话/ })).not.toBeInTheDocument();
  });

  it("shows update badge on newly updated chapters and falls back to shelfUpdateNote count", () => {
    const { rerender } = render(
      <SeriesView
        comic={{ ...comic, shelfUpdateNote: "更新了1话" }}
        chapters={[
          { ...chapters[0], isUpdated: false },
          { ...chapters[1], isUpdated: true },
        ]}
      />,
    );

    const ch2Btn = screen.getByRole("button", { name: /第02话/ });
    const ch1Btn = screen.getByRole("button", { name: /第01话/ });
    expect(within(ch2Btn).getByTestId("chapter-update-badge")).toHaveTextContent("新");
    expect(within(ch1Btn).queryByTestId("chapter-update-badge")).not.toBeInTheDocument();

    // Even when isUpdated is not yet populated in chapters, shelfUpdateNote="更新了1话" highlights the latest unread chapter
    rerender(
      <SeriesView
        comic={{ ...comic, shelfUpdateNote: "更新了1话" }}
        chapters={chapters}
      />,
    );
    expect(
      within(screen.getByRole("button", { name: /第02话/ })).getByTestId(
        "chapter-update-badge",
      ),
    ).toHaveTextContent("新");
  });

  it("triggers single-comic remote update check and displays source platform", async () => {
    const user = userEvent.setup();
    const onCheckSingleUpdate = vi.fn().mockResolvedValue(undefined);
    render(
      <SeriesView
        comic={{ ...comic, id: "mhg:49599" }}
        chapters={chapters}
        onCheckSingleUpdate={onCheckSingleUpdate}
      />,
    );

    expect(screen.getByText(/漫画柜 · 2 话/)).toBeInTheDocument();
    const checkBtn = screen.getByRole("button", { name: "检测更新" });
    await user.click(checkBtn);
    expect(onCheckSingleUpdate).toHaveBeenCalledTimes(1);
  });

  it("displays sourceUri platform & seriesStatus badge, quick jump buttons, and markReadUpTo action", async () => {
    const user = userEvent.setup();
    const onRead = vi.fn();
    const onMarkReadUpTo = vi.fn();
    const completedLocalComic: LibraryComic = {
      ...comic,
      id: "local:e:/书架/已匹配书",
      sourceUri: "cp:yipipei",
      seriesStatus: "completed",
    };

    render(
      <SeriesView
        comic={completedLocalComic}
        chapters={chapters}
        onRead={onRead}
        onMarkReadUpTo={onMarkReadUpTo}
      />,
    );

    expect(screen.getByText(/拷贝漫画 · 2 话/)).toBeInTheDocument();
    expect(screen.getByTestId("series-status-badge")).toHaveTextContent("已完结");

    await user.click(screen.getByRole("button", { name: "读首话" }));
    expect(onRead).toHaveBeenCalledWith(completedLocalComic, chapters[0]);

    await user.click(screen.getByRole("button", { name: "读最新话" }));
    expect(onRead).toHaveBeenCalledWith(completedLocalComic, chapters[1]);

    const markBtns = screen.getAllByRole("button", { name: "标至此处已读" });
    expect(markBtns).toHaveLength(2);
    // Default descending order -> first row is 第02话
    await user.click(markBtns[0]);
    expect(onMarkReadUpTo).toHaveBeenCalledWith(completedLocalComic, chapters[1]);
  });

  it("keeps unread single-page chapters unread while displaying 1/1 once read and maps nt: to Manganato", () => {
    render(
      <SeriesView
        comic={{
          ...comic,
          sourceUri: "nt:solo-leveling",
          lastReadChapterId: undefined,
        }}
        chapters={[
          {
            id: "local:a::插画页",
            comicId: "local:a",
            title: "插画页",
            path: "E:\\书架\\已匹配书\\插画页",
            ordinal: 1,
            pageCount: 1,
            readProgressPage: 0,
            specialKind: "other",
          },
          {
            id: "local:a::后记页",
            comicId: "local:a",
            title: "后记页",
            path: "E:\\书架\\已匹配书\\后记页",
            ordinal: 2,
            pageCount: 1,
            readProgressPage: 1,
            specialKind: "other",
          },
        ]}
      />,
    );

    expect(screen.getByText(/Manganato · 2 话/)).toBeInTheDocument();
    const unreadBtn = screen.getByRole("button", { name: /插画页/ });
    const readBtn = screen.getByRole("button", { name: /后记页/ });
    expect(unreadBtn).not.toHaveClass("completed");
    expect(unreadBtn).toHaveTextContent("1 页");
    expect(readBtn).toHaveClass("completed");
    expect(readBtn).toHaveTextContent("1/1 页");
  });

  it("exposes author discovery button to jump straight to DiscoverView", async () => {
    const user = userEvent.setup();
    const onDiscoverAuthor = vi.fn();
    render(
      <SeriesView
        comic={{ ...comic, author: "九井谅子" }}
        chapters={chapters}
        onDiscoverAuthor={onDiscoverAuthor}
      />,
    );

    await user.click(screen.getByRole("button", { name: "搜作者新作" }));
    expect(onDiscoverAuthor).toHaveBeenCalledWith("九井谅子");
  });

  it("exposes delete comic to recycle bin and pack loose chapters to .cbz actions in overflow menu", async () => {
    const user = userEvent.setup();
    const onDeleteComic = vi.fn();
    const onPackLooseChapters = vi.fn().mockResolvedValue(undefined);
    render(
      <SeriesView
        comic={comic}
        chapters={chapters}
        onDeleteComic={onDeleteComic}
        onPackLooseChapters={onPackLooseChapters}
      />,
    );

    await user.click(screen.getByRole("button", { name: "更多操作" }));
    await user.click(
      screen.getByRole("menuitem", { name: "将散图章节打包为 .cbz" }),
    );
    expect(onPackLooseChapters).toHaveBeenCalledWith(comic);

    await user.click(screen.getByRole("button", { name: "更多操作" }));
    await user.click(
      screen.getByRole("menuitem", { name: "删除漫画（移入回收站）" }),
    );
    expect(onDeleteComic).toHaveBeenCalledWith(comic);
  });

  it("supports picking external local cover image and pasting clipboard image (button & Ctrl+V)", async () => {
    const user = userEvent.setup();
    const onListCovers = vi.fn().mockResolvedValue([]);
    const onPickExternalCover = vi.fn().mockResolvedValue(true);
    const onSetCoverBytes = vi.fn().mockResolvedValue(true);

    const pngBytes = new Uint8Array([137, 80, 78, 71, 13, 10, 26, 10]);
    const originalClipboard = navigator.clipboard;
    Object.defineProperty(navigator, "clipboard", {
      value: {
        read: vi.fn().mockResolvedValue([
          {
            types: ["image/png"],
            getType: vi.fn().mockResolvedValue(new Blob([pngBytes], { type: "image/png" })),
          },
        ]),
      },
      configurable: true,
    });

    try {
      render(
        <SeriesView
          comic={comic}
          chapters={chapters}
          onListCovers={onListCovers}
          onPickExternalCover={onPickExternalCover}
          onSetCoverBytes={onSetCoverBytes}
        />,
      );

      // 1. Pick local cover file
      await user.click(screen.getByRole("button", { name: "更多操作" }));
      await user.click(screen.getByRole("menuitem", { name: "选择封面" }));
      await user.click(
        await screen.findByRole("button", { name: /选择本地图片文件/ }),
      );
      await waitFor(() => {
        expect(onPickExternalCover).toHaveBeenCalledWith(comic);
      });

      // 2. Re-open cover picker and paste via button (ClipboardItem API)
      await user.click(screen.getByRole("button", { name: "更多操作" }));
      await user.click(screen.getByRole("menuitem", { name: "选择封面" }));
      await user.click(
        await screen.findByRole("button", { name: /粘贴剪贴板图片/ }),
      );
      await waitFor(() => {
        expect(onSetCoverBytes).toHaveBeenCalledWith(comic, Array.from(pngBytes));
      });

      // 3. Re-open cover picker and paste via Ctrl+V paste event
      onSetCoverBytes.mockClear();
      await user.click(screen.getByRole("button", { name: "更多操作" }));
      await user.click(screen.getByRole("menuitem", { name: "选择封面" }));
      await screen.findByRole("dialog", { name: "选择封面" });

      const pasteEvent = new Event("paste", { bubbles: true, cancelable: true });
      const imgFile = new File([pngBytes], "clip.png", { type: "image/png" });
      Object.defineProperty(pasteEvent, "clipboardData", {
        value: {
          items: [
            {
              type: "image/png",
              getAsFile: () => imgFile,
            },
          ],
          files: [imgFile],
        },
      });
      fireEvent(window, pasteEvent);
      await waitFor(() => {
        expect(onSetCoverBytes).toHaveBeenCalledWith(comic, Array.from(pngBytes));
      });
    } finally {
      Object.defineProperty(navigator, "clipboard", {
        value: originalClipboard,
        configurable: true,
      });
    }
  });
});
