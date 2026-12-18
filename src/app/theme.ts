import { useSyncExternalStore } from "react";
import type { EffectiveTheme, ThemeMode } from "./types";

const THEME_STORAGE_KEY = "datanexa.theme";

function isThemeMode(value: string | null): value is ThemeMode {
  return value === "system" || value === "light" || value === "dark";
}

export function systemTheme(): EffectiveTheme {
  if (typeof window === "undefined") return "light";
  return window.matchMedia("(prefers-color-scheme: dark)").matches ? "dark" : "light";
}

export function resolveTheme(mode: ThemeMode, fallback: EffectiveTheme): EffectiveTheme {
  return mode === "system" ? fallback : mode;
}

export function detectThemeMode(): ThemeMode {
  if (typeof window === "undefined") return "system";
  const stored = window.localStorage.getItem(THEME_STORAGE_KEY);
  return isThemeMode(stored) ? stored : "system";
}

export function persistThemeMode(mode: ThemeMode) {
  if (typeof window !== "undefined") {
    window.localStorage.setItem(THEME_STORAGE_KEY, mode);
  }
}

function subscribeDarkTheme(onStoreChange: () => void) {
  if (typeof document === "undefined") return () => {};
  const observer = new MutationObserver(onStoreChange);
  observer.observe(document.documentElement, { attributes: true, attributeFilter: ["class"] });
  return () => observer.disconnect();
}

function getDarkThemeSnapshot() {
  return typeof document !== "undefined" && document.documentElement.classList.contains("dark");
}

/** Tracks the effective `.dark` class on `<html>` across main and auxiliary windows. */
export function useDarkTheme(): boolean {
  return useSyncExternalStore(subscribeDarkTheme, getDarkThemeSnapshot, () => false);
}
