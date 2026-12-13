import { describe, expect, it } from "vitest";
import { clampPanOffset, computeAnchoredZoom } from "./useReaderZoomPan";

describe("useReaderZoomPan pure helpers", () => {
  it("clamps pan offset to zero at 1x and within stage bounds when zoomed", () => {
    expect(clampPanOffset({ x: 150, y: -200 }, 1, 1000, 800)).toEqual({
      x: 0,
      y: 0,
    });
    expect(clampPanOffset({ x: 9999, y: -9999 }, 2, 1000, 800)).toEqual({
      x: 500,
      y: -400,
    });
  });

  it("computes cursor-anchored zoom pan and clamps scale within [1, 3]", () => {
    const stageRect = { left: 0, top: 0, width: 1000, height: 800 };

    // Zooming at the right-bottom quadrant shifts pan negatively to keep cursor anchored
    const zoomed = computeAnchoredZoom({
      prevScale: 1,
      nextScale: 2,
      prevPan: { x: 0, y: 0 },
      clientX: 750, // +250 from center
      clientY: 600, // +200 from center
      stageRect,
    });
    expect(zoomed.scale).toBe(2);
    expect(zoomed.pan).toEqual({ x: -250, y: -200 });

    // Clamps scale to 3x max and resets cleanly at <= 1x
    const capped = computeAnchoredZoom({
      prevScale: 2,
      nextScale: 5,
      prevPan: zoomed.pan,
      clientX: 500,
      clientY: 400,
      stageRect,
    });
    expect(capped.scale).toBe(3);

    const reset = computeAnchoredZoom({
      prevScale: 2,
      nextScale: 0.75,
      prevPan: zoomed.pan,
      clientX: 500,
      clientY: 400,
      stageRect,
    });
    expect(reset).toEqual({ scale: 1, pan: { x: 0, y: 0 } });
  });
});
