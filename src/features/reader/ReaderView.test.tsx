import { afterEach, describe, expect, it, vi } from "vitest";
import {
  act,
  cleanup,
  createEvent,
  fireEvent,
  render,
  screen,
  waitFor,
} from "@testing-library/react";
import userEvent from "@testing-library/user-event";
import { listenExtractProgress } from "../../lib/api";
import { ReaderView, clampPanOffset } from "./ReaderView";
import {
  buildScrollOffsets,
  computeVirtualWindow,
  findPageIndexAtOffset,
} from "./scrollVirtualizer";
import type { LibraryComic } from "../../lib/types";

vi.mock("../../lib/api", () => ({
  listenExtractProgress: vi.fn().mockResolvedValue(() => undefined),
  scanLocalChapters: vi.fn(),
  listChapterPages: vi.fn(),
  listChapterPageMetas: vi.fn(),
  toAssetUrl: (path: string) =>
    path.startsWith("zip://") ? `comic://${path}` : `asset://${path}`,
  listBookmarks: vi.fn().mockResolvedValue([]),
  toggleBookmark: vi.fn().mockResolvedValue([]),
}));

afterEach(() => {
  cleanup();
  window.localStorage.clear();
});

const comic: LibraryComic = {
  id: "local:a",
  name: "婚纱之中待到花火散去",
  location: "婚纱之中待到花火散去",
  tags: [],
  localPath: "E:\\书架\\婚纱之中待到花火散去",
  chapterCount: 1,
  imageCount: 2,
  readProgressPage: 0,
  lastReadChapterId: "local:a::第01话",
  scanStatus: "matched",
  favorited: false,
  readingDirection: "ltr",
  fitMode: "contain",
};

