import { cleanup, fireEvent, render, screen, waitFor } from "@testing-library/react";
import userEvent from "@testing-library/user-event";
import { afterEach, describe, expect, it, vi } from "vitest";
import type { LibraryComic } from "../../lib/types";
import { LibraryView } from "./LibraryView";

const comics: LibraryComic[] = [
  {
    id: "a",
    name: "已匹配书",
    location: "已匹配书",
    tags: [],
    chapterCount: 3,
    imageCount: 10,
    readProgressPage: 0,
    scanStatus: "matched",
    localPath: "E:\\书架\\已匹配书",
    favorited: false,
    readingDirection: "ltr",
    fitMode: "contain",
  },
  {
    id: "b",
    name: "收藏书",
    location: "收藏书",
    tags: ["标签"],
    author: "作者",
    chapterCount: 1,
    imageCount: 2,
    readProgressPage: 0,
    scanStatus: "matched",
    localPath: "E:\\书架\\收藏书",
    favorited: true,
    lastReadAt: "2026-08-17 10:00:00",
    readingDirection: "ltr",
    fitMode: "contain",
  },
];

afterEach(() => {
  cleanup();
  window.localStorage.clear();
});

describe("LibraryView toolbar", () => {
  it("scans local bookshelf and filters favorites", async () => {
    const user = userEvent.setup();
    const onScanLibrary = vi.fn();
    render(
      <LibraryView
        comics={comics}
        onScanLibrary={onScanLibrary}
        baselineCompleted
      />,
    );

    expect(
      document.querySelector(".library-tile.selected"),
    ).not.toBeInTheDocument();
    expect(screen.getByRole("button", { name: "扫描书架" })).toBeInTheDocument();
    expect(screen.queryByRole("button", { name: "导入现有书库" })).not.toBeInTheDocument();
    expect(screen.getByRole("button", { name: "有更新" })).toBeInTheDocument();

    await user.click(screen.getByRole("button", { name: "扫描书架" }));
    expect(onScanLibrary).toHaveBeenCalled();

    expect(screen.getByRole("button", { name: "切换为正序" })).toBeInTheDocument();
    await user.click(screen.getByRole("button", { name: "切换为正序" }));
    expect(screen.getByRole("button", { name: "倒序排列" })).toBeInTheDocument();

    expect(screen.getByRole("button", { name: "章节数" })).toBeInTheDocument();
    await user.click(screen.getByRole("button", { name: "章节数" }));
    expect(screen.getByLabelText("排序")).toHaveTextContent("章节数");

    await user.click(screen.getByRole("button", { name: "收藏" }));
    expect(screen.getAllByText("收藏书").length).toBeGreaterThan(0);
    expect(screen.queryByText("已匹配书")).not.toBeInTheDocument();
  });

  it("opens a series from the cover and continues the last-read title", async () => {
    const user = userEvent.setup();
    const onOpenSeries = vi.fn();
    const onReadComic = vi.fn();
    render(
      <LibraryView
        comics={comics}
        onOpenSeries={onOpenSeries}
        onReadComic={onReadComic}
      />,
    );

    expect(screen.getByText("继续阅读")).toBeInTheDocument();
    await user.click(screen.getByRole("button", { name: "查看 已匹配书" }));
    expect(onOpenSeries).toHaveBeenCalledWith(comics[0]);
    await user.click(screen.getByRole("button", { name: "继续阅读" }));
    expect(onReadComic).toHaveBeenCalledWith(comics[1]);
  });

  it("marks updated titles on the cover and defaults to recent-update sort", () => {
    render(
      <LibraryView
        comics={[
          comics[1],
          {
            ...comics[0],
            shelfUpdatedAt: "2026-08-21 12:00:00",
            shelfUpdateNote: "更新了2话",
          },
        ]}
        onOpenSeries={() => undefined}
      />,
    );
    expect(screen.queryByRole("region", { name: "最近更新" })).not.toBeInTheDocument();
    expect(screen.getByLabelText("排序")).toHaveTextContent("最近更新");
    expect(screen.getByText("更新了2话")).toBeInTheDocument();
    const titles = Array.from(document.querySelectorAll(".library-tile h2")).map(
      (node) => node.textContent,
    );
    expect(titles[0]).toBe("已匹配书");
    expect(titles[1]).toBe("收藏书");
  });

  it("hides the update badge once shelfUpdateNote is cleared after reading while keeping update sort order", () => {
    render(
      <LibraryView
        comics={[
          comics[1],
          {
            ...comics[0],
            shelfUpdatedAt: "2026-08-21 12:00:00",
            shelfUpdateNote: undefined,
          },
        ]}
        onOpenSeries={() => undefined}
      />,
    );
    expect(document.querySelector(".cover-update-badge")).not.toBeInTheDocument();
    const titles = Array.from(document.querySelectorAll(".library-tile h2")).map(
      (node) => node.textContent,
    );
    expect(titles[0]).toBe("已匹配书");
    expect(titles[1]).toBe("收藏书");
  });

  it("sorts comics with unread update notes ahead of already-read updated comics", () => {
    render(
      <LibraryView
        comics={[
          {
            ...comics[0],
            id: "read-updated",
            name: "已读完更新漫画",
            shelfUpdatedAt: "2026-11-08 10:00:00",
            shelfUpdateNote: undefined,
          },
          {
            ...comics[1],
            id: "unread-updated",
            name: "新下载有更新漫画",
            shelfUpdatedAt: "2026-11-08 09:00:00",
            shelfUpdateNote: "更新了1话",
          },
        ]}
        onOpenSeries={() => undefined}
      />,
    );
    const titles = Array.from(document.querySelectorAll(".library-tile h2")).map(
      (node) => node.textContent,
    );
    expect(titles[0]).toBe("新下载有更新漫画");
    expect(titles[1]).toBe("已读完更新漫画");
  });

  it("filters by 有更新 and supports dismissing single or all update badges", async () => {
    const user = userEvent.setup();
    const onDismissComicUpdate = vi.fn();
    const onDismissAllUpdates = vi.fn();
    render(
      <LibraryView
        comics={[
          comics[1],
          {
            ...comics[0],
            shelfUpdatedAt: "2026-11-08 10:00:00",
            shelfUpdateNote: "更新了2话",
          },
        ]}
        onOpenSeries={() => undefined}
        onDismissComicUpdate={onDismissComicUpdate}
        onDismissAllUpdates={onDismissAllUpdates}
      />,
    );

    await user.click(screen.getByRole("button", { name: "有更新" }));
    expect(screen.getByText("已匹配书")).toBeInTheDocument();
    expect(screen.queryByText("收藏书")).not.toBeInTheDocument();

    await user.click(screen.getByRole("button", { name: "消除更新角标 已匹配书" }));
    expect(onDismissComicUpdate).toHaveBeenCalledTimes(1);

    await user.click(screen.getByRole("button", { name: "消除全部更新角标" }));
    expect(onDismissAllUpdates).toHaveBeenCalledTimes(1);
  });

  it("offers a one-time import before the library baseline exists", () => {
    render(
      <LibraryView comics={[]} onScanLibrary={() => undefined} />,
    );
    expect(screen.getByRole("button", { name: "导入现有书库" })).toBeInTheDocument();
    expect(screen.getByText(/不会改动或删除文件/)).toBeInTheDocument();
    expect(screen.queryByText(/首次导入会索引全部已有漫画/)).not.toBeInTheDocument();
  });

  it("shows a one-line baseline hint when titles exist but the baseline does not", () => {
    render(
      <LibraryView comics={comics} onScanLibrary={() => undefined} />,
    );
    expect(screen.getByText("首次导入只建立索引，不会标记更新。")).toBeInTheDocument();
  });

  it("filters by tag when a tag label is clicked", async () => {
    const user = userEvent.setup();
    render(<LibraryView comics={comics} onOpenSeries={() => undefined} />);

    await user.click(screen.getByRole("link", { name: "标签" }));
    expect(screen.getAllByText("收藏书").length).toBeGreaterThan(0);
    expect(screen.queryByText("已匹配书")).not.toBeInTheDocument();
  });

  it("filters by author when the author label is clicked", async () => {
    const user = userEvent.setup();
    render(<LibraryView comics={comics} onOpenSeries={() => undefined} />);

    await user.click(screen.getByRole("link", { name: "作者" }));
    expect(screen.getAllByText("收藏书").length).toBeGreaterThan(0);
    expect(screen.queryByText("已匹配书")).not.toBeInTheDocument();
  });

  it("shows a missing-folder empty state", () => {
    render(
      <LibraryView
        comics={[]}
        bookshelfMissing
        onPickBookshelf={() => undefined}
      />,
    );
    expect(screen.getByText("找不到书架文件夹")).toBeInTheDocument();
    expect(screen.getByRole("button", { name: "选择书架文件夹" })).toBeInTheDocument();
  });

  it("explains empty library without mentioning external platforms", () => {
    render(<LibraryView comics={[]} />);
    expect(screen.getByText("书库还是空的")).toBeInTheDocument();
    expect(screen.getByText(/不会改动或删除文件/)).toBeInTheDocument();
    expect(screen.queryByText(/漫画控/)).not.toBeInTheDocument();
  });

  it("renders collapsible continue-reading shelf and supports completed filter & missing triage", async () => {
    const user = userEvent.setup();
    const onReadComic = vi.fn();
    const onDeleteMissingComics = vi.fn();
    const onRedownloadMissingComic = vi.fn();

    render(
      <LibraryView
        comics={[
          ...comics,
          {
            id: "local:completed",
            name: "完结名作",
            location: "完结名作",
            tags: [],
            chapterCount: 50,
            imageCount: 1000,
            readProgressPage: 0,
            scanStatus: "matched",
            localPath: "E:\\书架\\完结名作",
            seriesStatus: "completed",
            favorited: false,
            readingDirection: "ltr",
            fitMode: "contain",
          },
          {
            id: "local:missing",
            name: "已移走的漫画",
            location: "已移走的漫画",
            sourceUri: "cp:yiyizou",
            tags: [],
            chapterCount: 12,
            imageCount: 240,
            readProgressPage: 0,
            scanStatus: "missing",
            favorited: false,
            readingDirection: "ltr",
            fitMode: "contain",
          },
        ]}
        onOpenSeries={() => undefined}
        onReadComic={onReadComic}
        onDeleteMissingComics={onDeleteMissingComics}
        onRedownloadMissingComic={onRedownloadMissingComic}
      />,
    );

    const shelf = screen.getByTestId("continue-reading-shelf");
    expect(shelf).toBeInTheDocument();
    await user.click(screen.getByRole("button", { name: "继续追读 收藏书" }));
    expect(onReadComic).toHaveBeenCalledWith(comics[1]);

    // Collapse and re-expand shelf
    await user.click(screen.getByRole("button", { name: /收起/ }));
    expect(
      screen.queryByRole("button", { name: "继续追读 收藏书" }),
    ).not.toBeInTheDocument();
    await user.click(screen.getByRole("button", { name: /展开/ }));
    expect(
      screen.getByRole("button", { name: "继续追读 收藏书" }),
    ).toBeInTheDocument();

    // Filter by 已完结
    await user.click(screen.getByRole("button", { name: "已完结" }));
    expect(screen.getByText("完结名作")).toBeInTheDocument();
    expect(screen.getByText("完结")).toBeInTheDocument();
    expect(screen.queryByText("已匹配书")).not.toBeInTheDocument();

    // Filter by 未匹配 -> redownload & batch cleanup
    await user.click(screen.getByRole("button", { name: "未匹配" }));
    expect(screen.getByText("已移走的漫画")).toBeInTheDocument();
    await user.click(
      screen.getByRole("button", { name: "在线重下 已移走的漫画" }),
    );
    expect(onRedownloadMissingComic).toHaveBeenCalledWith("cp:yiyizou");

    await user.click(screen.getByRole("button", { name: "清理失效索引" }));
    expect(onDeleteMissingComics).toHaveBeenCalledTimes(1);
  });

  it("supports custom collections, structured search syntax, and batch multi-select actions", async () => {
    window.localStorage.clear();
    const user = userEvent.setup();
    const onBatchUpdateComics = vi.fn();
    const onCreateCollection = vi.fn();
    const onUpdateCollectionComics = vi.fn();

    render(
      <LibraryView
        comics={[
          {
            ...comics[0],
            id: "cp:book1",
            sourceUri: "cp:book1",
            name: "迷宫饭",
            author: "九井谅子",
            tags: ["美食"],
            bookmarkCount: 1,
            collectionIds: ["col-1"],
          },
          {
            ...comics[1],
            id: "mhg:book2",
            sourceUri: "mhg:book2",
            name: "孤独摇滚",
            author: "滨路晶",
            tags: ["音乐"],
            bookmarkCount: 0,
            collectionIds: [],
          },
        ]}
        collections={[
          {
            id: "col-1",
            name: "神作必看",
            sortOrder: 1,
            comicCount: 1,
            createdAt: "2026-11-17",
          },
        ]}
        onOpenSeries={() => undefined}
        onCreateCollection={onCreateCollection}
        onUpdateCollectionComics={onUpdateCollectionComics}
        onBatchUpdateComics={onBatchUpdateComics}
      />,
    );

    // Filter by custom collection
    await user.click(screen.getByRole("button", { name: /神作必看/ }));
    expect(screen.getByText("迷宫饭")).toBeInTheDocument();
    expect(screen.queryByText("孤独摇滚")).not.toBeInTheDocument();
    await user.click(screen.getByRole("button", { name: "全部书架" }));
    expect(screen.getByText("孤独摇滚")).toBeInTheDocument();

    // Structured search syntax
    const searchInput = screen.getByLabelText("搜索书库");
    await user.type(searchInput, "source:mhg author:滨路");
    await waitFor(() => {
      expect(screen.queryByText("迷宫饭")).not.toBeInTheDocument();
      expect(screen.getByText("孤独摇滚")).toBeInTheDocument();
    });
    await user.clear(searchInput);

    // Batch multi-select mode
    await user.click(screen.getByRole("button", { name: "批量管理" }));
    await user.click(screen.getByRole("button", { name: /全选当前/ }));
    await user.click(screen.getByRole("button", { name: "批量收藏" }));
    expect(onBatchUpdateComics).toHaveBeenCalledWith({
      comicIds: ["mhg:book2", "cp:book1"],
      favorited: true,
    });
  });

  it("renders imported comics with queued badge, excludes them from missing filter, and writes structured author/tag queries", async () => {
    window.localStorage.clear();
    const user = userEvent.setup();
    render(
      <LibraryView
        comics={[
          {
            ...comics[0],
            id: "local:imported-new",
            name: "刚刚入库新漫",
            location: "刚刚入库新漫",
            author: "山田钟人",
            tags: ["奇幻"],
            chapterCount: 0,
            imageCount: 0,
            scanStatus: "imported",
            localPath: "E:\\书架\\刚刚入库新漫",
            favorited: false,
          },
          comics[1],
        ]}
        onOpenSeries={() => undefined}
      />,
    );

    expect(screen.getAllByText("排队下载中").length).toBeGreaterThan(0);

    // Click author -> writes structured `author:` query
    await user.click(screen.getByText("山田钟人"));
    expect(screen.getByLabelText("搜索书库")).toHaveValue("author:山田钟人");

    // Click tag -> writes structured `tag:` query
    await user.click(screen.getByText("奇幻"));
    expect(screen.getByLabelText("搜索书库")).toHaveValue("tag:奇幻");
  });

  it("supports Shift+click range multi-select/deselect, drag-and-drop to collections, rename/reorder collections, and ComicInfo.xml sync toggle", async () => {
    window.localStorage.clear();
    const user = userEvent.setup();
    const onRenameCollection = vi.fn();
    const onReorderCollections = vi.fn();
    const onUpdateCollectionComics = vi.fn();
    const onBatchUpdateComics = vi.fn();
    const onSaveMetadata = vi.fn();

    const fourComics: LibraryComic[] = [
      { ...comics[0], id: "c1", name: "第一本", location: "第一本", shelfUpdatedAt: "2026-12-04 10:00:00" },
      { ...comics[0], id: "c2", name: "第二本", location: "第二本", shelfUpdatedAt: "2026-12-03 10:00:00" },
      { ...comics[0], id: "c3", name: "第三本", location: "第三本", shelfUpdatedAt: "2026-12-02 10:00:00" },
      { ...comics[0], id: "c4", name: "第四本", location: "第四本", shelfUpdatedAt: "2026-12-01 10:00:00" },
    ];

    render(
      <LibraryView
        comics={fourComics}
        collections={[
          {
            id: "col-a",
            name: "收藏A",
            sortOrder: 1,
            comicCount: 0,
            createdAt: "2026-12-01",
          },
          {
            id: "col-b",
            name: "收藏B",
            sortOrder: 2,
            comicCount: 0,
            createdAt: "2026-12-02",
          },
        ]}
        onOpenSeries={() => undefined}
        onRenameCollection={onRenameCollection}
        onReorderCollections={onReorderCollections}
        onUpdateCollectionComics={onUpdateCollectionComics}
        onBatchUpdateComics={onBatchUpdateComics}
        onSaveMetadata={onSaveMetadata}
      />,
    );

    // 1. Shift+click continuous range selection & deselection in batch mode
    await user.click(screen.getByRole("button", { name: "批量管理" }));
    fireEvent.click(screen.getByRole("button", { name: "选择 第一本" }));
    fireEvent.click(screen.getByRole("button", { name: "选择 第三本" }), {
      shiftKey: true,
    });
    expect(screen.getByText(/已选/)).toHaveTextContent("已选 3 部");

    // Shift+click on already selected card deselects range [c2..c3]
    fireEvent.click(screen.getByRole("button", { name: "取消选择 第二本" }), {
      shiftKey: true,
    });
    expect(screen.getByText(/已选/)).toHaveTextContent("已选 1 部");

    await user.click(screen.getByRole("button", { name: "退出批量" }));

    // 2. Drag comic card onto custom collection pill
    const firstTile = screen
      .getByRole("button", { name: "查看 第一本" })
      .closest("article")!;
    const colBPill = screen.getByRole("button", { name: /收藏B/ });
    const dataMap = new Map<string, string>();
    const dataTransfer = {
      effectAllowed: "all",
      dropEffect: "copy",
      setData: (type: string, value: string) => dataMap.set(type, value),
      getData: (type: string) => dataMap.get(type) ?? "",
    };
    fireEvent.dragStart(firstTile, { dataTransfer });
    fireEvent.dragOver(colBPill, { dataTransfer });
    expect(colBPill).toHaveClass("drag-over");
    fireEvent.drop(colBPill, { dataTransfer });
    expect(onUpdateCollectionComics).toHaveBeenCalledWith("col-b", ["c1"], true);

    // 3. Select collection B -> reorder (move left) and rename
    await user.click(colBPill);
    await user.click(screen.getByRole("button", { name: "书单前移" }));
    expect(onReorderCollections).toHaveBeenCalledWith(["col-b", "col-a"]);

    await user.click(screen.getByRole("button", { name: "重命名当前书单" }));
    const renameInput = screen.getByLabelText("重命名书单名称");
    await user.clear(renameInput);
    await user.type(renameInput, "年度十佳");
    await user.click(screen.getByRole("button", { name: "保存" }));
    expect(onRenameCollection).toHaveBeenCalledWith("col-b", "年度十佳");

    // Back to full shelf and test MetadataDialog ComicInfo.xml checkbox (default checked -> unchecked)
    await user.click(screen.getByRole("button", { name: "全部书架" }));
    await user.click(screen.getByRole("button", { name: "编辑 第一本" }));
    const comicInfoCheckbox = screen.getByLabelText(
      "同步写入本地文件夹 ComicInfo.xml",
    );
    expect(comicInfoCheckbox).toBeChecked();
    await user.click(comicInfoCheckbox);
    expect(comicInfoCheckbox).not.toBeChecked();
    await user.click(screen.getByRole("button", { name: "保存" }));
    expect(onSaveMetadata).toHaveBeenCalledWith(
      fourComics[0],
      expect.objectContaining({
        name: "第一本",
        writeComicInfo: false,
      }),
    );
  });

  it("avoids nesting interactive links inside card buttons while keeping title, cover, author and tag actions working", async () => {
    const user = userEvent.setup();
    const onOpenSeries = vi.fn();
    const { container } = render(
      <LibraryView comics={comics} onOpenSeries={onOpenSeries} />,
    );

    const tileButtons = Array.from(
      container.querySelectorAll<HTMLButtonElement>(".library-tile button"),
    );
    expect(tileButtons.length).toBeGreaterThan(0);
    for (const btn of tileButtons) {
      expect(
        btn.querySelector('a, button, [role="link"], [role="button"]'),
      ).toBeNull();
    }

    // Clicking title button opens the series
    await user.click(screen.getByRole("button", { name: "已匹配书" }));
    expect(onOpenSeries).toHaveBeenCalledWith(comics[0]);
  });

  it("syncs DOM focus to selected card on arrow navigation without double-firing Enter, and falls back when cover fails", async () => {
    const user = userEvent.setup();
    const onOpenSeries = vi.fn();
    const withCover: LibraryComic[] = [
      { ...comics[0], coverPath: "E:\\书架\\已匹配书\\broken.jpg" },
      comics[1],
    ];
    const { container } = render(
      <LibraryView comics={withCover} onOpenSeries={onOpenSeries} />,
    );

    // Broken cover image triggers error -> removes shimmering <img> and renders placeholder tile
    const img = container.querySelector("img.book-cover") as HTMLImageElement;
    expect(img).toBeInTheDocument();
    fireEvent.error(img);
    expect(container.querySelector("img.book-cover")).not.toBeInTheDocument();
    expect(container.querySelector(".book-tile")).toBeInTheDocument();

    // ArrowRight selects first sorted tile ("收藏书") and moves DOM focus to its button;
    // a second ArrowRight moves focus to the second tile ("已匹配书"); Enter opens series exactly once
    await user.keyboard("{ArrowRight}");
    expect(screen.getByRole("button", { name: "查看 收藏书" })).toHaveFocus();

    await user.keyboard("{ArrowRight}");
    const secondCardBtn = screen.getByRole("button", { name: "查看 已匹配书" });
    expect(secondCardBtn).toHaveFocus();

    await user.keyboard("{Enter}");
    expect(onOpenSeries).toHaveBeenCalledTimes(1);
    expect(onOpenSeries).toHaveBeenCalledWith(withCover[0]);
  });
});
