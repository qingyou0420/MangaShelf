import { act, cleanup, fireEvent, render, screen } from "@testing-library/react";
import { afterEach, beforeEach, describe, expect, it, vi } from "vitest";
import { useEffect, useState } from "react";
import {
  useWindowVirtualGrid,
  type UseWindowVirtualGridOptions,
} from "./useWindowVirtualGrid";

interface HarnessProps {
  options: UseWindowVirtualGridOptions;
  onResult?: (res: ReturnType<typeof useWindowVirtualGrid>) => void;
}

function VirtualGridHarness({ options, onResult }: HarnessProps) {
  const result = useWindowVirtualGrid(options);
  onResult?.(result);

  const items = [];
  for (let i = result.startIndex; i < result.endIndex; i += 1) {
    items.push(
      <div
        key={i}
        data-testid={`grid-item-${i}`}
        className="virtual-item"
      >
        Item #{i}
      </div>,
    );
  }

  return (
    <div
      ref={result.containerRef}
      data-testid="virtual-grid"
      data-start={result.startIndex}
      data-end={result.endIndex}
      data-cols={result.columns}
      data-row-height={result.rowHeight}
      data-container-top={result.containerTop}
      data-padding-top={result.paddingTop}
      data-padding-bottom={result.paddingBottom}
      data-virtualized={String(result.isVirtualized)}
    >
      {items}
    </div>
  );
}

