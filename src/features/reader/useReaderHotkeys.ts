import { useEffect, type RefObject } from "react";
import { shouldIgnoreModalEscape } from "../../hooks/useModalFocusTrap";
import type { LibraryComic, ReadMode, ReadingDirection } from "../../lib/types";

export interface UseReaderHotkeysOptions {
  comic?: LibraryComic;
  stageRef: RefObject<HTMLDivElement | null>;
  readModeRef: RefObject<ReadMode>;
  directionRef: RefObject<ReadingDirection>;
  spreadOffsetRef: RefObject<boolean>;
  scrollCustomWidthPctRef: RefObject<number | null>;
  chromeRef: RefObject<boolean>;
  isFullscreenRef: RefObject<boolean>;
  zoomScaleRef: RefObject<number>;
  bookmarkModalOpen: boolean;
  gridOpen: boolean;
  helpOpen: boolean;
  moreOpen: boolean;
  chaptersOpen: boolean;
  setBookmarkModalOpen: (next: boolean | ((prev: boolean) => boolean)) => void;
  setGridOpen: (next: boolean | ((prev: boolean) => boolean)) => void;
  setHelpOpen: (next: boolean | ((prev: boolean) => boolean)) => void;
  setMoreOpen: (next: boolean | ((prev: boolean) => boolean)) => void;
  setChaptersOpen: (next: boolean | ((prev: boolean) => boolean)) => void;
  setAutoPlay: (next: boolean | ((prev: boolean) => boolean)) => void;
  onToggleFavorite?: (comic: LibraryComic) => void;
  onToggleBookmark: () => void;
  onChangeSpreadOffset: (next: boolean) => void;
  onChangeScrollCustomWidthPct: (next: number | null) => void;
  onResetZoom: () => void;
  onExitFullscreen: () => Promise<void> | void;
  onToggleFullscreen: () => Promise<void> | void;
  onRevealChrome: () => void;
  onBack: () => void;
  onGoChapter: (delta: number, page: "start" | "end") => boolean;
  onTurnPage: (delta: number, options?: { fromRepeat?: boolean }) => void;
}

function isRangeInput(target: HTMLElement | null): boolean {
  return target instanceof HTMLInputElement && target.type === "range";
}

function isTextEditableTarget(target: HTMLElement | null): boolean {
  if (!target) {
    return false;
  }
  if (target.isContentEditable) {
    return true;
  }
  if (target instanceof HTMLInputElement) {
    return (
      target.type !== "range" &&
      target.type !== "button" &&
      target.type !== "checkbox" &&
      target.type !== "radio"
    );
  }
  return target.tagName === "TEXTAREA" || target.tagName === "SELECT";
}

function isInteractiveSpaceTarget(target: HTMLElement | null): boolean {
  if (!target) {
    return false;
  }
  // Clicking the manga stage button itself should still allow Space to turn/scroll pages
  if (target.classList.contains("reader-page-hit")) {
    return false;
  }
  const tag = target.tagName;
  if (
    tag === "BUTTON" ||
    tag === "A" ||
    tag === "SELECT" ||
    tag === "TEXTAREA"
  ) {
    return true;
  }
  const role = target.getAttribute("role");
  return role === "button" || role === "combobox" || role === "option";
}

