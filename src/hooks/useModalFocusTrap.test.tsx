import { cleanup, render, screen } from "@testing-library/react";
import userEvent from "@testing-library/user-event";
import { useRef, useState } from "react";
import { afterEach, describe, expect, it, vi } from "vitest";
import { ConfirmDialog } from "../components/ConfirmDialog";
import { UpdateCenterModal } from "../components/UpdateCenterModal";
import { ReadingInsightsModal } from "../features/insights/ReadingInsightsModal";
import { MetadataDialog } from "../features/library/MetadataDialog";
import { ReaderBookmarkModal } from "../features/reader/ReaderBookmarkModal";
import { ReaderHelpDialog } from "../features/reader/ReaderHelpDialog";
import { ReaderThumbnailModal } from "../features/reader/ReaderThumbnailModal";
import {
  shouldIgnoreModalEscape,
  useModalFocusTrap,
} from "./useModalFocusTrap";

vi.mock("../lib/api", async (importOriginal) => ({
  ...(await importOriginal<typeof import("../lib/api")>()),
  getReadingInsights: vi.fn().mockResolvedValue({
    totalComics: 1,
    completedComics: 0,
    readingComics: 1,
    unreadComics: 0,
    favoritedComics: 0,
    totalChapters: 2,
    readChapters: 1,
    totalBookmarks: 0,
    recentHistory: [],
    topAuthors: [],
    topTags: [],
    dailyActivity: [],
  }),
  getMangaNetworkProxyConfig: vi.fn().mockResolvedValue({
    mode: "system",
    customUrl: "",
  }),
}));

function FocusTrapHarness({ withControls = true }: { withControls?: boolean }) {
  const [open, setOpen] = useState(false);
  const dialogRef = useRef<HTMLDivElement>(null);
  useModalFocusTrap(dialogRef, open);

  return (
    <div>
      <button type="button" onClick={() => setOpen(true)}>
        打开弹窗
      </button>
      <button type="button">外部按钮</button>
      {open && (
        <div
          ref={dialogRef}
          role="dialog"
          aria-modal="true"
          aria-label="测试弹窗"
          tabIndex={-1}
        >
          {withControls ? (
            <>
              <button type="button">首个按钮</button>
              <input aria-label="输入项" />
              <button type="button" onClick={() => setOpen(false)}>
                关闭弹窗
              </button>
            </>
          ) : (
            <p>纯展示内容</p>
          )}
        </div>
      )}
    </div>
  );
}

function StackedModalHarness() {
  const [outerOpen, setOuterOpen] = useState(false);
  const [innerOpen, setInnerOpen] = useState(false);
  const outerRef = useRef<HTMLDivElement>(null);
  const innerRef = useRef<HTMLDivElement>(null);
  useModalFocusTrap(outerRef, outerOpen);
  useModalFocusTrap(innerRef, innerOpen);

  return (
    <div>
      <button type="button" onClick={() => setOuterOpen(true)}>
        打开外层
      </button>
      {outerOpen && (
        <div ref={outerRef} role="dialog" aria-modal="true" aria-label="外层弹窗" tabIndex={-1}>
          <button type="button" onClick={() => setInnerOpen(true)}>
            打开内层确认
          </button>
          <button type="button" onClick={() => setOuterOpen(false)}>
            关闭外层
          </button>
        </div>
      )}
      {innerOpen && (
        <div ref={innerRef} role="dialog" aria-modal="true" aria-label="内层确认" tabIndex={-1}>
          <button type="button" onClick={() => setInnerOpen(false)}>
            取消确认
          </button>
          <button type="button" onClick={() => setInnerOpen(false)}>
            确定执行
          </button>
        </div>
      )}
    </div>
  );
}