describe("useWindowVirtualGrid", () => {
  const originalInnerHeight = window.innerHeight;
  const originalScrollY = window.scrollY;
  let scrollToSpy: ReturnType<typeof vi.spyOn>;
  let rafSpy: ReturnType<typeof vi.spyOn>;
  let computedStyleSpy: ReturnType<typeof vi.spyOn>;

  beforeEach(() => {
    Object.defineProperty(window, "innerHeight", {
      value: 800,
      writable: true,
      configurable: true,
    });
    Object.defineProperty(window, "scrollY", {
      value: 0,
      writable: true,
      configurable: true,
    });
    scrollToSpy = vi
      .spyOn(window, "scrollTo")
      .mockImplementation((xOrOpts?: number | ScrollToOptions, y?: number) => {
        const nextY =
          typeof xOrOpts === "object" && xOrOpts !== null
            ? (xOrOpts.top ?? 0)
            : (y ?? 0);
        Object.defineProperty(window, "scrollY", {
          value: nextY,
          writable: true,
          configurable: true,
        });
      });
    rafSpy = vi
      .spyOn(window, "requestAnimationFrame")
      .mockImplementation((cb: FrameRequestCallback) => {
        cb(0);
        return 1;
      });
  });

  afterEach(() => {
    cleanup();
    scrollToSpy.mockRestore();
    rafSpy.mockRestore();
    computedStyleSpy?.mockRestore();
    Object.defineProperty(window, "innerHeight", {
      value: originalInnerHeight,
      writable: true,
      configurable: true,
    });
    Object.defineProperty(window, "scrollY", {
      value: originalScrollY,
      writable: true,
      configurable: true,
    });
  });

  it("disables virtualization by default in jsdom and enables it when forceVirtualize is true", () => {
    const { rerender } = render(
      <VirtualGridHarness
        options={{
          totalCount: 200,
          estimatedRowHeight: 300,
          defaultColumns: 4,
        }}
      />,
    );
    const grid = screen.getByTestId("virtual-grid");
    expect(grid.dataset.virtualized).toBe("false");
    expect(grid.dataset.start).toBe("0");
    expect(grid.dataset.end).toBe("200");

    rerender(
      <VirtualGridHarness
        options={{
          totalCount: 200,
          estimatedRowHeight: 300,
          defaultColumns: 4,
          overscanRows: 1,
          forceVirtualize: true,
        }}
      />,
    );
    expect(grid.dataset.virtualized).toBe("true");
    // viewportHeight 800 / 300 = ceil(2.66)+1 = 4 visible rows + 1 overscan = 5 rows * 4 cols = 20 items
    expect(Number(grid.dataset.end)).toBeLessThan(200);
    expect(Number(grid.dataset.paddingBottom)).toBeGreaterThan(0);
  });

  it("measures true multi-column widescreen row height from DOM children or aspect ratio and updates on resize", () => {
    let mockCols = "240px 240px 240px 240px";
    let mockRowGap = "18px";
    let mockChildHeight = 418;
    let mockContainerTop = 180;

    computedStyleSpy = vi
      .spyOn(window, "getComputedStyle")
      .mockImplementation(
        () =>
          ({
            gridTemplateColumns: mockCols,
            rowGap: mockRowGap,
            columnGap: "14px",
            gap: `${mockRowGap} 14px`,
          }) as unknown as CSSStyleDeclaration,
      );

    const rectSpy = vi
      .spyOn(HTMLElement.prototype, "getBoundingClientRect")
      .mockImplementation(function (this: HTMLElement) {
        if (this.dataset.testid === "virtual-grid") {
          return {
            top: mockContainerTop - (window.scrollY || 0),
            left: 0,
            right: 1002,
            bottom: mockContainerTop + 4000,
            width: 1002,
            height: 4000,
            x: 0,
            y: mockContainerTop - (window.scrollY || 0),
            toJSON: () => ({}),
          } as DOMRect;
        }
        return {
          top: 0,
          left: 0,
          right: 240,
          bottom: mockChildHeight,
          width: 240,
          height: mockChildHeight,
          x: 0,
          y: 0,
          toJSON: () => ({}),
        } as DOMRect;
      });

    try {
      const { rerender } = render(
        <VirtualGridHarness
          options={{
            totalCount: 160,
            estimatedRowHeight: 312,
            defaultColumns: 4,
            overscanRows: 1,
            cardAspectRatio: 2 / 3,
            cardChromeHeight: 58,
            layoutKey: "expanded",
            forceVirtualize: true,
          }}
        />,
      );

      const grid = screen.getByTestId("virtual-grid");
      // True DOM height 418 + 18 rowGap = 436 (overrides hardcoded 312)
      expect(grid.dataset.cols).toBe("4");
      expect(grid.dataset.rowHeight).toBe("436");
      expect(grid.dataset.containerTop).toBe("180");

      // Simulate scroll down to row 10: relativeScrollTop = 4360 -> firstVisibleRow = 10
      act(() => {
        Object.defineProperty(window, "scrollY", {
          value: 180 + 10 * 436,
          writable: true,
          configurable: true,
        });
        fireEvent.scroll(window);
      });

      // startRow = 10 - 1 = 9 -> startIndex = 36, paddingTop = 9 * 436 = 3924
      expect(grid.dataset.start).toBe("36");
      expect(grid.dataset.paddingTop).toBe(String(9 * 436));
      expect(screen.queryByTestId("grid-item-0")).not.toBeInTheDocument();
      expect(screen.getByTestId("grid-item-36")).toBeInTheDocument();

      // Simulate collapsible shelf above grid collapsing (containerTop drops from 180 -> 96)
      mockContainerTop = 96;
      rerender(
        <VirtualGridHarness
          options={{
            totalCount: 160,
            estimatedRowHeight: 312,
            defaultColumns: 4,
            overscanRows: 1,
            cardAspectRatio: 2 / 3,
            cardChromeHeight: 58,
            layoutKey: "collapsed",
            forceVirtualize: true,
          }}
        />,
      );
      expect(grid.dataset.containerTop).toBe("96");

      // Simulate window resize changing column count to 6 and falling back to aspect-ratio derivation when child height is 0
      mockCols = "180px 180px 180px 180px 180px 180px";
      mockChildHeight = 0;
      act(() => {
        Object.defineProperty(window, "innerHeight", {
          value: 1000,
          writable: true,
          configurable: true,
        });
        fireEvent(window, new Event("resize"));
      });
      // 180 / (2/3) + 58 + 18 = 270 + 58 + 18 = 346
      expect(grid.dataset.cols).toBe("6");
      expect(grid.dataset.rowHeight).toBe("346");
    } finally {
      rectSpy.mockRestore();
    }
  });

  it("scrolls window and mounts target slice when keyboard navigation moves outside mounted window", () => {
    const origGetComputedStyle = window.getComputedStyle.bind(window);
    computedStyleSpy = vi
      .spyOn(window, "getComputedStyle")
      .mockImplementation((el: Element) => {
        if ((el as HTMLElement).dataset?.testid === "kb-grid") {
          return {
            gridTemplateColumns: "200px 200px 200px 200px",
            rowGap: "20px",
            columnGap: "16px",
            gap: "20px 16px",
            getPropertyValue: () => "",
          } as unknown as CSSStyleDeclaration;
        }
        return origGetComputedStyle(el);
      });

    const rectSpy = vi
      .spyOn(HTMLElement.prototype, "getBoundingClientRect")
      .mockImplementation(function (this: HTMLElement) {
        if (this.dataset.testid === "kb-grid") {
          return {
            top: 100 - (window.scrollY || 0),
            left: 0,
            right: 848,
            bottom: 8000,
            width: 848,
            height: 8000,
            x: 0,
            y: 100 - (window.scrollY || 0),
            toJSON: () => ({}),
          } as DOMRect;
        }
        return {
          top: 0,
          left: 0,
          right: 200,
          bottom: 300,
          width: 200,
          height: 300,
          x: 0,
          y: 0,
          toJSON: () => ({}),
        } as DOMRect;
      });

    function KeyboardGridTest() {
      const [selected, setSelected] = useState(0);
      const grid = useWindowVirtualGrid({
        totalCount: 200,
        estimatedRowHeight: 320,
        defaultColumns: 4,
        overscanRows: 1,
        forceVirtualize: true,
      });

      useEffect(() => {
        if (selected < grid.startIndex || selected >= grid.endIndex) {
          grid.scrollToIndex(selected, "nearest");
        }
      }, [selected, grid.startIndex, grid.endIndex, grid.scrollToIndex]);

      return (
        <div>
          <button type="button" onClick={() => setSelected(120)}>
            jump-120
          </button>
          <div
            ref={grid.containerRef}
            data-testid="kb-grid"
            data-start={grid.startIndex}
            data-end={grid.endIndex}
          >
            {Array.from(
              { length: grid.endIndex - grid.startIndex },
              (_, offset) => {
                const idx = grid.startIndex + offset;
                return (
                  <div key={idx} data-testid={`kb-item-${idx}`}>
                    Card {idx}
                  </div>
                );
              },
            )}
          </div>
        </div>
      );
    }

    try {
      render(<KeyboardGridTest />);
      expect(screen.queryByTestId("kb-item-120")).not.toBeInTheDocument();

      fireEvent.click(screen.getByRole("button", { name: "jump-120" }));

      expect(scrollToSpy).toHaveBeenCalled();
      expect(screen.getByTestId("kb-item-120")).toBeInTheDocument();
      expect(window.scrollY).toBeGreaterThan(8000);
    } finally {
      rectSpy.mockRestore();
    }
  });

  it("preserves initialScrollY slice on return from SeriesView before browser scroll settles", () => {
    render(
      <VirtualGridHarness
        options={{
          totalCount: 240,
          estimatedRowHeight: 320,
          defaultColumns: 4,
          overscanRows: 1,
          initialScrollY: 3200,
          forceVirtualize: true,
        }}
      />,
    );
    const grid = screen.getByTestId("virtual-grid");
    // Row 10 visible -> startRow = 9 -> startIndex = 36
    expect(grid.dataset.start).toBe("36");
    expect(screen.getByTestId("grid-item-40")).toBeInTheDocument();
  });

  it("does not oscillate rowHeight or paddingTop when ResizeObserver fires on vertical slice swaps", () => {
    const roCallbacks: ResizeObserverCallback[] = [];
    const OriginalRO = globalThis.ResizeObserver;
    class MockResizeObserver {
      constructor(cb: ResizeObserverCallback) {
        roCallbacks.push(cb);
      }
      observe() {}
      unobserve() {}
      disconnect() {}
    }
    globalThis.ResizeObserver = MockResizeObserver as unknown as typeof ResizeObserver;

    computedStyleSpy = vi
      .spyOn(window, "getComputedStyle")
      .mockImplementation(
        () =>
          ({
            gridTemplateColumns: "180px 180px 180px 180px 180px",
            rowGap: "18px",
            columnGap: "14px",
            gap: "18px 14px",
          }) as unknown as CSSStyleDeclaration,
      );

    let currentGridWidth = 956;
    let currentChildHeight = 338;
    const rectSpy = vi
      .spyOn(HTMLElement.prototype, "getBoundingClientRect")
      .mockImplementation(function (this: HTMLElement) {
        if (this.dataset.testid === "virtual-grid") {
          return {
            top: 120 - (window.scrollY || 0),
            left: 0,
            right: currentGridWidth,
            bottom: 5000,
            width: currentGridWidth,
            height: 4000,
            x: 0,
            y: 120 - (window.scrollY || 0),
            toJSON: () => ({}),
          } as DOMRect;
        }
        return {
          top: 0,
          left: 0,
          right: 180,
          bottom: currentChildHeight,
          width: 180,
          height: currentChildHeight,
          x: 0,
          y: 0,
          toJSON: () => ({}),
        } as DOMRect;
      });

    try {
      render(
        <VirtualGridHarness
          options={{
            totalCount: 1000,
            estimatedRowHeight: 350,
            defaultColumns: 5,
            overscanRows: 2,
            forceVirtualize: true,
          }}
        />,
      );

      const grid = screen.getByTestId("virtual-grid");
      // 338 + 18 = 356 locked at width 956
      expect(grid.dataset.rowHeight).toBe("356");

      // Scroll deep to row 100 while simulated mounted row happens to be 4px taller (342 + 18 = 360)
      currentChildHeight = 342;
      act(() => {
        Object.defineProperty(window, "scrollY", {
          value: 120 + 100 * 356,
          writable: true,
          configurable: true,
        });
        fireEvent.scroll(window);
        // Fire ResizeObserver as Chromium does when content-box height changes during virtual slicing
        for (const cb of roCallbacks) {
          cb([], {} as ResizeObserver);
        }
      });

      // Row height and paddingTop must remain rock-solid (no 356 <-> 360 oscillation!)
      expect(grid.dataset.rowHeight).toBe("356");
      expect(grid.dataset.paddingTop).toBe(String(98 * 356));

      // Only an actual horizontal width resize unlocks re-measurement
      currentGridWidth = 800;
      act(() => {
        for (const cb of roCallbacks) {
          cb([], {} as ResizeObserver);
        }
      });
      expect(grid.dataset.rowHeight).toBe("360");
    } finally {
      rectSpy.mockRestore();
      globalThis.ResizeObserver = OriginalRO;
    }
  });
});
