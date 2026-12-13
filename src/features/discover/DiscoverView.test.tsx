import { cleanup, render, screen, waitFor } from "@testing-library/react";
import userEvent from "@testing-library/user-event";
import { afterEach, beforeEach, describe, expect, it, vi } from "vitest";
import {
  batchImportDiscoverMangas,
  discoverOnlineCatalog,
  quickImportDiscoverManga,
} from "../../lib/api";
import { DiscoverView } from "./DiscoverView";

vi.mock("@tauri-apps/api/core", () => ({
  convertFileSrc: (path: string) => `asset://${path}`,
}));

vi.mock("../../lib/api", () => ({
  discoverOnlineCatalog: vi.fn(),
  quickImportDiscoverManga: vi.fn(),
  batchImportDiscoverMangas: vi.fn(),
  listenDiscoverImportProgress: vi.fn().mockResolvedValue(() => undefined),
}));

const discoverOnlineCatalogMock = vi.mocked(discoverOnlineCatalog);
const quickImportDiscoverMangaMock = vi.mocked(quickImportDiscoverManga);
const batchImportDiscoverMangasMock = vi.mocked(batchImportDiscoverMangas);

describe("DiscoverView", () => {
  beforeEach(() => {
    discoverOnlineCatalogMock.mockReset();
    quickImportDiscoverMangaMock.mockReset();
    batchImportDiscoverMangasMock.mockReset();
  });

  afterEach(() => {
    cleanup();
  });

  it("loads non-duplicate catalog, switches source variant, and runs unstarred full-chapter one-click import", async () => {
    const user = userEvent.setup();
    const showToast = vi.fn();
    const onImportSuccess = vi.fn();
    const onOpenManualImport = vi.fn();

    discoverOnlineCatalogMock.mockResolvedValue({
      items: [
        {
          uri: "cp:frieren",
          sourceKey: "cp",
          sourceLabel: "拷贝漫画",
          canonicalUrl: "https://www.copy20.com/comic/frieren",
          name: "葬送的芙莉莲",
          aliases: ["葬送のフリーレン"],
          authors: ["山田钟人"],
          coverUrl: "https://cdn.example/f.jpg",
          coverLocalPath: "E:\\书架\\.manga-library\\remote-covers\\abc.jpg",
          latestHint: "更新至136话",
          finished: false,
          popularity: 99999,
          sources: [
            {
              uri: "cp:frieren",
              sourceKey: "cp",
              sourceLabel: "拷贝漫画",
              canonicalUrl: "https://www.copy20.com/comic/frieren",
              latestHint: "更新至136话",
              finished: false,
            },
            {
              uri: "mhg:38022",
              sourceKey: "mhg",
              sourceLabel: "漫画柜",
              canonicalUrl: "https://www.manhuagui.com/comic/38022/",
              latestHint: "更新至136话",
              finished: false,
            },
          ],
          dedupe: {
            status: "new",
            matchedChapterCount: 0,
          },
        },
      ],
      page: 1,
      hasMore: true,
      totalBeforeFilter: 5,
      hiddenDuplicateCount: 4,
      siteWarnings: [],
    });

    quickImportDiscoverMangaMock.mockResolvedValue({
      status: "imported",
      uri: "mhg:38022",
      name: "葬送的芙莉莲",
      location: "葬送的芙莉莲",
      comicId: "local:e:/书架/葬送的芙莉莲",
      queued: 140,
      totalChapters: 140,
      skippedExisting: 0,
      launched: true,
      message: "《葬送的芙莉莲》已入库并排入全部 140 话/卷下载队列",
    });

    render(
      <DiscoverView
        bookshelfRoot="E:\\书架"
        databasePath="E:\\书架\\manga-library.sqlite"
        collections={[
          {
            id: "col-1",
            name: "必看神作",
            sortOrder: 0,
            comicCount: 0,
            createdAt: "2026-11-20",
          },
        ]}
        offlineMode={false}
        showToast={showToast}
        onImportSuccess={onImportSuccess}
        onOpenManualImport={onOpenManualImport}
        onOpenExistingComic={vi.fn()}
        onOpenSettings={vi.fn()}
      />,
    );

    await waitFor(() => {
      expect(screen.getByText("葬送的芙莉莲")).toBeInTheDocument();
    });
    expect(screen.getByText("已排除 4 部书库已有")).toBeInTheDocument();

    // Switch target source variant on card to Manhuagui
    await user.click(screen.getByTitle("使用 漫画柜 源 (mhg:38022)"));
    expect(document.querySelectorAll("select").length).toBe(0);
    await user.click(screen.getByRole("combobox", { name: "导入到指定书单" }));
    await user.click(screen.getByRole("option", { name: "必看神作" }));

    await user.click(screen.getByRole("button", { name: "一键入库并下载" }));

    await waitFor(() => {
      expect(quickImportDiscoverMangaMock).toHaveBeenCalledWith(
        expect.objectContaining({
          request: expect.objectContaining({
            uri: "mhg:38022",
            collectionId: "col-1",
            favoriteInLibrary: false,
            chapterMode: "all",
            forceDuplicate: false,
          }),
        }),
      );
    });
    expect(onImportSuccess).toHaveBeenCalledTimes(1);
    expect(screen.getByText("排队中")).toBeInTheDocument();
  });

  it("blocks network requests in pure offline mode and links to Settings", async () => {
    const user = userEvent.setup();
    const onOpenSettings = vi.fn();

    render(
      <DiscoverView
        bookshelfRoot="E:\\书架"
        databasePath="E:\\书架\\manga-library.sqlite"
        collections={[]}
        offlineMode={true}
        showToast={vi.fn()}
        onImportSuccess={vi.fn()}
        onOpenManualImport={vi.fn()}
        onOpenExistingComic={vi.fn()}
        onOpenSettings={onOpenSettings}
      />,
    );

    expect(screen.getByText("当前处于纯离线阅读模式")).toBeInTheDocument();
    expect(discoverOnlineCatalogMock).not.toHaveBeenCalled();

    await user.click(
      screen.getByRole("button", { name: "前往设置调整离线策略" }),
    );
    expect(onOpenSettings).toHaveBeenCalledTimes(1);
  });

  it("supports batch multi-line links import with automatic dedupe", async () => {
    const user = userEvent.setup();
    const onImportSuccess = vi.fn();
    discoverOnlineCatalogMock.mockResolvedValue({
      items: [],
      page: 1,
      hasMore: false,
      totalBeforeFilter: 0,
      hiddenDuplicateCount: 0,
      siteWarnings: [],
    });
    batchImportDiscoverMangasMock.mockResolvedValue({
      backupPath: "backup.dat",
      totalRequested: 2,
      importedCount: 1,
      duplicateSkippedCount: 1,
      failedCount: 0,
      totalChaptersQueued: 32,
      launched: true,
      results: [],
      affectedLocations: ["孤独摇滚"],
    });

    render(
      <DiscoverView
        bookshelfRoot="E:\\书架"
        databasePath="E:\\书架\\manga-library.sqlite"
        collections={[]}
        offlineMode={false}
        showToast={vi.fn()}
        onImportSuccess={onImportSuccess}
        onOpenManualImport={vi.fn()}
        onOpenExistingComic={vi.fn()}
        onOpenSettings={vi.fn()}
      />,
    );

    await user.click(screen.getByRole("tab", { name: /批量链接导入/ }));
    await user.type(
      screen.getByLabelText("批量漫画链接输入框"),
      "cp:bocchi\nmhg:38022\n",
    );
    await user.click(
      screen.getByRole("button", { name: /一键防重批量入库 \(2 条\)/ }),
    );

    await waitFor(() => {
      expect(batchImportDiscoverMangasMock).toHaveBeenCalledWith(
        expect.objectContaining({
          request: expect.objectContaining({
            items: [{ uri: "cp:bocchi" }, { uri: "mhg:38022" }],
            favoriteInLibrary: false,
            chapterMode: "all",
          }),
        }),
      );
    });
    expect(onImportSuccess).toHaveBeenCalledTimes(1);
  });

  it("shows suspected duplicate warning with view-existing and force-import actions", async () => {
    const user = userEvent.setup();
    const onOpenExistingComic = vi.fn();

    discoverOnlineCatalogMock.mockResolvedValue({
      items: [
        {
          uri: "mhg:26901",
          sourceKey: "mhg",
          sourceLabel: "漫画柜",
          canonicalUrl: "https://www.manhuagui.com/comic/26901/",
          name: "精靈幻想記~在這個世界與你相遇~",
          aliases: [],
          authors: ["北山结莉"],
          sources: [
            {
              uri: "mhg:26901",
              sourceKey: "mhg",
              sourceLabel: "漫画柜",
              canonicalUrl: "https://www.manhuagui.com/comic/26901/",
            },
          ],
          dedupe: {
            status: "suspectedDuplicate",
            matchedComicId: "local:e:/书架/精灵幻想记",
            matchedTitle: "精灵幻想记",
            matchedLocation: "精灵幻想记",
            matchedUri: "cp:jinglinghuanxiangji",
            matchedChapterCount: 68,
            similarity: 0.91,
            reason: "主标题一致（含副标题差异）",
          },
        },
      ],
      page: 1,
      hasMore: false,
      totalBeforeFilter: 1,
      hiddenDuplicateCount: 0,
      siteWarnings: [],
    });

    quickImportDiscoverMangaMock.mockResolvedValue({
      status: "imported",
      uri: "mhg:26901",
      name: "精靈幻想記~在這個世界與你相遇~",
      location: "精靈幻想記~在這個世界與你相遇~",
      queued: 50,
      totalChapters: 50,
      skippedExisting: 0,
      launched: true,
      message: "已强制入库",
    });

    render(
      <DiscoverView
        bookshelfRoot="E:\\书架"
        databasePath="E:\\书架\\manga-library.sqlite"
        collections={[]}
        offlineMode={false}
        showToast={vi.fn()}
        onImportSuccess={vi.fn()}
        onOpenManualImport={vi.fn()}
        onOpenExistingComic={onOpenExistingComic}
        onOpenSettings={vi.fn()}
      />,
    );

    await waitFor(() => {
      expect(screen.getByText(/与《精灵幻想记》高度相似/)).toBeInTheDocument();
    });

    await user.click(screen.getByRole("button", { name: "查看已有" }));
    expect(onOpenExistingComic).toHaveBeenCalledWith(
      "local:e:/书架/精灵幻想记",
      "精灵幻想记",
      "cp:jinglinghuanxiangji",
    );

    await user.click(screen.getByRole("button", { name: "仍要入库" }));
    await waitFor(() => {
      expect(quickImportDiscoverMangaMock).toHaveBeenCalledWith(
        expect.objectContaining({
          request: expect.objectContaining({
            uri: "mhg:26901",
            forceDuplicate: true,
            favoriteInLibrary: false,
            chapterMode: "all",
          }),
        }),
      );
    });
  });

  it("prompts user with similar library matches before downloading and allows cancelling or forcing download", async () => {
    const user = userEvent.setup();
    const onOpenExistingComic = vi.fn();

    discoverOnlineCatalogMock.mockResolvedValue({
      items: [
        {
          uri: "cp:miyagohan-spinoff",
          sourceKey: "cp",
          sourceLabel: "拷贝漫画",
          canonicalUrl: "https://www.copy20.com/comic/miyagohan-spinoff",
          name: "迷宫饭 冒险者圣经",
          aliases: [],
          authors: ["九井谅子"],
          sources: [
            {
              uri: "cp:miyagohan-spinoff",
              sourceKey: "cp",
              sourceLabel: "拷贝漫画",
              canonicalUrl: "https://www.copy20.com/comic/miyagohan-spinoff",
            },
          ],
          dedupe: {
            status: "new",
            matchedChapterCount: 0,
          },
          similarMatches: [
            {
              comicId: "local:e:/书架/迷宫饭",
              title: "迷宫饭",
              location: "迷宫饭",
              uri: "cp:migongfan",
              chapterCount: 97,
              inActiveQueue: false,
              similarity: 0.88,
              reason: "书名高度相关（可能为续作/外传或不同版本）",
            },
          ],
        },
      ],
      page: 1,
      hasMore: false,
      totalBeforeFilter: 1,
      hiddenDuplicateCount: 0,
      siteWarnings: [],
    });

    quickImportDiscoverMangaMock.mockResolvedValue({
      status: "imported",
      uri: "cp:miyagohan-spinoff",
      name: "迷宫饭 冒险者圣经",
      location: "迷宫饭 冒险者圣经",
      queued: 12,
      totalChapters: 12,
      skippedExisting: 0,
      launched: true,
      message: "《迷宫饭 冒险者圣经》已入库并排入 12 话",
    });

    render(
      <DiscoverView
        bookshelfRoot="E:\\书架"
        databasePath="E:\\书架\\manga-library.sqlite"
        collections={[]}
        offlineMode={false}
        showToast={vi.fn()}
        onImportSuccess={vi.fn()}
        onOpenManualImport={vi.fn()}
        onOpenExistingComic={onOpenExistingComic}
        onOpenSettings={vi.fn()}
      />,
    );

    await waitFor(() => {
      expect(screen.getByText("书库有类似书")).toBeInTheDocument();
    });

    await user.click(screen.getByRole("button", { name: "一键入库并下载" }));

    // Must prompt BEFORE calling backend download
    expect(quickImportDiscoverMangaMock).not.toHaveBeenCalled();
    expect(
      screen.getByRole("dialog", { name: "书库中已有名字类似的漫画" }),
    ).toBeInTheDocument();
    expect(screen.getByText("《迷宫饭》")).toBeInTheDocument();

    // Cancel leaves API uncalled
    await user.click(screen.getByRole("button", { name: "放弃下载" }));
    expect(
      screen.queryByRole("dialog", { name: "书库中已有名字类似的漫画" }),
    ).not.toBeInTheDocument();
    expect(quickImportDiscoverMangaMock).not.toHaveBeenCalled();

    // Re-open and inspect existing comic
    await user.click(screen.getByRole("button", { name: "一键入库并下载" }));
    await user.click(screen.getByRole("button", { name: "查看书库" }));
    expect(onOpenExistingComic).toHaveBeenCalledWith(
      "local:e:/书架/迷宫饭",
      "迷宫饭",
      "cp:migongfan",
    );

    // Re-open and confirm continuing download -> calls API with forceDuplicate: true
    await user.click(screen.getByRole("button", { name: "一键入库并下载" }));
    await user.click(screen.getByRole("button", { name: "继续下载入库" }));

    await waitFor(() => {
      expect(quickImportDiscoverMangaMock).toHaveBeenCalledWith(
        expect.objectContaining({
          request: expect.objectContaining({
            uri: "cp:miyagohan-spinoff",
            forceDuplicate: true,
            favoriteInLibrary: false,
            chapterMode: "all",
          }),
        }),
      );
    });
  });

  it("opens similar-title confirmation modal when backend detail-page check returns needs_confirmation", async () => {
    const user = userEvent.setup();

    discoverOnlineCatalogMock.mockResolvedValue({
      items: [
        {
          uri: "mhg:99901",
          sourceKey: "mhg",
          sourceLabel: "漫画柜",
          canonicalUrl: "https://www.manhuagui.com/comic/99901/",
          name: "异世界美食家",
          aliases: [],
          authors: [],
          sources: [
            {
              uri: "mhg:99901",
              sourceKey: "mhg",
              sourceLabel: "漫画柜",
              canonicalUrl: "https://www.manhuagui.com/comic/99901/",
            },
          ],
          dedupe: {
            status: "new",
            matchedChapterCount: 0,
          },
          similarMatches: [],
        },
      ],
      page: 1,
      hasMore: false,
      totalBeforeFilter: 1,
      hiddenDuplicateCount: 0,
      siteWarnings: [],
    });

    quickImportDiscoverMangaMock
      .mockResolvedValueOnce({
        status: "needs_confirmation",
        uri: "mhg:99901",
        name: "异世界美食家",
        location: "异世界美食家",
        queued: 0,
        totalChapters: 0,
        skippedExisting: 0,
        launched: false,
        message: "检测到书库中已有名字相似漫画《异世界食堂》",
        similarMatches: [
          {
            comicId: "local:e:/书架/异世界食堂",
            title: "异世界食堂",
            location: "异世界食堂",
            uri: "cp:yishijieshitang",
            chapterCount: 30,
            inActiveQueue: false,
            similarity: 0.85,
            reason: "详情页别名与书库漫画高度相似",
          },
        ],
      })
      .mockResolvedValueOnce({
        status: "imported",
        uri: "mhg:99901",
        name: "异世界美食家",
        location: "异世界美食家",
        queued: 20,
        totalChapters: 20,
        skippedExisting: 0,
        launched: true,
        message: "《异世界美食家》已入库",
      });

    render(
      <DiscoverView
        bookshelfRoot="E:\\书架"
        databasePath="E:\\书架\\manga-library.sqlite"
        collections={[]}
        offlineMode={false}
        showToast={vi.fn()}
        onImportSuccess={vi.fn()}
        onOpenManualImport={vi.fn()}
        onOpenExistingComic={vi.fn()}
        onOpenSettings={vi.fn()}
      />,
    );

    await waitFor(() => {
      expect(screen.getByText("异世界美食家")).toBeInTheDocument();
    });

    await user.click(screen.getByRole("button", { name: "一键入库并下载" }));

    expect(
      await screen.findByRole("dialog", { name: "书库中已有名字类似的漫画" }),
    ).toBeInTheDocument();
    expect(screen.getByText("《异世界食堂》")).toBeInTheDocument();

    await user.click(screen.getByRole("button", { name: "继续下载入库" }));

    await waitFor(() => {
      expect(quickImportDiscoverMangaMock).toHaveBeenNthCalledWith(
        2,
        expect.objectContaining({
          request: expect.objectContaining({
            uri: "mhg:99901",
            forceDuplicate: true,
          }),
        }),
      );
    });
  });
});
