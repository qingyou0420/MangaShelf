import { memo } from "react";
import {
  AUTO_PLAY_SPEEDS,
  type AutoPlaySpeed,
  type ScrollWidth,
} from "./scrollVirtualizer";
import type {
  ImageFilterPreset,
  ReadMode,
  ReadingDirection,
} from "../../lib/types";

interface ReaderMoreMenuProps {
  readMode: ReadMode;
  spreadCover: boolean;
  spreadOffset: boolean;
  scrollWidth: ScrollWidth;
  scrollCustomWidthPct: number | null;
  scrollSeamless: boolean;
  direction: ReadingDirection;
  imageFilter: ImageFilterPreset;
  autoPlay: boolean;
  autoPlaySpeed: AutoPlaySpeed;
  isFullscreen: boolean;
  onChangeReadMode: (mode: ReadMode) => void;
  onToggleSpreadCover: () => void;
  onToggleSpreadOffset: () => void;
  onChangeScrollWidthPreset: (width: ScrollWidth) => void;
  onToggleScrollSeamless: () => void;
  onChangeDirection: (direction: ReadingDirection) => void;
  onChangeImageFilter: (filter: ImageFilterPreset) => void;
  onSelectAutoPlaySpeed: (speed: AutoPlaySpeed) => void;
  onToggleAutoPlay: () => void;
  onToggleFullscreen: () => void;
  onOpenHelp: () => void;
}

export const ReaderMoreMenu = memo(function ReaderMoreMenu({
  readMode,
  spreadCover,
  spreadOffset,
  scrollWidth,
  scrollCustomWidthPct,
  scrollSeamless,
  direction,
  imageFilter,
  autoPlay,
  autoPlaySpeed,
  isFullscreen,
  onChangeReadMode,
  onToggleSpreadCover,
  onToggleSpreadOffset,
  onChangeScrollWidthPreset,
  onToggleScrollSeamless,
  onChangeDirection,
  onChangeImageFilter,
  onSelectAutoPlaySpeed,
  onToggleAutoPlay,
  onToggleFullscreen,
  onOpenHelp,
}: ReaderMoreMenuProps) {
  return (
    <div className="reader-more-menu">
      <div className="reader-more-group">
        <span className="reader-more-label">阅读模式</span>
        <div className="reader-more-row">
          <button
            type="button"
            className={readMode === "page" ? "tool-button active" : "tool-button"}
            aria-pressed={readMode === "page"}
            onClick={() => onChangeReadMode("page")}
          >
            翻页
          </button>
          <button
            type="button"
            className={readMode === "scroll" ? "tool-button active" : "tool-button"}
            aria-pressed={readMode === "scroll"}
            onClick={() => onChangeReadMode("scroll")}
          >
            滚动
          </button>
          <button
            type="button"
            className={readMode === "spread" ? "tool-button active" : "tool-button"}
            aria-pressed={readMode === "spread"}
            onClick={() => onChangeReadMode("spread")}
          >
            双页
          </button>
        </div>
      </div>

      {readMode === "spread" && (
        <div className="reader-more-row pair">
          <button
            type="button"
            className={spreadCover ? "tool-button active" : "tool-button"}
            aria-pressed={spreadCover}
            onClick={onToggleSpreadCover}
          >
            封面单独
          </button>
          <button
            type="button"
            className={spreadOffset ? "tool-button active" : "tool-button"}
            aria-pressed={spreadOffset}
            title="当跨页错位一页时切换奇偶配对（快捷键 O）"
            onClick={onToggleSpreadOffset}
          >
            奇偶偏移
          </button>
        </div>
      )}

      {readMode === "scroll" && (
        <>
          <div className="reader-more-group">
            <span className="reader-more-label">条漫宽度</span>
            <div className="reader-more-row pair">
              {(
                [
                  { id: "narrow", label: "紧凑" },
                  { id: "normal", label: "标准" },
                  { id: "wide", label: "宽屏" },
                  { id: "full", label: "铺满" },
                ] as const
              ).map((opt) => (
                <button
                  key={opt.id}
                  type="button"
                  className={
                    scrollWidth === opt.id && scrollCustomWidthPct === null
                      ? "tool-button active"
                      : "tool-button"
                  }
                  aria-pressed={
                    scrollWidth === opt.id && scrollCustomWidthPct === null
                  }
                  onClick={() => onChangeScrollWidthPreset(opt.id)}
                >
                  {opt.label}
                </button>
              ))}
            </div>
          </div>
          <button
            type="button"
            className={scrollSeamless ? "tool-button active" : "tool-button"}
            aria-pressed={scrollSeamless}
            onClick={onToggleScrollSeamless}
          >
            无缝拼接
          </button>
        </>
      )}

      <div className="reader-more-group">
        <span className="reader-more-label">方向</span>
        <div className="reader-more-row pair">
          <button
            type="button"
            className={direction === "ltr" ? "tool-button active" : "tool-button"}
            aria-pressed={direction === "ltr"}
            onClick={() => onChangeDirection("ltr")}
          >
            左开
          </button>
          <button
            type="button"
            className={direction === "rtl" ? "tool-button active" : "tool-button"}
            aria-pressed={direction === "rtl"}
            onClick={() => onChangeDirection("rtl")}
          >
            右开
          </button>
        </div>
      </div>

      <div className="reader-more-group">
        <span className="reader-more-label">画质滤镜</span>
        <div className="reader-more-row">
          {(
            [
              { id: "none", label: "原画" },
              { id: "warm", label: "暖色护眼" },
              { id: "contrast", label: "锐化去灰" },
            ] as const
          ).map((opt) => (
            <button
              key={opt.id}
              type="button"
              className={
                imageFilter === opt.id ? "tool-button active" : "tool-button"
              }
              aria-pressed={imageFilter === opt.id}
              onClick={() => onChangeImageFilter(opt.id)}
            >
              {opt.label}
            </button>
          ))}
        </div>
      </div>

      <div className="reader-more-group">
        <span className="reader-more-label">自动阅读速度</span>
        <div className="reader-more-row quad">
          {AUTO_PLAY_SPEEDS.map((speed) => (
            <button
              key={speed}
              type="button"
              className={
                autoPlaySpeed === speed ? "tool-button active" : "tool-button"
              }
              aria-pressed={autoPlaySpeed === speed}
              onClick={() => onSelectAutoPlaySpeed(speed)}
            >
              {speed}x
            </button>
          ))}
        </div>
      </div>

      <button
        type="button"
        className={autoPlay ? "tool-button active" : "tool-button"}
        aria-pressed={autoPlay}
        onClick={onToggleAutoPlay}
      >
        {autoPlay ? "暂停自动阅读 (P)" : "自动阅读 (P)"}
      </button>
      <button type="button" className="tool-button" onClick={onToggleFullscreen}>
        {isFullscreen ? "退出全屏" : "全屏 F11"}
      </button>
      <button type="button" className="tool-button" onClick={onOpenHelp}>
        快捷键 ?
      </button>
    </div>
  );
});
