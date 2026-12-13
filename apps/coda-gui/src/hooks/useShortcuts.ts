// Global keyboard shortcuts (DESIGN.md), unless typing in a text field.
// Space play/pause, n/p or Ctrl+→/← next/previous, ←/→ seek ∓5 s,
// +/- volume, r repeat, a autoplay (off → artist → genre), q queue, f Now Playing (opening it also enters
// full screen, App's `openNowPlayingFullscreen`; closing it leaves a full
// screen it entered, `useFullscreen`), l lyrics (Now Playing only).

import { useEffect, useRef } from "react";
import { intent } from "../lib/ipc";
import type { Autoplay } from "../lib/types";
import { AUTOPLAY_NEXT } from "../components/Player";

const SEEK_STEP = 5;
const VOLUME_STEP = 5;

export function isTyping(target: EventTarget | null): boolean {
  if (!(target instanceof HTMLElement)) return false;
  if (target.isContentEditable) return true;
  if (target instanceof HTMLTextAreaElement || target instanceof HTMLSelectElement) return true;
  if (target instanceof HTMLInputElement) {
    return !["button", "checkbox", "radio", "range", "submit", "reset"].includes(target.type);
  }
  return false;
}

interface Options {
  volume: number;
  /** The autoplay setting, which `a` cycles. */
  autoplay: Autoplay;
  /** Playback intents work (started, playback available). */
  enabled: boolean;
  /** The engine accepts intents at all (not starting or quitting). */
  started: boolean;
  onToggleQueue: () => void;
  onToggleNowPlaying?: () => void;
  /** Lyrics mode; only given while Now Playing is shown. */
  onToggleLyrics?: () => void;
}

export function useShortcuts({
  volume,
  autoplay,
  enabled,
  started,
  onToggleQueue,
  onToggleNowPlaying,
  onToggleLyrics,
}: Options) {
  // Read through a ref so the listener is installed once.
  const state = useRef({
    volume,
    autoplay,
    enabled,
    started,
    onToggleQueue,
    onToggleNowPlaying,
    onToggleLyrics,
  });
  state.current = {
    volume,
    autoplay,
    enabled,
    started,
    onToggleQueue,
    onToggleNowPlaying,
    onToggleLyrics,
  };

  useEffect(() => {
    const onKeyDown = (e: KeyboardEvent) => {
      if (e.defaultPrevented || isTyping(e.target) || e.metaKey || e.altKey) return;
      const {
        volume,
        autoplay,
        enabled,
        started,
        onToggleQueue,
        onToggleNowPlaying,
        onToggleLyrics,
      } = state.current;
      const ctrl = e.ctrlKey;
      let handled = true;
      if (ctrl) {
        if (e.key === "ArrowRight") enabled && intent({ type: "next" });
        else if (e.key === "ArrowLeft") enabled && intent({ type: "previous" });
        else handled = false;
      } else {
        switch (e.key) {
          case " ":
            if (enabled) intent({ type: "togglePause" });
            break;
          case "n":
            if (enabled) intent({ type: "next" });
            break;
          case "p":
            if (enabled) intent({ type: "previous" });
            break;
          case "ArrowRight":
            if (enabled) intent({ type: "seekBy", seconds: SEEK_STEP });
            break;
          case "ArrowLeft":
            if (enabled) intent({ type: "seekBy", seconds: -SEEK_STEP });
            break;
          case "+":
          case "=":
            if (enabled) intent({ type: "setVolume", volume: Math.min(100, volume + VOLUME_STEP) });
            break;
          case "-":
            if (enabled) intent({ type: "setVolume", volume: Math.max(0, volume - VOLUME_STEP) });
            break;
          case "r":
            if (started) intent({ type: "cycleRepeat" });
            break;
          case "a":
            if (started) intent({ type: "setAutoplay", mode: AUTOPLAY_NEXT[autoplay] });
            break;
          case "q":
            onToggleQueue();
            break;
          case "f":
            if (onToggleNowPlaying) onToggleNowPlaying();
            else handled = false;
            break;
          case "l":
            if (onToggleLyrics) onToggleLyrics();
            else handled = false;
            break;
          default:
            handled = false;
        }
      }
      // Also stops Space from clicking a focused button.
      if (handled) e.preventDefault();
    };
    window.addEventListener("keydown", onKeyDown);
    return () => window.removeEventListener("keydown", onKeyDown);
  }, []);
}