describe("useModalFocusTrap", () => {
  afterEach(() => {
    cleanup();
  });

  it("moves focus into the dialog, wraps Tab and Shift+Tab inside, and restores focus on close", async () => {
    const user = userEvent.setup();
    render(<FocusTrapHarness />);

    const trigger = screen.getByRole("button", { name: "打开弹窗" });
    await user.click(trigger);

    const first = screen.getByRole("button", { name: "首个按钮" });
    const input = screen.getByLabelText("输入项");
    const closeBtn = screen.getByRole("button", { name: "关闭弹窗" });

    expect(first).toHaveFocus();

    await user.tab();
    expect(input).toHaveFocus();

    await user.tab();
    expect(closeBtn).toHaveFocus();

    // Tab on last focusable wraps back to first
    await user.tab();
    expect(first).toHaveFocus();

    // Shift+Tab on first focusable wraps back to last
    await user.tab({ shift: true });
    expect(closeBtn).toHaveFocus();

    // Closing dialog restores focus to the element that triggered it
    await user.click(closeBtn);
    expect(screen.queryByRole("dialog")).not.toBeInTheDocument();
    expect(trigger).toHaveFocus();
  });

  it("focuses the dialog container itself when no focusable descendants exist", async () => {
    const user = userEvent.setup();
    render(<FocusTrapHarness withControls={false} />);

    await user.click(screen.getByRole("button", { name: "打开弹窗" }));
    const dialog = screen.getByRole("dialog", { name: "测试弹窗" });
    expect(dialog).toHaveFocus();

    await user.tab();
    expect(dialog).toHaveFocus();
  });

  it("traps focus in the topmost stacked modal and restores focus to the underlying modal on close", async () => {
    const user = userEvent.setup();
    render(<StackedModalHarness />);

    const launchOuter = screen.getByRole("button", { name: "打开外层" });
    await user.click(launchOuter);

    const openInner = screen.getByRole("button", { name: "打开内层确认" });
    expect(openInner).toHaveFocus();

    await user.click(openInner);
    const cancelInner = screen.getByRole("button", { name: "取消确认" });
    const confirmInner = screen.getByRole("button", { name: "确定执行" });
    expect(cancelInner).toHaveFocus();

    await user.tab();
    expect(confirmInner).toHaveFocus();
    await user.tab();
    expect(cancelInner).toHaveFocus();

    // Closing inner modal restores focus to the button inside the outer modal
    await user.click(cancelInner);
    expect(openInner).toHaveFocus();

    // Outer modal trap still works after inner modal closes
    const closeOuter = screen.getByRole("button", { name: "关闭外层" });
    await user.tab();
    expect(closeOuter).toHaveFocus();
    await user.tab();
    expect(openInner).toHaveFocus();

    await user.click(closeOuter);
    expect(launchOuter).toHaveFocus();
  });

  it("applies role='dialog' and aria-modal='true' across all 7 application modals", () => {
    const { unmount: u1 } = render(
      <ConfirmDialog
        message="确认操作？"
        onConfirm={vi.fn()}
        onCancel={vi.fn()}
      />,
    );
    expect(screen.getByRole("dialog")).toHaveAttribute("aria-modal", "true");
    u1();

    const { unmount: u2 } = render(
      <MetadataDialog
        comic={{
          id: "c1",
          name: "测试漫画",
          location: "测试漫画",
          tags: [],
          chapterCount: 1,
          imageCount: 10,
          readProgressPage: 0,
          scanStatus: "matched",
          favorited: false,
          readingDirection: "ltr",
          fitMode: "contain",
        }}
        onSave={vi.fn()}
        onClose={vi.fn()}
      />,
    );
    expect(screen.getByRole("dialog")).toHaveAttribute("aria-modal", "true");
    u2();

    const { unmount: u3 } = render(
      <UpdateCenterModal
        isOpen={true}
        overview={null}
        isLoading={false}
        isWorking={false}
        autoCloseProcess={true}
        onClose={vi.fn()}
        onRefresh={vi.fn()}
        onToggleAutoClose={vi.fn()}
        onToggleWebpOriginal={vi.fn()}
        onQueueUpdates={vi.fn()}
        onRepairFailed={vi.fn()}
        onResumeUnfinished={vi.fn()}
        onClearFinished={vi.fn()}
        onLaunchRemoteCheck={vi.fn()}
        onStopProcess={vi.fn()}
        onSyncUpdated={vi.fn()}
        onFullScanLibrary={vi.fn()}
      />,
    );
    expect(screen.getByRole("dialog")).toHaveAttribute("aria-modal", "true");
    u3();

    const { unmount: u4 } = render(
      <ReadingInsightsModal
        isOpen={true}
        databasePath="E:\\书架\\manga-library.sqlite"
        onClose={vi.fn()}
      />,
    );
    expect(screen.getByRole("dialog")).toHaveAttribute("aria-modal", "true");
    u4();

    const { unmount: u5 } = render(
      <ReaderBookmarkModal
        comicTitle="测试漫画"
        bookmarks={[]}
        onJumpToBookmark={vi.fn()}
        onRemoveBookmark={vi.fn()}
        onClose={vi.fn()}
      />,
    );
    expect(screen.getByRole("dialog")).toHaveAttribute("aria-modal", "true");
    u5();

    const { unmount: u6 } = render(
      <ReaderThumbnailModal
        title="第01话"
        pages={["001.jpg"]}
        pageThumbs={[]}
        pageIndex={0}
        toImageSrc={(p) => p}
        onSelectPage={vi.fn()}
        onClose={vi.fn()}
      />,
    );
    expect(screen.getByRole("dialog")).toHaveAttribute("aria-modal", "true");
    u6();

    const { unmount: u7 } = render(<ReaderHelpDialog onClose={vi.fn()} />);
    expect(screen.getByRole("dialog")).toHaveAttribute("aria-modal", "true");
    u7();
  });

  it("does not steal focus back to trigger when closing modal intentionally moves focus to a new target", async () => {
    const user = userEvent.setup();

    function NavigateFromModalHarness() {
      const [open, setOpen] = useState(false);
      const dialogRef = useRef<HTMLDivElement>(null);
      const nextViewTargetRef = useRef<HTMLButtonElement>(null);
      useModalFocusTrap(dialogRef, open);
      return (
        <div>
          <button type="button" onClick={() => setOpen(true)}>
            打开统计
          </button>
          <button type="button" ref={nextViewTargetRef}>
            目标视图控件
          </button>
          {open && (
            <div ref={dialogRef} role="dialog" aria-modal="true" tabIndex={-1}>
              <button
                type="button"
                onClick={() => {
                  nextViewTargetRef.current?.focus();
                  setOpen(false);
                }}
              >
                跳转到目标视图
              </button>
            </div>
          )}
        </div>
      );
    }

    render(<NavigateFromModalHarness />);
    await user.click(screen.getByRole("button", { name: "打开统计" }));
    await user.click(screen.getByRole("button", { name: "跳转到目标视图" }));
    expect(
      screen.getByRole("button", { name: "目标视图控件" }),
    ).toHaveFocus();
  });

  it("shouldIgnoreModalEscape ignores non-empty search inputs and already-prevented Escape events", () => {
    const searchInput = document.createElement("input");
    searchInput.type = "search";
    searchInput.value = "测试词";
    document.body.appendChild(searchInput);

    const nonEmptyEvent = new KeyboardEvent("keydown", {
      key: "Escape",
      cancelable: true,
    });
    Object.defineProperty(nonEmptyEvent, "target", { value: searchInput });
    expect(shouldIgnoreModalEscape(nonEmptyEvent)).toBe(true);

    searchInput.value = "";
    const emptyEvent = new KeyboardEvent("keydown", {
      key: "Escape",
      cancelable: true,
    });
    Object.defineProperty(emptyEvent, "target", { value: searchInput });
    expect(shouldIgnoreModalEscape(emptyEvent)).toBe(false);

    const preventedEvent = new KeyboardEvent("keydown", {
      key: "Escape",
      cancelable: true,
    });
    preventedEvent.preventDefault();
    expect(shouldIgnoreModalEscape(preventedEvent)).toBe(true);

    searchInput.remove();
  });
});