describe("ReaderView", () => {
  it("展示精简空状态与返回", () => {
    render(<ReaderView onBack={() => undefined} />);

    expect(screen.getByText("阅读")).toBeInTheDocument();
    expect(screen.getByRole("button", { name: "返回书库" })).toBeInTheDocument();
    expect(screen.getAllByText("从书库打开漫画").length).toBeGreaterThan(0);
  });

  it("加载本地漫画章节、恢复进度并保存翻页", async () => {
    const user = userEvent.setup();
    const saveProgress = vi.fn().mockResolvedValue(undefined);

    render(
      <ReaderView
        comic={{ ...comic, readProgressPage: 1 }}
        onBack={() => undefined}
        service={{
          scanChapters: async () => [
            {
              id: "local:a::第01话",
              comicId: "local:a",
              title: "第01话",
              path: "E:\\书架\\婚纱之中待到花火散去\\第01话",
              ordinal: 1,
              pageCount: 2,
              readProgressPage: 1,
              specialKind: "regular",
            },
          ],
          listPages: async () => [
            "E:\\书架\\婚纱之中待到花火散去\\第01话\\001.jpg",
            "E:\\书架\\婚纱之中待到花火散去\\第01话\\002.jpg",
          ],
          saveProgress,
        }}
        toImageSrc={(path) => `asset://${path}`}
      />,
    );

    expect(await screen.findByAltText("第01话 第 2 页")).toHaveAttribute(
      "src",
      "asset://E:\\书架\\婚纱之中待到花火散去\\第01话\\002.jpg",
    );
    expect(screen.getByRole("combobox", { name: "页面适配" })).toBeInTheDocument();

    await user.click(screen.getByRole("button", { name: "目录" }));
    expect(screen.getByRole("button", { name: "第01话 2 页" })).toBeInTheDocument();

    await user.keyboard("{ArrowLeft}");
    expect(screen.getByAltText("第01话 第 1 页")).toBeInTheDocument();
  });

  it("advances to the next chapter after the last page", async () => {
    const user = userEvent.setup();
    render(
      <ReaderView
        comic={comic}
        onBack={() => undefined}
        service={{
          scanChapters: async () => [
            {
              id: "local:a::第01话",
              comicId: "local:a",
              title: "第01话",
              path: "E:\\书架\\婚纱之中待到花火散去\\第01话",
              ordinal: 1,
              pageCount: 1,
              readProgressPage: 0,
              specialKind: "regular",
            },
            {
              id: "local:a::第02话",
              comicId: "local:a",
              title: "第02话",
              path: "E:\\书架\\婚纱之中待到花火散去\\第02话",
              ordinal: 2,
              pageCount: 1,
              readProgressPage: 0,
              specialKind: "regular",
            },
          ],
          listPages: async (chapterPath) =>
            chapterPath.includes("第02话")
              ? ["E:\\书架\\婚纱之中待到花火散去\\第02话\\001.jpg"]
              : ["E:\\书架\\婚纱之中待到花火散去\\第01话\\001.jpg"],
        }}
        toImageSrc={(path) => `asset://${path}`}
      />,
    );

    expect(await screen.findByAltText("第01话 第 1 页")).toBeInTheDocument();
    await user.keyboard("{ArrowRight}");
    expect(await screen.findByAltText("第02话 第 1 页")).toBeInTheDocument();
  });

  it("长条模式滚到底部可直接进入下一话", async () => {
    const chapterList = [
      {
        id: "local:a::第01话",
        comicId: "local:a",
        title: "第01话",
        path: "E:\\书架\\婚纱之中待到花火散去\\第01话",
        ordinal: 1,
        pageCount: 1,
        readProgressPage: 0,
        specialKind: "regular" as const,
      },
      {
        id: "local:a::第02话",
        comicId: "local:a",
        title: "第02话",
        path: "E:\\书架\\婚纱之中待到花火散去\\第02话",
        ordinal: 2,
        pageCount: 1,
        readProgressPage: 0,
        specialKind: "regular" as const,
      },
    ];
    const { container } = render(
      <ReaderView
        comic={{ ...comic, readMode: "scroll", lastReadAt: "2026-08-17 12:00:00" }}
        onBack={() => undefined}
        service={{
          scanChapters: async () => chapterList,
          listPages: async (chapterPath) =>
            chapterPath.includes("第02话")
              ? ["E:\\书架\\婚纱之中待到花火散去\\第02话\\001.jpg"]
              : ["E:\\书架\\婚纱之中待到花火散去\\第01话\\001.jpg"],
        }}
        toImageSrc={(path) => `asset://${path}`}
      />,
    );

    expect(await screen.findByAltText("第01话 第 1 页")).toBeInTheDocument();
    // jsdom 中 scrollHeight/clientHeight 均为 0，视为已在底部
    const stage = container.querySelector(".reader-stage.scroll-mode") as HTMLElement;
    fireEvent.wheel(stage, { deltaY: 120 });
    await waitFor(() =>
      expect(screen.getByAltText("第02话 第 1 页")).toHaveAttribute(
        "src",
        "asset://E:\\书架\\婚纱之中待到花火散去\\第02话\\001.jpg",
      ),
    );
    expect(screen.getByText("已是最后一话")).toBeInTheDocument();
  });

  it("长条模式恢复进度并支持进度条跳转滚动位置", async () => {
    const pages = Array.from(
      { length: 20 },
      (_, idx) => `E:\\书架\\婚纱之中待到花火散去\\第01话\\${idx + 1}.jpg`,
    );
    const { container } = render(
      <ReaderView
        comic={{
          ...comic,
          readMode: "scroll",
          fitMode: "original",
          readProgressPage: 5,
          lastReadAt: "2026-08-17 12:00:00",
        }}
        onBack={() => undefined}
        service={{
          scanChapters: async () => [
            {
              id: "local:a::第01话",
              comicId: "local:a",
              title: "第01话",
              path: "E:\\书架\\婚纱之中待到花火散去\\第01话",
              ordinal: 1,
              pageCount: 20,
              readProgressPage: 5,
              specialKind: "regular",
            },
          ],
          listPages: async () => pages,
        }}
        toImageSrc={(path) => `asset://${path}`}
      />,
    );

    const sixthImg = await screen.findByAltText("第01话 第 6 页");
    expect(sixthImg).toHaveClass("fit-original");
    const stage = container.querySelector(".reader-stage.scroll-mode") as HTMLElement;
    expect(stage.scrollTop).toBe(5 * 900);

    const slider = screen.getByRole("slider", { name: "阅读进度" });
    fireEvent.change(slider, { target: { value: "12" } });
    expect(stage.scrollTop).toBe(12 * 900);
  });

  it("长条模式末尾的下一话按钮可切换章节", async () => {
    const user = userEvent.setup();
    render(
      <ReaderView
        comic={{ ...comic, readMode: "scroll", lastReadAt: "2026-08-17 12:00:00" }}
        onBack={() => undefined}
        service={{
          scanChapters: async () => [
            {
              id: "local:a::第01话",
              comicId: "local:a",
              title: "第01话",
              path: "E:\\书架\\婚纱之中待到花火散去\\第01话",
              ordinal: 1,
              pageCount: 1,
              readProgressPage: 0,
              specialKind: "regular",
            },
            {
              id: "local:a::第02话",
              comicId: "local:a",
              title: "第02话",
              path: "E:\\书架\\婚纱之中待到花火散去\\第02话",
              ordinal: 2,
              pageCount: 1,
              readProgressPage: 0,
              specialKind: "regular",
            },
          ],
          listPages: async (chapterPath) =>
            chapterPath.includes("第02话")
              ? ["E:\\书架\\婚纱之中待到花火散去\\第02话\\001.jpg"]
              : ["E:\\书架\\婚纱之中待到花火散去\\第01话\\001.jpg"],
        }}
        toImageSrc={(path) => `asset://${path}`}
      />,
    );

    expect(await screen.findByAltText("第01话 第 1 页")).toBeInTheDocument();
    await user.click(screen.getByRole("button", { name: "下一话" }));
    expect(await screen.findByAltText("第02话 第 1 页")).toBeInTheDocument();
  });

  it("进度回写不会重新扫描或清空当前页", async () => {
    const scanChapters = vi.fn(async () => [
      {
        id: "local:a::第01话",
        comicId: "local:a",
        title: "第01话",
        path: "E:\\书架\\婚纱之中待到花火散去\\第01话",
        ordinal: 1,
        pageCount: 2,
        readProgressPage: 0,
        specialKind: "regular" as const,
      },
    ]);
    const listPages = vi.fn(async () => [
      "E:\\书架\\婚纱之中待到花火散去\\第01话\\001.jpg",
      "E:\\书架\\婚纱之中待到花火散去\\第01话\\002.jpg",
    ]);

    const { rerender } = render(
      <ReaderView
        comic={comic}
        onBack={() => undefined}
        service={{
          scanChapters,
          listPages,
          saveProgress: async () => undefined,
        }}
        toImageSrc={(path) => `asset://${path}`}
      />,
    );

    expect(await screen.findByAltText("第01话 第 1 页")).toBeInTheDocument();
    expect(scanChapters).toHaveBeenCalledTimes(1);
    expect(listPages).toHaveBeenCalledTimes(1);

    rerender(
      <ReaderView
        comic={{
          ...comic,
          readProgressPage: 0,
          lastReadChapterId: "local:a::第01话",
          lastReadAt: "2026-08-17 12:00:01",
        }}
        onBack={() => undefined}
        service={{
          scanChapters,
          listPages,
          saveProgress: async () => undefined,
        }}
        toImageSrc={(path) => `asset://${path}`}
      />,
    );

    expect(screen.getByAltText("第01话 第 1 页")).toBeInTheDocument();
    expect(scanChapters).toHaveBeenCalledTimes(1);
    expect(listPages).toHaveBeenCalledTimes(1);
  });

  it("双页模式一次翻两页", async () => {
    const user = userEvent.setup();
    render(
      <ReaderView
        comic={{ ...comic, readMode: "spread", lastReadAt: "2026-08-17 12:00:00" }}
        onBack={() => undefined}
        service={{
          scanChapters: async () => [
            {
              id: "local:a::第01话",
              comicId: "local:a",
              title: "第01话",
              path: "E:\\书架\\婚纱之中待到花火散去\\第01话",
              ordinal: 1,
              pageCount: 4,
              readProgressPage: 0,
              specialKind: "regular",
            },
          ],
          listPages: async () => [
            "E:\\书架\\婚纱之中待到花火散去\\第01话\\001.jpg",
            "E:\\书架\\婚纱之中待到花火散去\\第01话\\002.jpg",
            "E:\\书架\\婚纱之中待到花火散去\\第01话\\003.jpg",
            "E:\\书架\\婚纱之中待到花火散去\\第01话\\004.jpg",
          ],
        }}
        toImageSrc={(path) => `asset://${path}`}
      />,
    );

    expect(await screen.findByAltText("第01话 第 1 页")).toBeInTheDocument();
    expect(screen.queryByAltText("第01话 第 2 页")).not.toBeInTheDocument();

    await user.click(screen.getByRole("button", { name: "更多" }));
    await user.click(screen.getByRole("button", { name: "封面单独" }));
    expect(screen.getByAltText("第01话 第 2 页")).toBeInTheDocument();

    await user.keyboard("{ArrowRight}");
    expect(screen.getByAltText("第01话 第 3 页")).toBeInTheDocument();
    expect(screen.getByAltText("第01话 第 4 页")).toBeInTheDocument();
  });

  it("marks the current read mode and opens shortcuts with ?", async () => {
    const user = userEvent.setup();
    render(
      <ReaderView
        comic={{ ...comic, lastReadAt: "2026-08-17 12:00:00" }}
        onBack={() => undefined}
        service={{
          scanChapters: async () => [
            {
              id: "local:a::第01话",
              comicId: "local:a",
              title: "第01话",
              path: "E:\\书架\\婚纱之中待到花火散去\\第01话",
              ordinal: 1,
              pageCount: 1,
              readProgressPage: 0,
              specialKind: "regular",
            },
          ],
          listPages: async () => [
            "E:\\书架\\婚纱之中待到花火散去\\第01话\\001.jpg",
          ],
        }}
        toImageSrc={(path) => `asset://${path}`}
      />,
    );

    expect(await screen.findByAltText("第01话 第 1 页")).toBeInTheDocument();
    expect(screen.queryByText(/Esc 返回/)).not.toBeInTheDocument();

    await user.click(screen.getByRole("button", { name: "更多" }));
    expect(screen.getByRole("button", { name: "翻页" })).toHaveAttribute(
      "aria-pressed",
      "true",
    );
    expect(screen.getByRole("button", { name: "左开" })).toHaveAttribute(
      "aria-pressed",
      "true",
    );

    await user.keyboard("?");
    expect(screen.getByRole("dialog", { name: "快捷键" })).toBeInTheDocument();
    await user.keyboard("{Escape}");
    expect(screen.queryByRole("dialog", { name: "快捷键" })).not.toBeInTheDocument();
  });

  it("即使扫描返回的章节顺序倒置，顶栏下话按钮也始终按正序从第1话进入第2话", async () => {
    const user = userEvent.setup();
    render(
      <ReaderView
        comic={{ ...comic, lastReadChapterId: "local:a::第01话" }}
        onBack={() => undefined}
        service={{
          scanChapters: async () => [
            {
              id: "local:a::第03话",
              comicId: "local:a",
              title: "第03话",
              path: "E:\\书架\\婚纱之中待到花火散去\\第03话",
              ordinal: 3,
              pageCount: 1,
              readProgressPage: 0,
              specialKind: "regular",
            },
            {
              id: "local:a::第02话",
              comicId: "local:a",
              title: "第02话",
              path: "E:\\书架\\婚纱之中待到花火散去\\第02话",
              ordinal: 2,
              pageCount: 1,
              readProgressPage: 0,
              specialKind: "regular",
            },
            {
              id: "local:a::第01话",
              comicId: "local:a",
              title: "第01话",
              path: "E:\\书架\\婚纱之中待到花火散去\\第01话",
              ordinal: 1,
              pageCount: 1,
              readProgressPage: 0,
              specialKind: "regular",
            },
          ],
          listPages: async (chapterPath) => [
            `${chapterPath}\\001.jpg`,
          ],
        }}
        toImageSrc={(path) => `asset://${path}`}
      />,
    );

    expect(await screen.findByAltText("第01话 第 1 页")).toBeInTheDocument();
    expect(screen.getByRole("button", { name: "切换上一话" })).toBeDisabled();
    await user.click(screen.getByRole("button", { name: "切换下一话" }));
    expect(await screen.findByAltText("第02话 第 1 页")).toBeInTheDocument();
  });

  it("在阅读器目录中显示最新更新章节角标，并在点击返回时立即保存进度以清除更新提示", async () => {
    const user = userEvent.setup();
    const saveProgress = vi.fn().mockResolvedValue(undefined);
    const onBack = vi.fn();

    render(
      <ReaderView
        comic={{
          ...comic,
          lastReadChapterId: "local:a::第02话",
          shelfUpdateNote: "更新了1话",
        }}
        onBack={onBack}
        service={{
          scanChapters: async () => [
            {
              id: "local:a::第01话",
              comicId: "local:a",
              title: "第01话",
              path: "E:\\书架\\婚纱之中待到花火散去\\第01话",
              ordinal: 1,
              pageCount: 1,
              readProgressPage: 1,
              specialKind: "regular",
              isUpdated: false,
            },
            {
              id: "local:a::第02话",
              comicId: "local:a",
              title: "第02话",
              path: "E:\\书架\\婚纱之中待到花火散去\\第02话",
              ordinal: 2,
              pageCount: 1,
              readProgressPage: 0,
              specialKind: "regular",
              isUpdated: true,
            },
          ],
          listPages: async () => [
            "E:\\书架\\婚纱之中待到花火散去\\第02话\\001.jpg",
          ],
          saveProgress,
        }}
        toImageSrc={(path) => `asset://${path}`}
      />,
    );

    expect(await screen.findByAltText("第02话 第 1 页")).toBeInTheDocument();
    await user.click(screen.getByRole("button", { name: "目录" }));
    expect(screen.getByTestId("reader-chapter-update-badge")).toHaveTextContent(
      "新",
    );

    await user.click(screen.getByRole("button", { name: "返回书库" }));
    expect(saveProgress).toHaveBeenCalledWith(
      "local:a",
      "local:a::第02话",
      0,
    );
    expect(onBack).toHaveBeenCalledTimes(1);
  });

  it("支持画布双击放大与还原、底部进度条悬停页码气泡及自动阅读切换", async () => {
    const user = userEvent.setup();
    render(
      <ReaderView
        comic={comic}
        onBack={() => undefined}
        service={{
          scanChapters: async () => [
            {
              id: "local:a::第01话",
              comicId: "local:a",
              title: "第01话",
              path: "E:\\书架\\婚纱之中待到花火散去\\第01话",
              ordinal: 1,
              pageCount: 2,
              readProgressPage: 0,
              specialKind: "regular",
            },
          ],
          listPages: async () => [
            "E:\\书架\\婚纱之中待到花火散去\\第01话\\001.jpg",
            "E:\\书架\\婚纱之中待到花火散去\\第01话\\002.jpg",
          ],
        }}
        toImageSrc={(path) => `asset://${path}`}
      />,
    );

    expect(await screen.findByAltText("第01话 第 1 页")).toBeInTheDocument();

    // Double-click to zoom in 200%, click reset button to return to 100%
    const hitArea = screen.getByRole("button", { name: "点击翻页" });
    fireEvent.doubleClick(hitArea);
    const resetZoomBtn = screen.getByRole("button", { name: "重置缩放" });
    expect(resetZoomBtn).toHaveTextContent("200%");
    await user.click(resetZoomBtn);
    expect(screen.queryByRole("button", { name: "重置缩放" })).not.toBeInTheDocument();

    // Hover on progress slider shows page preview bubble
    const slider = screen.getByRole("slider", { name: "阅读进度" });
    fireEvent.mouseMove(slider, { clientX: 50 });
    expect(screen.getByTestId("reader-slider-bubble")).toHaveTextContent(/第 \d+ 页/);
    fireEvent.mouseLeave(slider);
    expect(screen.queryByTestId("reader-slider-bubble")).not.toBeInTheDocument();

    // Shortcut P toggles auto-play
    await user.keyboard("p");
    const stopAutoBtn = screen.getByRole("button", { name: "停止自动阅读" });
    expect(stopAutoBtn).toHaveTextContent("自动中");
    await user.click(stopAutoBtn);
    expect(screen.queryByRole("button", { name: "停止自动阅读" })).not.toBeInTheDocument();
  });

  it("支持 G 键开关页面缩略图概览跳转、进度条缩略图预览及长条模式 Ctrl+滚轮无级调宽", async () => {
    const user = userEvent.setup();
    const { rerender, container } = render(
      <ReaderView
        comic={comic}
        onBack={() => undefined}
        service={{
          scanChapters: async () => [
            {
              id: "local:a::第01话",
              comicId: "local:a",
              title: "第01话",
              path: "E:\\书架\\婚纱之中待到花火散去\\第01话",
              ordinal: 1,
              pageCount: 3,
              readProgressPage: 0,
              specialKind: "regular",
            },
          ],
          listPages: async () => [
            "E:\\书架\\婚纱之中待到花火散去\\第01话\\001.jpg",
            "E:\\书架\\婚纱之中待到花火散去\\第01话\\002.jpg",
            "E:\\书架\\婚纱之中待到花火散去\\第01话\\003.jpg",
          ],
        }}
        toImageSrc={(path) => `asset://${path}`}
      />,
    );

    expect(await screen.findByAltText("第01话 第 1 页")).toBeInTheDocument();

    // Slider hover shows thumbnail image inside bubble
    const slider = screen.getByRole("slider", { name: "阅读进度" });
    fireEvent.mouseMove(slider, { clientX: 60 });
    const bubble = screen.getByTestId("reader-slider-bubble");
    expect(bubble.querySelector("img.reader-slider-thumb")).toBeInTheDocument();

    // Press G to open page thumbnail grid and jump to page 3
    await user.keyboard("g");
    expect(screen.getByRole("dialog", { name: "页面概览" })).toBeInTheDocument();
    await user.click(screen.getByRole("button", { name: "跳转到第 3 页" }));
    expect(
      screen.queryByRole("dialog", { name: "页面概览" }),
    ).not.toBeInTheDocument();
    expect(screen.getByAltText("第01话 第 3 页")).toBeInTheDocument();

    // Switch to scroll mode and Ctrl+Wheel to adjust custom width percentage
    rerender(
      <ReaderView
        comic={{ ...comic, readMode: "scroll", lastReadAt: "2026-08-17 12:00:00" }}
        onBack={() => undefined}
        service={{
          scanChapters: async () => [
            {
              id: "local:a::第01话",
              comicId: "local:a",
              title: "第01话",
              path: "E:\\书架\\婚纱之中待到花火散去\\第01话",
              ordinal: 1,
              pageCount: 3,
              readProgressPage: 0,
              specialKind: "regular",
            },
          ],
          listPages: async () => [
            "E:\\书架\\婚纱之中待到花火散去\\第01话\\001.jpg",
            "E:\\书架\\婚纱之中待到花火散去\\第01话\\002.jpg",
            "E:\\书架\\婚纱之中待到花火散去\\第01话\\003.jpg",
          ],
        }}
        toImageSrc={(path) => `asset://${path}`}
      />,
    );

    const stage = container.querySelector(".reader-stage.scroll-mode") as HTMLElement;
    fireEvent.wheel(stage, { deltaY: -100, ctrlKey: true });
    const resetWidthBtn = screen.getByRole("button", { name: "重置条漫宽度" });
    expect(resetWidthBtn).toHaveTextContent("宽 76%");
    await user.click(resetWidthBtn);
    expect(
      screen.queryByRole("button", { name: "重置条漫宽度" }),
    ).not.toBeInTheDocument();
  });

  it("支持页级书签 B 快捷键、双页 Shift+P 跨页偏移、护眼滤镜与平移边界钳制", async () => {
    expect(clampPanOffset({ x: 9999, y: -9999 }, 2, 1000, 600)).toEqual({
      x: 500,
      y: -300,
    });
    expect(clampPanOffset({ x: 200, y: 200 }, 1, 1000, 600)).toEqual({
      x: 0,
      y: 0,
    });

    const user = userEvent.setup();
    const { container } = render(
      <ReaderView
        comic={{ ...comic, readMode: "spread", lastReadAt: "2026-08-17 12:00:00" }}
        onBack={() => undefined}
        service={{
          scanChapters: async () => [
            {
              id: "local:a::第01话",
              comicId: "local:a",
              title: "第01话",
              path: "E:\\书架\\婚纱之中待到花火散去\\第01话",
              ordinal: 1,
              pageCount: 3,
              readProgressPage: 0,
              specialKind: "regular",
            },
          ],
          listPages: async () => [
            "E:\\书架\\婚纱之中待到花火散去\\第01话\\001.jpg",
            "E:\\书架\\婚纱之中待到花火散去\\第01话\\002.jpg",
            "E:\\书架\\婚纱之中待到花火散去\\第01话\\003.jpg",
          ],
        }}
        toImageSrc={(path) => `asset://${path}`}
      />,
    );

    expect(await screen.findByAltText("第01话 第 1 页")).toBeInTheDocument();
    const offsetBtn = screen.getByRole("button", { name: "跨页偏移" });
    expect(offsetBtn).toHaveAttribute("aria-pressed", "false");
    await user.keyboard("{Shift>}P{/Shift}");
    expect(offsetBtn).toHaveAttribute("aria-pressed", "true");

    // Bookmark page 1 with B, advance, then jump back via bookmark modal
    await user.keyboard("b");
    expect(
      screen.getByRole("button", { name: "取消当前页书签" }),
    ).toBeInTheDocument();
    await user.keyboard("{ArrowRight}");
    expect(screen.getByAltText("第01话 第 3 页")).toBeInTheDocument();

    await user.click(screen.getByRole("button", { name: "打开书签列表" }));
    expect(screen.getByRole("dialog", { name: "书签列表" })).toBeInTheDocument();
    await user.click(screen.getByText("第 1 页"));
    expect(screen.getByAltText("第01话 第 1 页")).toBeInTheDocument();

    // Eye-care warm filter
    await user.click(screen.getByRole("button", { name: "更多" }));
    await user.click(screen.getByRole("button", { name: "暖色护眼" }));
    expect(container.querySelector(".reader-stage.filter-warm")).toBeInTheDocument();
  });

  it("左右点击热区快速连点翻页不会误触双击放大，仅双击画布中央才会放大", async () => {
    render(
      <ReaderView
        comic={comic}
        onBack={() => undefined}
        service={{
          scanChapters: async () => [
            {
              id: "local:a::第01话",
              comicId: "local:a",
              title: "第01话",
              path: "E:\\书架\\婚纱之中待到花火散去\\第01话",
              ordinal: 1,
              pageCount: 4,
              readProgressPage: 0,
              specialKind: "regular",
            },
          ],
          listPages: async () => [
            "E:\\书架\\婚纱之中待到花火散去\\第01话\\001.jpg",
            "E:\\书架\\婚纱之中待到花火散去\\第01话\\002.jpg",
            "E:\\书架\\婚纱之中待到花火散去\\第01话\\003.jpg",
            "E:\\书架\\婚纱之中待到花火散去\\第01话\\004.jpg",
          ],
        }}
        toImageSrc={(path) => `asset://${path}`}
      />,
    );

    expect(await screen.findByAltText("第01话 第 1 页")).toBeInTheDocument();
    const hitArea = screen.getByRole("button", { name: "点击翻页" });
    vi.spyOn(hitArea, "getBoundingClientRect").mockReturnValue({
      x: 0,
      y: 0,
      left: 0,
      top: 0,
      right: 1000,
      bottom: 800,
      width: 1000,
      height: 800,
      toJSON: () => ({}),
    } as DOMRect);

    // Rapid right-side clicks (simulate real browser click + click + dblclick sequence)
    fireEvent.click(hitArea, { clientX: 850, clientY: 400 });
    expect(screen.getByAltText("第01话 第 2 页")).toBeInTheDocument();
    fireEvent.click(hitArea, { clientX: 850, clientY: 400 });
    expect(screen.getByAltText("第01话 第 3 页")).toBeInTheDocument();
    fireEvent.doubleClick(hitArea, { clientX: 850, clientY: 400 });
    expect(screen.queryByRole("button", { name: "重置缩放" })).not.toBeInTheDocument();

    // Rapid left-side clicks (turn back) also must never trigger zoom
    fireEvent.click(hitArea, { clientX: 120, clientY: 400 });
    expect(screen.getByAltText("第01话 第 2 页")).toBeInTheDocument();
    fireEvent.click(hitArea, { clientX: 120, clientY: 400 });
    expect(screen.getByAltText("第01话 第 1 页")).toBeInTheDocument();
    fireEvent.doubleClick(hitArea, { clientX: 120, clientY: 400 });
    expect(screen.queryByRole("button", { name: "重置缩放" })).not.toBeInTheDocument();

    // Boundary jitter: doubleClick drifting into center right after a page-turn click must still be ignored
    fireEvent.doubleClick(hitArea, { clientX: 500, clientY: 400 });
    expect(screen.queryByRole("button", { name: "重置缩放" })).not.toBeInTheDocument();

    // After the brief guard window, double-clicking the center zone zooms in to 200%,
    // without flickering chrome, and double-clicking either left or right edge resets
    // cleanly back to 100% with zero accidental page turns.
    const realNow = Date.now;
    const futureNow = realNow() + 1000;
    vi.spyOn(Date, "now").mockReturnValue(futureNow);
    try {
      // Turn to page 2 first so both prev and next pages exist for regression verification
      fireEvent.click(hitArea, { clientX: 850, clientY: 400 });
      expect(screen.getByAltText("第01话 第 2 页")).toBeInTheDocument();

      vi.spyOn(Date, "now").mockReturnValue(futureNow + 1000);
      const readerSection = hitArea.closest("section.reader-view") as HTMLElement;
      expect(readerSection).not.toHaveClass("chrome-hidden");

      // Center double-click (real browser click(1) -> click(2) -> dblclick) zooms to 200% with no chrome flicker
      fireEvent.click(hitArea, { clientX: 500, clientY: 400, detail: 1 });
      expect(readerSection).not.toHaveClass("chrome-hidden");
      fireEvent.click(hitArea, { clientX: 500, clientY: 400, detail: 2 });
      expect(readerSection).not.toHaveClass("chrome-hidden");
      fireEvent.doubleClick(hitArea, { clientX: 500, clientY: 400 });
      expect(screen.getByRole("button", { name: "重置缩放" })).toHaveTextContent("200%");
      expect(readerSection).not.toHaveClass("chrome-hidden");

      // Zoomed: double-clicking LEFT edge (clientX: 120) resets to 100% AND keeps page 2 unchanged
      fireEvent.click(hitArea, { clientX: 120, clientY: 400, detail: 1 });
      expect(screen.getByAltText("第01话 第 2 页")).toBeInTheDocument();
      fireEvent.click(hitArea, { clientX: 120, clientY: 400, detail: 2 });
      expect(screen.getByAltText("第01话 第 2 页")).toBeInTheDocument();
      fireEvent.doubleClick(hitArea, { clientX: 120, clientY: 400 });
      expect(screen.queryByRole("button", { name: "重置缩放" })).not.toBeInTheDocument();
      expect(screen.getByAltText("第01话 第 2 页")).toBeInTheDocument();

      // Re-zoom at center, then double-click RIGHT edge (clientX: 850) -> resets to 100% AND keeps page 2 unchanged
      fireEvent.doubleClick(hitArea, { clientX: 500, clientY: 400 });
      expect(screen.getByRole("button", { name: "重置缩放" })).toHaveTextContent("200%");
      fireEvent.click(hitArea, { clientX: 850, clientY: 400, detail: 1 });
      expect(screen.getByAltText("第01话 第 2 页")).toBeInTheDocument();
      fireEvent.click(hitArea, { clientX: 850, clientY: 400, detail: 2 });
      expect(screen.getByAltText("第01话 第 2 页")).toBeInTheDocument();
      fireEvent.doubleClick(hitArea, { clientX: 850, clientY: 400 });
      expect(screen.queryByRole("button", { name: "重置缩放" })).not.toBeInTheDocument();
      expect(screen.getByAltText("第01话 第 2 页")).toBeInTheDocument();
    } finally {
      vi.restoreAllMocks();
    }
  });

  it("Ctrl+滚轮以非被动监听 preventDefault 阻止浏览器缩放，且无页码变化时不清空放大状态", async () => {
    const user = userEvent.setup();
    const { container } = render(
      <ReaderView
        comic={comic}
        onBack={() => undefined}
        service={{
          scanChapters: async () => [
            {
              id: "local:a::第01话",
              comicId: "local:a",
              title: "第01话",
              path: "E:\\书架\\婚纱之中待到花火散去\\第01话",
              ordinal: 1,
              pageCount: 2,
              readProgressPage: 0,
              specialKind: "regular",
            },
          ],
          listPages: async () => [
            "E:\\书架\\婚纱之中待到花火散去\\第01话\\001.jpg",
            "E:\\书架\\婚纱之中待到花火散去\\第01话\\002.jpg",
          ],
        }}
        toImageSrc={(path) => `asset://${path}`}
      />,
    );

    expect(await screen.findByAltText("第01话 第 1 页")).toBeInTheDocument();
    const stage = container.querySelector(".reader-stage") as HTMLElement;

    // Ctrl + Wheel up zooms in and explicitly calls preventDefault()
    const zoomInEvent = createEvent.wheel(stage, {
      deltaY: -120,
      ctrlKey: true,
      clientX: 500,
      clientY: 400,
      cancelable: true,
    });
    fireEvent(stage, zoomInEvent);
    expect(zoomInEvent.defaultPrevented).toBe(true);
    expect(screen.getByRole("button", { name: "重置缩放" })).toHaveTextContent("125%");

    // At first page of first chapter, pressing ArrowLeft does not turn page and must preserve zoom
    await user.keyboard("{ArrowLeft}");
    expect(screen.getByAltText("第01话 第 1 页")).toBeInTheDocument();
    expect(screen.getByRole("button", { name: "重置缩放" })).toHaveTextContent("125%");

    // Turning to page 2 actually changes page and resets zoom back to 100%
    await user.keyboard("{ArrowRight}");
    expect(screen.getByAltText("第01话 第 2 页")).toBeInTheDocument();
    expect(screen.queryByRole("button", { name: "重置缩放" })).not.toBeInTheDocument();

    // Ctrl + Wheel up then down resets cleanly while preventing browser zoom
    const zoomInAgain = createEvent.wheel(stage, {
      deltaY: -120,
      ctrlKey: true,
      cancelable: true,
    });
    fireEvent(stage, zoomInAgain);
    expect(zoomInAgain.defaultPrevented).toBe(true);
    expect(screen.getByRole("button", { name: "重置缩放" })).toHaveTextContent("125%");

    // At last page of last chapter, pressing ArrowRight has no target page/chapter -> preserves zoom
    await user.keyboard("{ArrowRight}");
    expect(screen.getByAltText("第01话 第 2 页")).toBeInTheDocument();
    expect(screen.getByRole("button", { name: "重置缩放" })).toHaveTextContent("125%");

    const zoomOutEvent = createEvent.wheel(stage, {
      deltaY: 120,
      ctrlKey: true,
      cancelable: true,
    });
    fireEvent(stage, zoomOutEvent);
    expect(zoomOutEvent.defaultPrevented).toBe(true);
    expect(screen.queryByRole("button", { name: "重置缩放" })).not.toBeInTheDocument();
  });

  it("在 listenExtractProgress 异步返回前卸载组件时会立即调用 unlisten 防止泄漏", async () => {
    const unlistenSpy = vi.fn();
    let resolveListen!: (fn: () => void) => void;
    vi.mocked(listenExtractProgress).mockImplementationOnce(
      () =>
        new Promise<() => void>((resolve) => {
          resolveListen = resolve;
        }),
    );

    const { unmount } = render(<ReaderView onBack={() => undefined} />);
    unmount();
    resolveListen(unlistenSpy);

    await waitFor(() => {
      expect(unlistenSpy).toHaveBeenCalledTimes(1);
    });
  });

  it("listPageMetas 预知宽高实现双页横图首帧零跳变、修复倒翻末页奇偶错位并向前预加载 >= 2 页", async () => {
    const user = userEvent.setup();
    const { container } = render(
      <ReaderView
        comic={{
          ...comic,
          readMode: "spread",
          prefsCustomized: true,
        }}
        onBack={() => undefined}
        service={{
          scanChapters: async () => [
            {
              id: "local:a::第01话",
              comicId: "local:a",
              title: "第01话",
              path: "E:\\书架\\婚纱之中待到花火散去\\第01话.cbz",
              ordinal: 1,
              pageCount: 4,
              readProgressPage: 0,
              specialKind: "regular",
            },
            {
              id: "local:a::第02话",
              comicId: "local:a",
              title: "第02话",
              path: "E:\\书架\\婚纱之中待到花火散去\\第02话.cbz",
              ordinal: 2,
              pageCount: 2,
              readProgressPage: 0,
              specialKind: "regular",
            },
          ],
          listPages: async () => [],
          listPageMetas: async (chapterPath) =>
            chapterPath.includes("第02话")
              ? [
                  { src: "zip://E:/书架/a/第02话.cbz::001.jpg", width: 800, height: 1200 },
                  { src: "zip://E:/书架/a/第02话.cbz::002.jpg", width: 800, height: 1200 },
                ]
              : [
                  { src: "zip://E:/书架/a/第01话.cbz::001.jpg", width: 800, height: 1200 },
                  // Page 2 (index 1) is a wide double-page spread: must render solo immediately without waiting for onLoad!
                  { src: "zip://E:/书架/a/第01话.cbz::002.jpg", width: 1600, height: 1200 },
                  { src: "zip://E:/书架/a/第01话.cbz::003.jpg", width: 800, height: 1200 },
                  { src: "zip://E:/书架/a/第01话.cbz::004.jpg", width: 800, height: 1200 },
                ],
        }}
        toImageSrc={(path) => (path.startsWith("zip://") ? `comic://${path}` : `asset://${path}`)}
      />,
    );

    // Page 1 (cover solo)
    expect(await screen.findByAltText("第01话 第 1 页")).toHaveAttribute(
      "src",
      "comic://zip://E:/书架/a/第01话.cbz::001.jpg",
    );
    expect(screen.queryByAltText("第01话 第 2 页")).not.toBeInTheDocument();

    // Advance to page 2 (landscape 1600x1200): solo on very first frame without any onLoad
    await user.keyboard("{ArrowRight}");
    expect(screen.getByAltText("第01话 第 2 页")).toBeInTheDocument();
    expect(screen.queryByAltText("第01话 第 3 页")).not.toBeInTheDocument();

    // Advance to pages 3-4 paired
    await user.keyboard("{ArrowRight}");
    const page3Img = screen.getByAltText("第01话 第 3 页");
    expect(page3Img).toBeInTheDocument();
    expect(screen.getByAltText("第01话 第 4 页")).toBeInTheDocument();

    // Preload <img> tags are deferred until primary image finishes loading (avoids ZIP lock contention)
    expect(
      container.querySelectorAll<HTMLImageElement>(".reader-preload img"),
    ).toHaveLength(0);
    fireEvent.load(page3Img);

    // Verify backward preloading renders >= 2 previous pages (pages 1 & 2) in .reader-preload
    const preloadImgs = Array.from(
      container.querySelectorAll<HTMLImageElement>(".reader-preload img"),
    ).map((el) => el.getAttribute("src"));
    expect(preloadImgs).toContain("comic://zip://E:/书架/a/第01话.cbz::001.jpg");
    expect(preloadImgs).toContain("comic://zip://E:/书架/a/第01话.cbz::002.jpg");

    // Advance into Chapter 2, then step backward to Chapter 1 last spread -> must pair 3-4 (index 2), NOT solo 4!
    await user.keyboard("{ArrowRight}");
    expect(await screen.findByAltText("第02话 第 1 页")).toBeInTheDocument();
    await user.keyboard("{ArrowLeft}");
    expect(await screen.findByAltText("第01话 第 3 页")).toBeInTheDocument();
    expect(screen.getByAltText("第01话 第 4 页")).toBeInTheDocument();
  });

  it("条漫模式基于预知宽高二分偏移虚拟化、兼容 clientHeight === 0，并在可视区上方高度修正时执行 Scroll Anchoring", async () => {
    // Pure virtualizer math checks: O(log N) binary search + viewport window bounds
    const est = Array.from({ length: 120 }, () => 1000);
    const offsets = buildScrollOffsets(120, est, new Map(), 0);
    expect(offsets[0]).toBe(0);
    expect(offsets[60]).toBe(60_000);
    expect(offsets[120]).toBe(120_000);
    expect(findPageIndexAtOffset(offsets, 60_500)).toBe(60);

    // Real viewport (800px) at scrollTop=50,000 mounts only [48800, 51600] => pages 48..51 (4 pages!)
    const realWin = computeVirtualWindow(offsets, 50_000, 800, 0, 50);
    expect(realWin.startIndex).toBe(48);
    expect(realWin.endIndex).toBe(51);
    expect(realWin.endIndex - realWin.startIndex + 1).toBe(4);
    expect(realWin.topSpacerHeight).toBe(48_000);
    expect(realWin.bottomSpacerHeight).toBe(120_000 - 52_000);

    // jsdom fallback (clientHeight === 0) mounts small deterministic slice around anchor
    const jsdomWin = computeVirtualWindow(offsets, 60_000, 0, 0, 60);
    expect(jsdomWin.startIndex).toBe(58);
    expect(jsdomWin.endIndex).toBe(63);

    // Integration: 120 pages with known 800x1600 dimensions (aspect ratio 2:1 -> at 920px col width = 1840px/page)
    const metas = Array.from({ length: 120 }, (_, idx) => ({
      src: `E:\\书架\\条漫\\第01话\\${String(idx + 1).padStart(3, "0")}.jpg`,
      width: 800,
      height: 1600,
    }));

    const { container } = render(
      <ReaderView
        comic={{ ...comic, readMode: "scroll", prefsCustomized: true }}
        onBack={() => undefined}
        service={{
          scanChapters: async () => [
            {
              id: "local:a::第01话",
              comicId: "local:a",
              title: "第01话",
              path: "E:\\书架\\条漫\\第01话",
              ordinal: 1,
              pageCount: 120,
              readProgressPage: 0,
              specialKind: "regular",
            },
          ],
          listPages: async () => [],
          listPageMetas: async () => metas,
        }}
        toImageSrc={(path) => `asset://${path}`}
      />,
    );

    const firstImg = await screen.findByAltText("第01话 第 1 页");
    expect(firstImg).toHaveAttribute("decoding", "async");
    // In jsdom (clientHeight === 0), mounts only fallback slice (<= 6 pages, far below 51!)
    const mountedInitial = container.querySelectorAll(".reader-scroll img.reader-page-image");
    expect(mountedInitial.length).toBeLessThanOrEqual(6);

    // Seek to page 60 (index 60): scrollTop must jump to exact aspect-ratio prefix sum 60 * 1840
    const stage = container.querySelector(".reader-stage.scroll-mode") as HTMLElement;
    const slider = screen.getByRole("slider", { name: "阅读进度" });
    fireEvent.change(slider, { target: { value: "60" } });
    expect(stage.scrollTop).toBe(60 * 1840);
    expect(screen.getByAltText("第01话 第 61 页")).toBeInTheDocument();

    // Scroll Anchoring: page 59 (index 58, strictly above scrollTop) measures taller (+500px) -> compensates scrollTop by +500
    const aboveImg = container.querySelector<HTMLImageElement>('img[data-index="58"]');
    expect(aboveImg).not.toBeNull();
    Object.defineProperty(aboveImg!, "offsetHeight", {
      value: 1840 + 500,
      configurable: true,
    });
    fireEvent.load(aboveImg!);
    expect(stage.scrollTop).toBe(60 * 1840 + 500);
  });

  it("条漫模式在当前同 pageIndex 中段跳回本页顶部时立即滚回 offsets[idx]，且后续继续下滑跨页不反弹", async () => {
    const user = userEvent.setup();
    const rafQueue: FrameRequestCallback[] = [];
    const rafSpy = vi
      .spyOn(window, "requestAnimationFrame")
      .mockImplementation((cb) => {
        rafQueue.push(cb);
        return rafQueue.length;
      });
    const cancelRafSpy = vi
      .spyOn(window, "cancelAnimationFrame")
      .mockImplementation(() => undefined);

    try {
      const metas = Array.from({ length: 10 }, (_, idx) => ({
        src: `E:\\书架\\条漫\\第01话\\${idx + 1}.jpg`,
        width: 920,
        height: 1000,
      }));
      const { container } = render(
        <ReaderView
          comic={{
            ...comic,
            readMode: "scroll",
            prefsCustomized: true,
          }}
          onBack={() => undefined}
          service={{
            scanChapters: async () => [
              {
                id: "local:a::第01话",
                comicId: "local:a",
                title: "第01话",
                path: "E:\\书架\\条漫\\第01话",
                ordinal: 1,
                pageCount: 10,
                readProgressPage: 2,
                specialKind: "regular",
              },
            ],
            listPages: async () => [],
            listPageMetas: async () => metas,
          }}
          toImageSrc={(path) => `asset://${path}`}
        />,
      );

      expect(await screen.findByAltText("第01话 第 3 页")).toBeInTheDocument();
      const stage = container.querySelector(".reader-stage.scroll-mode") as HTMLElement;
      expect(stage.scrollTop).toBe(2000);

      // User scrolls to midpoint of page 3 (pageIndex stays 2)
      stage.scrollTop = 2450;
      fireEvent.scroll(stage);
      act(() => {
        while (rafQueue.length > 0) {
          rafQueue.shift()?.(16);
        }
      });
      expect(stage.scrollTop).toBe(2450);

      // Open thumbnail grid (G) and click page 3 (same pageIndex === 2) -> must immediately scroll back to offsets[2] = 2000!
      await user.keyboard("g");
      await user.click(screen.getByRole("button", { name: "跳转到第 3 页" }));
      expect(stage.scrollTop).toBe(2000);

      // Continue scrolling down into page 4 (offsets[3] = 3000) -> pageIndex becomes 3 and scrollTop must NOT snap back to 2000!
      stage.scrollTop = 3150;
      fireEvent.scroll(stage);
      act(() => {
        while (rafQueue.length > 0) {
          rafQueue.shift()?.(32);
        }
      });
      expect(stage.scrollTop).toBe(3150);
      expect(screen.getByRole("button", { name: "4 / 10" })).toBeInTheDocument();
    } finally {
      rafSpy.mockRestore();
      cancelRafSpy.mockRestore();
    }
  });

  it("启用后端微缩图管线时，未就绪的概览与进度条悬停显示轻量骨架占位而非原图加载风暴", async () => {
    const user = userEvent.setup();
    let resolveThumbs!: (thumbs: string[]) => void;
    const getPageThumbnails = vi.fn(
      () =>
        new Promise<string[]>((resolve) => {
          resolveThumbs = resolve;
        }),
    );

    render(
      <ReaderView
        comic={comic}
        onBack={() => undefined}
        service={{
          scanChapters: async () => [
            {
              id: "local:a::第01话",
              comicId: "local:a",
              title: "第01话",
              path: "E:\\书架\\婚纱之中待到花火散去\\第01话",
              ordinal: 1,
              pageCount: 3,
              readProgressPage: 0,
              specialKind: "regular",
            },
          ],
          listPages: async () => [
            "E:\\书架\\a\\001.jpg",
            "E:\\书架\\a\\002.jpg",
            "E:\\书架\\a\\003.jpg",
          ],
          getPageThumbnails,
        }}
        toImageSrc={(path) => `asset://${path}`}
      />,
    );

    expect(await screen.findByAltText("第01话 第 1 页")).toBeInTheDocument();

    // Hover scrubber before thumbnails resolve -> skeleton box, NO original <img>
    const slider = screen.getByRole("slider", { name: "阅读进度" });
    fireEvent.mouseMove(slider, { clientX: 60 });
    const bubble = screen.getByTestId("reader-slider-bubble");
    expect(bubble.querySelector('[data-testid="reader-slider-skeleton"]')).toBeInTheDocument();
    expect(bubble.querySelector("img.reader-slider-thumb")).not.toBeInTheDocument();

    // Open grid (G) before thumbnails resolve -> 3 skeletons, ZERO original <img> tags inside dialog
    await user.keyboard("g");
    const gridDialog = screen.getByRole("dialog", { name: "页面概览" });
    expect(gridDialog.querySelectorAll('[data-testid="reader-grid-skeleton"]')).toHaveLength(3);
    expect(gridDialog.querySelectorAll("img")).toHaveLength(0);

    // Resolve micro-thumbnails -> real thumbnail <img> tags appear cleanly
    await act(async () => {
      resolveThumbs([
        "E:\\书架\\.thumbs\\001.webp",
        "E:\\书架\\.thumbs\\002.webp",
        "E:\\书架\\.thumbs\\003.webp",
      ]);
    });
    await waitFor(() => {
      const thumbImgs = gridDialog.querySelectorAll("img");
      expect(thumbImgs).toHaveLength(3);
      expect(thumbImgs[0]).toHaveAttribute("src", "asset://E:\\书架\\.thumbs\\001.webp");
    });
  });

  it("全屏状态下按 Esc 优先退出全屏并留在阅读器当前页，再次按 Esc 才返回书库", async () => {
    const user = userEvent.setup();
    const onBack = vi.fn();
    let fullscreenEl: Element | null = null;
    const origFsDesc = Object.getOwnPropertyDescriptor(
      Document.prototype,
      "fullscreenElement",
    );
    const origExitFs = document.exitFullscreen;
    const exitFullscreenMock = vi.fn(async () => {
      fullscreenEl = null;
      document.dispatchEvent(new Event("fullscreenchange"));
    });
    Object.defineProperty(document, "fullscreenElement", {
      configurable: true,
      get: () => fullscreenEl,
    });
    Object.defineProperty(document, "exitFullscreen", {
      configurable: true,
      value: exitFullscreenMock,
    });

    try {
      render(
        <ReaderView
          comic={comic}
          onBack={onBack}
          service={{
            scanChapters: async () => [
              {
                id: "local:a::第01话",
                comicId: "local:a",
                title: "第01话",
                path: "E:\\书架\\婚纱之中待到花火散去\\第01话",
                ordinal: 1,
                pageCount: 2,
                readProgressPage: 0,
                specialKind: "regular",
              },
            ],
            listPages: async () => ["E:\\书架\\a\\001.jpg", "E:\\书架\\a\\002.jpg"],
          }}
          toImageSrc={(path) => `asset://${path}`}
        />,
      );

      expect(await screen.findByAltText("第01话 第 1 页")).toBeInTheDocument();

      // Simulate system-level fullscreen enter (e.g. F11 / browser fullscreen)
      act(() => {
        fullscreenEl = document.documentElement;
        document.dispatchEvent(new Event("fullscreenchange"));
      });

      // 1st Escape: exits fullscreen, stays on page 1, does NOT call onBack
      await user.keyboard("{Escape}");
      expect(exitFullscreenMock).toHaveBeenCalledTimes(1);
      expect(onBack).not.toHaveBeenCalled();
      expect(screen.getByAltText("第01话 第 1 页")).toBeInTheDocument();

      // 2nd Escape: now not fullscreen -> returns to library
      await user.keyboard("{Escape}");
      expect(onBack).toHaveBeenCalledTimes(1);
    } finally {
      if (origFsDesc) {
        Object.defineProperty(Document.prototype, "fullscreenElement", origFsDesc);
      } else {
        delete (document as unknown as Record<string, unknown>).fullscreenElement;
      }
      Object.defineProperty(document, "exitFullscreen", {
        configurable: true,
        value: origExitFs,
      });
    }
  });

  it("条漫自动阅读支持 rAF 连续平滑滚屏与 1x/1.5x/2x/3x 速度档位切换", async () => {
    const user = userEvent.setup();
    const rafCallbacks: FrameRequestCallback[] = [];
    const rafSpy = vi
      .spyOn(window, "requestAnimationFrame")
      .mockImplementation((cb) => {
        rafCallbacks.push(cb);
        return rafCallbacks.length;
      });
    const cancelRafSpy = vi
      .spyOn(window, "cancelAnimationFrame")
      .mockImplementation(() => undefined);

    try {
      const { container } = render(
        <ReaderView
          comic={{ ...comic, readMode: "scroll", prefsCustomized: true }}
          onBack={() => undefined}
          service={{
            scanChapters: async () => [
              {
                id: "local:a::第01话",
                comicId: "local:a",
                title: "第01话",
                path: "E:\\书架\\a\\第01话",
                ordinal: 1,
                pageCount: 5,
                readProgressPage: 0,
                specialKind: "regular",
              },
            ],
            listPages: async () => [
              "E:\\书架\\a\\1.jpg",
              "E:\\书架\\a\\2.jpg",
              "E:\\书架\\a\\3.jpg",
              "E:\\书架\\a\\4.jpg",
              "E:\\书架\\a\\5.jpg",
            ],
          }}
          toImageSrc={(path) => `asset://${path}`}
        />,
      );

      expect(await screen.findByAltText("第01话 第 1 页")).toBeInTheDocument();
      const stage = container.querySelector(".reader-stage.scroll-mode") as HTMLElement;
      Object.defineProperty(stage, "scrollHeight", { value: 4500, configurable: true });
      Object.defineProperty(stage, "clientHeight", { value: 800, configurable: true });
      stage.scrollTop = 0;

      // Enable auto-play via P -> toolbar shows speed button defaulting to 1x
      await user.keyboard("p");
      const speedBtn = screen.getByRole("button", { name: "切换自动阅读速度" });
      expect(speedBtn).toHaveTextContent("1x");

      // Step rAF at 1x over 100ms (75 px/s * 0.1s = 7.5 -> 7px)
      act(() => {
        const cb1 = rafCallbacks.pop();
        cb1?.(1000);
        const cb2 = rafCallbacks.pop();
        cb2?.(1100);
      });
      const scrolledAt1x = stage.scrollTop;
      expect(scrolledAt1x).toBeGreaterThanOrEqual(7);

      // Cycle speed to 1.5x -> 2x
      await user.click(speedBtn);
      expect(speedBtn).toHaveTextContent("1.5x");
      await user.click(speedBtn);
      expect(speedBtn).toHaveTextContent("2x");

      const before2x = stage.scrollTop;
      act(() => {
        const cb1 = rafCallbacks.pop();
        cb1?.(2000);
        const cb2 = rafCallbacks.pop();
        cb2?.(2100);
      });
      // At 2x over 100ms: 150 px/s * 0.1s = 15px (~2x of 1x!)
      expect(stage.scrollTop - before2x).toBeGreaterThanOrEqual(15);
    } finally {
      rafSpy.mockRestore();
      cancelRafSpy.mockRestore();
    }
  });

  it("单书偏好支持无 lastReadAt 时的 prefsCustomized 恢复、全维度持久化，以及韩漫/条漫智能初始预设", async () => {
    const user = userEvent.setup();
    const onComicChange = vi.fn();

    // 1. Unread comic (lastReadAt = null) with prefsCustomized = true must restore ALL persisted prefs
    const customizedUnread: LibraryComic = {
      ...comic,
      lastReadAt: null,
      prefsCustomized: true,
      readingDirection: "rtl",
      fitMode: "width",
      readMode: "spread",
      spreadOffset: true,
      imageFilter: "warm",
      scrollWidth: 80,
    };

    const { container, rerender } = render(
      <ReaderView
        comic={customizedUnread}
        onBack={() => undefined}
        onComicChange={onComicChange}
        service={{
          scanChapters: async () => [
            {
              id: "local:a::第01话",
              comicId: "local:a",
              title: "第01话",
              path: "E:\\书架\\a\\第01话",
              ordinal: 1,
              pageCount: 2,
              readProgressPage: 0,
              specialKind: "regular",
            },
          ],
          listPages: async () => ["E:\\书架\\a\\1.jpg", "E:\\书架\\a\\2.jpg"],
        }}
        toImageSrc={(path) => `asset://${path}`}
      />,
    );

    expect(await screen.findByAltText("第01话 第 1 页")).toBeInTheDocument();
    expect(screen.getByRole("button", { name: "跨页偏移" })).toHaveAttribute(
      "aria-pressed",
      "true",
    );
    expect(container.querySelector(".reader-stage.filter-warm")).toBeInTheDocument();

    // Toggling spreadOffset & imageFilter & scrollWidth persists full prefs with prefsCustomized: true
    await user.click(screen.getByRole("button", { name: "跨页偏移" }));
    expect(onComicChange).toHaveBeenLastCalledWith(
      expect.objectContaining({
        readingDirection: "rtl",
        fitMode: "width",
        readMode: "spread",
        spreadOffset: false,
        imageFilter: "warm",
        scrollWidth: 80,
        prefsCustomized: true,
      }),
    );

    await user.click(screen.getByRole("button", { name: "更多" }));
    await user.click(screen.getByRole("button", { name: "锐化去灰" }));
    expect(onComicChange).toHaveBeenLastCalledWith(
      expect.objectContaining({
        imageFilter: "contrast",
        prefsCustomized: true,
      }),
    );

    await user.click(screen.getByRole("button", { name: "滚动" }));
    await user.click(screen.getByRole("button", { name: "宽屏" }));
    expect(onComicChange).toHaveBeenLastCalledWith(
      expect.objectContaining({
        readMode: "scroll",
        scrollWidth: 86,
        prefsCustomized: true,
      }),
    );

    // 2. Truly uncustomized new comic tagged with "韩漫" automatically starts in "scroll" mode
    const webtoonComic: LibraryComic = {
      ...comic,
      id: "local:webtoon",
      name: "我独自升级",
      tags: ["韩漫", "热血"],
      lastReadAt: null,
      prefsCustomized: false,
      readMode: "page",
    };
    rerender(
      <ReaderView
        comic={webtoonComic}
        onBack={() => undefined}
        service={{
          scanChapters: async () => [
            {
              id: "local:webtoon::第01话",
              comicId: "local:webtoon",
              title: "第01话",
              path: "E:\\书架\\webtoon\\第01话",
              ordinal: 1,
              pageCount: 1,
              readProgressPage: 0,
              specialKind: "regular",
            },
          ],
          listPages: async () => ["E:\\书架\\webtoon\\1.jpg"],
        }}
        toImageSrc={(path) => `asset://${path}`}
      />,
    );
    expect(container.querySelector(".reader-stage.scroll-mode")).toBeInTheDocument();
  });

  it("C-08 模态穿透隔离、原生按钮/滑块放行与 Esc 分层退出栈（目录/缩放优先于退出阅读器）", async () => {
    const user = userEvent.setup();
    const onBack = vi.fn();
    render(
      <ReaderView
        comic={comic}
        onBack={onBack}
        service={{
          scanChapters: async () => [
            {
              id: "local:a::第01话",
              comicId: "local:a",
              title: "第01话",
              path: "E:\\书架\\a\\第01话",
              ordinal: 1,
              pageCount: 3,
              readProgressPage: 0,
              specialKind: "regular",
            },
            {
              id: "local:a::第02话",
              comicId: "local:a",
              title: "第02话",
              path: "E:\\书架\\a\\第02话",
              ordinal: 2,
              pageCount: 2,
              readProgressPage: 0,
              specialKind: "regular",
            },
          ],
          listPages: async (chapterPath) =>
            chapterPath.includes("第02话")
              ? ["E:\\书架\\a\\ch2-1.jpg", "E:\\书架\\a\\ch2-2.jpg"]
              : [
                  "E:\\书架\\a\\1.jpg",
                  "E:\\书架\\a\\2.jpg",
                  "E:\\书架\\a\\3.jpg",
                ],
        }}
        toImageSrc={(path) => `asset://${path}`}
      />,
    );

    expect(await screen.findByAltText("第01话 第 1 页")).toBeInTheDocument();

    // 1. Open help modal (?): ArrowRight / Space / B / P must NOT penetrate to background reader
    await user.keyboard("?");
    expect(screen.getByRole("dialog", { name: "快捷键" })).toBeInTheDocument();
    await user.keyboard("{ArrowRight}bp");
    expect(screen.getByAltText("第01话 第 1 页")).toBeInTheDocument();
    expect(
      screen.queryByRole("button", { name: "停止自动阅读" }),
    ).not.toBeInTheDocument();
    // Esc closes help dialog first
    await user.keyboard("{Escape}");
    expect(
      screen.queryByRole("dialog", { name: "快捷键" }),
    ).not.toBeInTheDocument();
    expect(onBack).not.toHaveBeenCalled();

    // 2. Focus on range slider -> ArrowRight / PageDown must NOT hijack to turn page or chapter
    const slider = screen.getByRole("slider", { name: "阅读进度" });
    slider.focus();
    fireEvent.keyDown(slider, { key: "ArrowRight", bubbles: true });
    fireEvent.keyDown(slider, { key: "PageDown", bubbles: true });
    expect(screen.getByAltText("第01话 第 1 页")).toBeInTheDocument();

    // 3. Focus on toolbar button -> Space must NOT be hijacked to advance background page
    const chaptersBtn = screen.getByRole("button", { name: "目录" });
    chaptersBtn.focus();
    const spaceEvt = createEvent.keyDown(chaptersBtn, {
      key: " ",
      bubbles: true,
      cancelable: true,
    });
    fireEvent(chaptersBtn, spaceEvt);
    expect(spaceEvt.defaultPrevented).toBe(false);
    expect(screen.getByAltText("第01话 第 1 页")).toBeInTheDocument();

    // 4. Esc stack: closes chapters drawer before calling onBack
    await user.click(chaptersBtn);
    expect(screen.getByLabelText("章节")).toBeInTheDocument();
    await user.keyboard("{Escape}");
    expect(screen.queryByLabelText("章节")).not.toBeInTheDocument();
    expect(onBack).not.toHaveBeenCalled();

    // 5. Esc stack: resets zoomScale > 1 before calling onBack
    const stageHit = screen.getByRole("button", { name: "点击翻页" });
    fireEvent.doubleClick(stageHit, { clientX: 200, clientY: 200 });
    expect(screen.getByRole("button", { name: "重置缩放" })).toBeInTheDocument();
    await user.keyboard("{Escape}");
    expect(
      screen.queryByRole("button", { name: "重置缩放" }),
    ).not.toBeInTheDocument();
    expect(onBack).not.toHaveBeenCalled();

    // Final Esc exits reader
    await user.keyboard("{Escape}");
    expect(onBack).toHaveBeenCalledTimes(1);
  });

  it("C-09 & P-05 条漫短尾页触底完读、跳过多余 peekFirstPage 及非无缝间距不双算", async () => {
    // Non-seamless gap math: bottomSpacerHeight subtracts CSS grid gap
    const spacedOffsets = buildScrollOffsets(4, [500, 500, 500, 500], new Map(), 14);
    const spacedWin = computeVirtualWindow(spacedOffsets, 0, 400, 14, 0);
    expect(spacedWin.bottomSpacerHeight).toBe(
      Math.max(0, spacedOffsets[4] - spacedOffsets[spacedWin.endIndex + 1] - 14),
    );

    const peekFirstPage = vi.fn().mockResolvedValue("E:\\书架\\a\\ch2-1.jpg");
    const rafSpy = vi
      .spyOn(window, "requestAnimationFrame")
      .mockImplementation((cb: FrameRequestCallback) => {
        cb(0);
        return 1;
      });
    try {
      const { container } = render(
        <ReaderView
          comic={{ ...comic, readMode: "scroll", prefsCustomized: true }}
          onBack={() => undefined}
          service={{
            scanChapters: async () => [
              {
                id: "local:a::第01话",
                comicId: "local:a",
                title: "第01话",
                path: "E:\\书架\\a\\第01话",
                ordinal: 1,
                pageCount: 3,
                readProgressPage: 0,
                specialKind: "regular",
              },
              {
                id: "local:a::第02话",
                comicId: "local:a",
                title: "第02话",
                path: "E:\\书架\\a\\第02话",
                ordinal: 2,
                pageCount: 1,
                readProgressPage: 0,
                specialKind: "regular",
              },
            ],
            listPages: async () => [],
            listPageMetas: async () => [
              { src: "E:\\书架\\a\\1.jpg", width: 920, height: 1000 },
              { src: "E:\\书架\\a\\2.jpg", width: 920, height: 1000 },
              // Short credit tail page (150px < viewportHeight / 2)
              { src: "E:\\书架\\a\\3.jpg", width: 920, height: 150 },
            ],
            peekFirstPage,
          }}
          toImageSrc={(path) => `asset://${path}`}
        />,
      );

      expect(await screen.findByAltText("第01话 第 1 页")).toBeInTheDocument();
      // Scroll mode must skip unnecessary peekFirstPage
      expect(peekFirstPage).not.toHaveBeenCalled();

      const stage = container.querySelector(".reader-stage.scroll-mode") as HTMLElement;
      Object.defineProperty(stage, "clientHeight", { value: 900, configurable: true });
      Object.defineProperty(stage, "scrollHeight", { value: 2150, configurable: true });
      stage.scrollTop = 1250; // 1250 + 900 === 2150 (at bottom)
      fireEvent.scroll(stage);

      await waitFor(() => {
        expect(screen.getByRole("button", { name: "3 / 3" })).toBeInTheDocument();
      });
    } finally {
      rafSpy.mockRestore();
    }
  });

  it("E-02 阅读遥测按单页驻留 >= 1500ms 去重记页并在退出阅读器时上报真实阅读时长", async () => {
    vi.useFakeTimers({ shouldAdvanceTime: true });
    try {
      const recordTelemetry = vi.fn().mockResolvedValue(undefined);
      const { unmount } = render(
        <ReaderView
          comic={comic}
          onBack={() => undefined}
          service={{
            scanChapters: async () => [
              {
                id: "local:a::第01话",
                comicId: "local:a",
                title: "第01话",
                path: "E:\\书架\\a\\第01话",
                ordinal: 1,
                pageCount: 3,
                readProgressPage: 0,
                specialKind: "regular",
              },
            ],
            listPages: async () => [
              "E:\\书架\\a\\1.jpg",
              "E:\\书架\\a\\2.jpg",
              "E:\\书架\\a\\3.jpg",
            ],
            recordTelemetry,
          }}
          toImageSrc={(path) => `asset://${path}`}
        />,
      );

      expect(await screen.findByAltText("第01话 第 1 页")).toBeInTheDocument();

      // Dwell 2.1s on page 1 -> qualifies as 1 read page and >= 2s duration
      await act(async () => {
        await vi.advanceTimersByTimeAsync(2100);
      });

      // Unmount flushes telemetry
      unmount();

      expect(recordTelemetry).toHaveBeenCalledWith(
        comic.id,
        "local:a::第01话",
        1,
        expect.any(Number),
      );
      const reportedSeconds = recordTelemetry.mock.calls[0][3] as number;
      expect(reportedSeconds).toBeGreaterThanOrEqual(2);
    } finally {
      vi.useRealTimers();
    }
  });

  it("切章异步加载期间连续按键盘翻页不会跳过中间章节", async () => {
    const user = userEvent.setup();
    let resolveCh2!: (pages: string[]) => void;
    const listPages = vi.fn((chapterPath: string) => {
      if (chapterPath.includes("第01话")) {
        return Promise.resolve(["E:\\书架\\a\\第01话\\001.jpg"]);
      }
      if (chapterPath.includes("第02话")) {
        return new Promise<string[]>((resolve) => {
          resolveCh2 = resolve;
        });
      }
      return Promise.resolve(["E:\\书架\\a\\第03话\\001.jpg"]);
    });

    render(
      <ReaderView
        comic={comic}
        onBack={() => undefined}
        service={{
          scanChapters: async () => [
            {
              id: "local:a::第01话",
              comicId: "local:a",
              title: "第01话",
              path: "E:\\书架\\a\\第01话",
              ordinal: 1,
              pageCount: 1,
              readProgressPage: 0,
              specialKind: "regular",
            },
            {
              id: "local:a::第02话",
              comicId: "local:a",
              title: "第02话",
              path: "E:\\书架\\a\\第02话",
              ordinal: 2,
              pageCount: 2,
              readProgressPage: 0,
              specialKind: "regular",
            },
            {
              id: "local:a::第03话",
              comicId: "local:a",
              title: "第03话",
              path: "E:\\书架\\a\\第03话",
              ordinal: 3,
              pageCount: 1,
              readProgressPage: 0,
              specialKind: "regular",
            },
          ],
          listPages,
        }}
        toImageSrc={(path) => `asset://${path}`}
      />,
    );

    expect(await screen.findByAltText("第01话 第 1 页")).toBeInTheDocument();

    // 1st ArrowRight triggers switch from 第01话 -> 第02话 (which is still loading)
    await user.keyboard("{ArrowRight}");
    await waitFor(() => {
      expect(listPages).toHaveBeenCalledWith("E:\\书架\\a\\第02话");
    });

    // Pressing ArrowRight repeatedly while 第02话 is still loading must NOT skip to 第03话
    await user.keyboard("{ArrowRight}");
    await user.keyboard("{ArrowRight}");
    expect(listPages).not.toHaveBeenCalledWith("E:\\书架\\a\\第03话");

    await act(async () => {
      resolveCh2(["E:\\书架\\a\\第02话\\001.jpg", "E:\\书架\\a\\第02话\\002.jpg"]);
    });

    expect(await screen.findByAltText("第02话 第 1 页")).toBeInTheDocument();
  });

  it("按住方向键 repeat 到达章末时自动刹住不跨章，且 repeat 快捷键 ] 不会连跳多话", async () => {
    const user = userEvent.setup();
    render(
      <ReaderView
        comic={comic}
        onBack={() => undefined}
        service={{
          scanChapters: async () => [
            {
              id: "local:a::第01话",
              comicId: "local:a",
              title: "第01话",
              path: "E:\\书架\\a\\第01话",
              ordinal: 1,
              pageCount: 2,
              readProgressPage: 0,
              specialKind: "regular",
            },
            {
              id: "local:a::第02话",
              comicId: "local:a",
              title: "第02话",
              path: "E:\\书架\\a\\第02话",
              ordinal: 2,
              pageCount: 1,
              readProgressPage: 0,
              specialKind: "regular",
            },
            {
              id: "local:a::第03话",
              comicId: "local:a",
              title: "第03话",
              path: "E:\\书架\\a\\第03话",
              ordinal: 3,
              pageCount: 1,
              readProgressPage: 0,
              specialKind: "regular",
            },
          ],
          listPages: async (chapterPath) =>
            chapterPath.includes("第01话")
              ? ["E:\\书架\\a\\第01话\\001.jpg", "E:\\书架\\a\\第01话\\002.jpg"]
              : [`${chapterPath}\\001.jpg`],
        }}
        toImageSrc={(path) => `asset://${path}`}
      />,
    );

    expect(await screen.findByAltText("第01话 第 1 页")).toBeInTheDocument();

    // Repeat ArrowRight inside chapter turns to page 2, then stops at the chapter boundary
    fireEvent.keyDown(window, { key: "ArrowRight", repeat: true });
    expect(await screen.findByAltText("第01话 第 2 页")).toBeInTheDocument();

    fireEvent.keyDown(window, { key: "ArrowRight", repeat: true });
    expect(screen.getByAltText("第01话 第 2 页")).toBeInTheDocument();

    // Fresh non-repeat ArrowRight cleanly advances to 第02话
    await user.keyboard("{ArrowRight}");
    expect(await screen.findByAltText("第02话 第 1 页")).toBeInTheDocument();

    // Repeat "]" must be ignored so holding the key cannot skip past 第02话
    fireEvent.keyDown(window, { key: "]", repeat: true });
    expect(screen.getByAltText("第02话 第 1 页")).toBeInTheDocument();
  });

  it("点击顶部「下话」按钮后再按空格键只会翻下一页，不会误触发按钮跳到下下话", async () => {
    const user = userEvent.setup();
    render(
      <ReaderView
        comic={comic}
        onBack={() => undefined}
        service={{
          scanChapters: async () => [
            {
              id: "local:a::第01话",
              comicId: "local:a",
              title: "第01话",
              path: "E:\\书架\\a\\第01话",
              ordinal: 1,
              pageCount: 1,
              readProgressPage: 0,
              specialKind: "regular",
            },
            {
              id: "local:a::第02话",
              comicId: "local:a",
              title: "第02话",
              path: "E:\\书架\\a\\第02话",
              ordinal: 2,
              pageCount: 2,
              readProgressPage: 0,
              specialKind: "regular",
            },
            {
              id: "local:a::第03话",
              comicId: "local:a",
              title: "第03话",
              path: "E:\\书架\\a\\第03话",
              ordinal: 3,
              pageCount: 1,
              readProgressPage: 0,
              specialKind: "regular",
            },
          ],
          listPages: async (chapterPath) =>
            chapterPath.includes("第02话")
              ? ["E:\\书架\\a\\第02话\\001.jpg", "E:\\书架\\a\\第02话\\002.jpg"]
              : [`${chapterPath}\\001.jpg`],
        }}
        toImageSrc={(path) => `asset://${path}`}
      />,
    );

    expect(await screen.findByAltText("第01话 第 1 页")).toBeInTheDocument();

    await user.click(screen.getByRole("button", { name: "切换下一话" }));
    expect(await screen.findByAltText("第02话 第 1 页")).toBeInTheDocument();

    // Pressing Space now must turn to 第02话 第 2 页, NOT re-click "切换下一话" into 第03话
    await user.keyboard(" ");
    expect(await screen.findByAltText("第02话 第 2 页")).toBeInTheDocument();
  });
});
