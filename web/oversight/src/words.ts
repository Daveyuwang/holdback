import { useSyncExternalStore } from "react";
import { still } from "./motion";
import type { Both } from "./types";

export type Lang = "zh" | "en";
export type Theme = "system" | "light" | "dark";

const saved = (key: string) => {
  try {
    return localStorage.getItem(`holdback-${key}`);
  } catch {
    return null;
  }
};
const night = matchMedia("(prefers-color-scheme: dark)");
const choice = {
  lang: (saved("lang") ?? (navigator.language.startsWith("zh") ? "zh" : "en")) as Lang,
  theme: (saved("theme") ?? "system") as Theme,
  /** Whether the computer calls when an agent stops or asks. */
  bell: (saved("bell") ?? "") as "" | "on" | "off",
};
let now = { ...choice };
const heard = new Set<() => void>();

function apply() {
  const root = document.documentElement;
  root.lang = choice.lang === "zh" ? "zh-CN" : "en";
  root.dataset.theme = choice.theme === "system" ? (night.matches ? "dark" : "light") : choice.theme;
  now = { ...choice };
  heard.forEach((tell) => tell());
}
night.addEventListener("change", apply);
apply();

export function choose(key: keyof typeof choice, value: string) {
  Object.assign(choice, { [key]: value });
  try {
    localStorage.setItem(`holdback-${key}`, value);
  } catch {
    // A browser that stores nothing keeps the choice until the page is closed.
  }
  // A second choice cuts the blend of the first one short. That is no error.
  if (key === "theme" && document.startViewTransition && !still()) document.startViewTransition(apply).ready.catch(() => {});
  else apply();
}

/** Draws again when the reader changes the language or the theme. */
export const useChoice = () =>
  useSyncExternalStore(
    (tell) => {
      heard.add(tell);
      return () => heard.delete(tell);
    },
    () => now,
  );

/** The page's own words, in the reader's language. */
export const L = (en: string, zh: string) => (choice.lang === "zh" ? zh : en);
export const say = (t: Both) => t[choice.lang];

const locale = () => (choice.lang === "zh" ? "zh-CN" : "en-US");
export const count = (n: number) => n.toLocaleString("en-US");
export const clock = (t: number) => new Date(t * 1000).toLocaleTimeString("en-GB", { hour: "2-digit", minute: "2-digit" });

/** The clock for today, the day for anything older. */
export function when(t: number): string {
  const day = (d: Date) => new Date(d.getFullYear(), d.getMonth(), d.getDate()).getTime();
  const at = new Date(t * 1000);
  const ago = Math.round((day(new Date()) - day(at)) / 86_400_000);
  if (ago <= 0) return clock(t);
  if (ago === 1) return L("Yesterday", "昨天");
  return at.toLocaleDateString(locale(), { month: "short", day: "numeric", ...(at.getFullYear() === new Date().getFullYear() ? {} : { year: "numeric" }) });
}

export function span(seconds: number): string {
  const m = Math.max(1, Math.round(seconds / 60));
  const h = Math.floor(m / 60);
  return h ? L(`${h} h ${m % 60} min`, `${h} 小时 ${m % 60} 分`) : L(`${m} min`, `${m} 分钟`);
}