export function useReaderHotkeys(options: UseReaderHotkeysOptions): void {
  const {
    comic,
    stageRef,
    readModeRef,
    directionRef,
    spreadOffsetRef,
    scrollCustomWidthPctRef,
    chromeRef,
    isFullscreenRef,
    zoomScaleRef,
    bookmarkModalOpen,
    gridOpen,
    helpOpen,
    moreOpen,
    chaptersOpen,
    setBookmarkModalOpen,
    setGridOpen,
    setHelpOpen,
    setMoreOpen,
    setChaptersOpen,
    setAutoPlay,
    onToggleFavorite,
    onToggleBookmark,
    onChangeSpreadOffset,
    onChangeScrollCustomWidthPct,
    onResetZoom,
    onExitFullscreen,
    onToggleFullscreen,
    onRevealChrome,
    onBack,
    onGoChapter,
    onTurnPage,
  } = options;

  useEffect(() => {
    function onKeyDown(event: KeyboardEvent) {
      const target = event.target as HTMLElement | null;

      if (event.key === "Escape") {
        if (shouldIgnoreModalEscape(event)) {
          return;
        }
        if (bookmarkModalOpen) {
          event.preventDefault();
          setBookmarkModalOpen(false);
          return;
        }
        if (gridOpen) {
          event.preventDefault();
          setGridOpen(false);
          return;
        }
        if (helpOpen) {
          event.preventDefault();
          setHelpOpen(false);
          return;
        }
        if (moreOpen) {
          event.preventDefault();
          setMoreOpen(false);
          return;
        }
        if (chaptersOpen) {
          event.preventDefault();
          setChaptersOpen(false);
          return;
        }
        if (isFullscreenRef.current || Boolean(document.fullscreenElement)) {
          event.preventDefault();
          void onExitFullscreen();
          return;
        }
        if (zoomScaleRef.current > 1) {
          event.preventDefault();
          onResetZoom();
          return;
        }
        if (!chromeRef.current) {
          onRevealChrome();
          return;
        }
        onBack();
        return;
      }

      // Short-circuit all global reading hotkeys when a blocking reader modal is open
      if (bookmarkModalOpen || gridOpen || helpOpen) {
        return;
      }

      // Also avoid hijacking keys if an external confirm/app dialog is open
      if (document.querySelector('.modal-backdrop [role="dialog"]')) {
        return;
      }

      if (isTextEditableTarget(target)) {
        return;
      }

      // Preserve native slider keyboard manipulation for <input type="range">
      if (
        isRangeInput(target) &&
        (event.key === "ArrowLeft" ||
          event.key === "ArrowRight" ||
          event.key === "ArrowUp" ||
          event.key === "ArrowDown" ||
          event.key === "PageUp" ||
          event.key === "PageDown" ||
          event.key === "Home" ||
          event.key === "End")
      ) {
        return;
      }

      // Preserve native Space activation on buttons, links, selects, and custom button roles
      if (event.key === " " && isInteractiveSpaceTarget(target)) {
        return;
      }

      if (event.key === "?") {
        event.preventDefault();
        setHelpOpen((open) => !open);
        return;
      }
      if (event.shiftKey && (event.key === "P" || event.key === "p")) {
        event.preventDefault();
        if (readModeRef.current === "spread") {
          onChangeSpreadOffset(!spreadOffsetRef.current);
        }
        return;
      }
      if (event.key === "p" || event.key === "P") {
        event.preventDefault();
        setAutoPlay((prev) => !prev);
        return;
      }
      if (event.key === "b" || event.key === "B") {
        event.preventDefault();
        onToggleBookmark();
        return;
      }
      if (event.key === "g" || event.key === "G") {
        event.preventDefault();
        setGridOpen((prev) => !prev);
        return;
      }
      if (event.key === "0") {
        event.preventDefault();
        onResetZoom();
        if (scrollCustomWidthPctRef.current !== null) {
          onChangeScrollCustomWidthPct(null);
        }
        return;
      }
      if (event.key === "F11") {
        event.preventDefault();
        void onToggleFullscreen();
        return;
      }
      if (event.key === "f" || event.key === "F") {
        event.preventDefault();
        if (comic) {
          onToggleFavorite?.(comic);
        }
        return;
      }
      if (event.key === "[" || event.key === "PageUp") {
        event.preventDefault();
        if (event.repeat) {
          return;
        }
        onGoChapter(-1, "end");
        return;
      }
      if (event.key === "]" || event.key === "PageDown") {
        event.preventDefault();
        if (event.repeat) {
          return;
        }
        onGoChapter(1, "start");
        return;
      }
      if (
        (event.key === "o" || event.key === "O") &&
        readModeRef.current === "spread"
      ) {
        event.preventDefault();
        onChangeSpreadOffset(!spreadOffsetRef.current);
        return;
      }

      if (readModeRef.current === "scroll") {
        const stage = stageRef.current;
        if (!stage) {
          return;
        }
        const viewportStep = Math.max(
          240,
          Math.round(stage.clientHeight * 0.82),
        );
        if (event.key === " ") {
          event.preventDefault();
          stage.scrollBy({
            top: event.shiftKey ? -viewportStep : viewportStep,
            behavior: "smooth",
          });
        } else if (
          event.key === "ArrowDown" ||
          event.key === "s" ||
          event.key === "S"
        ) {
          event.preventDefault();
          stage.scrollBy({ top: 180, behavior: "smooth" });
        } else if (
          event.key === "ArrowUp" ||
          event.key === "w" ||
          event.key === "W"
        ) {
          event.preventDefault();
          stage.scrollBy({ top: -180, behavior: "smooth" });
        }
        return;
      }

      const goingNext =
        event.key === " " ||
        event.key === "ArrowRight" ||
        event.key === "d" ||
        event.key === "D";
      const goingPrev =
        event.key === "ArrowLeft" || event.key === "a" || event.key === "A";
      if (!goingNext && !goingPrev) {
        return;
      }
      event.preventDefault();
      const next = directionRef.current === "rtl" ? goingPrev : goingNext;
      onTurnPage(next ? 1 : -1, { fromRepeat: event.repeat });
    }

    window.addEventListener("keydown", onKeyDown);
    return () => window.removeEventListener("keydown", onKeyDown);
  }, [
    comic,
    stageRef,
    readModeRef,
    directionRef,
    spreadOffsetRef,
    scrollCustomWidthPctRef,
    chromeRef,
    isFullscreenRef,
    zoomScaleRef,
    bookmarkModalOpen,
    gridOpen,
    helpOpen,
    moreOpen,
    chaptersOpen,
    setBookmarkModalOpen,
    setGridOpen,
    setHelpOpen,
    setMoreOpen,
    setChaptersOpen,
    setAutoPlay,
    onToggleFavorite,
    onToggleBookmark,
    onChangeSpreadOffset,
    onChangeScrollCustomWidthPct,
    onResetZoom,
    onExitFullscreen,
    onToggleFullscreen,
    onRevealChrome,
    onBack,
    onGoChapter,
    onTurnPage,
  ]);
}
