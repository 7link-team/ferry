import { useCallback,useEffect,useState } from "react";
import { type CustomRecipe,DEFAULT_RECIPE,RECIPE_VARIABLE_KEYS,recipeVariables,sanitizeRecipe } from "./custom-theme";
import { CUSTOM_VARIABLE_KEYS,sanitizeCustomThemeVariables,type ThemeVariables } from "./theme-validation";

export const PALETTES = [
  { value: "modern", label: "现代简约" },
  { value: "fluent", label: "Fluent 2" },
  { value: "material", label: "Material 3" },
  { value: "flexoki", label: "Flexoki" },
  { value: "neoBrutalism", label: "新粗野主义" },
  { value: "custom", label: "自定义" },
] as const;
export type Palette = (typeof PALETTES)[number]["value"];
/** Theme-menu swatches: surface and signature colour of each palette. */
export const PALETTE_PREVIEWS = {
  modern: ["#fafafa", "#171717"],
  // Official surface and primary tokens (see each theme's tokens.json).
  fluent: ["#fad6dc", "#242424"], material: ["#fef7ff", "#6750a4"], flexoki: ["#fffcf0", "#24837b"],
  // Official Raft layer.frame and attention.400 from raft/tokens.json.
  neoBrutalism: ["oklch(0.8829 0.1623 91.9)", "oklch(0.7999 0.1308 354.26)"],
} as const satisfies Record<Exclude<Palette, "custom">, readonly [string, string]>;
export type Mode = "light" | "dark" | "system";
/** custom: the recipe (base theme + seed + presets); customLight/customDark: per-variable overrides applied last. */
export type ThemeState = { palette: Palette; mode: Mode; custom: CustomRecipe; customLight: ThemeVariables; customDark: ThemeVariables };
export const THEME_PREFERENCE_EVENT = "ui:theme-preference";
const KEY = "ferry.theme";
const DEFAULT: ThemeState = { palette: "modern", mode: "system", custom: DEFAULT_RECIPE, customLight: {}, customDark: {} };
let current: ThemeState | undefined;
/** Retired palettes map to their official-spec successors; anything else unknown falls back to modern. */
const RETIRED: Record<string, Palette> = { business: "fluent", eyeCare: "flexoki" };
const palette = (value: unknown): Palette => typeof value !== "string" ? DEFAULT.palette : PALETTES.some(p => p.value === value) ? value as Palette : RETIRED[value] ?? DEFAULT.palette;

function read(): ThemeState {
  if (current) return current;
  try {
    const saved = JSON.parse(localStorage.getItem(KEY) ?? "null") as Partial<ThemeState> | null;
    return {
      palette: palette(saved?.palette),
      mode: ["light", "dark", "system"].includes(saved?.mode ?? "") ? saved!.mode! : DEFAULT.mode,
      custom: sanitizeRecipe(saved?.custom),
      customLight: sanitizeCustomThemeVariables(saved?.customLight),
      customDark: sanitizeCustomThemeVariables(saved?.customDark),
    };
  } catch { return { ...DEFAULT }; }
}
const prefersDark = () => window.matchMedia("(prefers-color-scheme: dark)").matches;

/** Canvas resolves modern CSS colors to the literal sRGB values required by renderers. */
export function createThemeColorReader(element: Element) {
  const style = getComputedStyle(element);
  const canvas = document.createElement("canvas"); canvas.width = canvas.height = 1;
  const context = canvas.getContext("2d", { willReadFrequently: true });
  return (name: string, fallback: string) => {
    const value = style.getPropertyValue(name).trim() || fallback;
    if (!context) return fallback;
    context.clearRect(0, 0, 1, 1); context.fillStyle = fallback; context.fillStyle = value; context.fillRect(0, 0, 1, 1);
    const [r, g, b] = context.getImageData(0, 0, 1, 1).data;
    return `#${[r, g, b].map(channel => channel!.toString(16).padStart(2, "0")).join("")}`;
  };
}

/** Apply before React mounts, including custom colors, to avoid a first-paint flash. */
export function applyTheme(palette: Palette, mode: Mode) {
  const root = document.documentElement;
  const dark = mode === "dark" || (mode === "system" && prefersDark());
  root.classList.toggle("dark", dark);
  root.removeAttribute("data-palette");
  const state = read();
  // A custom theme renders as its base theme (components and shape), recoloured by the recipe.
  root.setAttribute("data-theme", palette === "custom" ? state.custom.base : palette);
  root.toggleAttribute("data-custom-theme", palette === "custom");
  root.style.colorScheme = dark ? "dark" : "light";
  [...RECIPE_VARIABLE_KEYS, ...CUSTOM_VARIABLE_KEYS].forEach(key => root.style.removeProperty(key));
  if (palette === "custom") {
    Object.entries({ ...recipeVariables(state.custom, dark), ...(dark ? state.customDark : state.customLight) }).forEach(([key, value]) => root.style.setProperty(key, value));
  }
}
export function initTheme() {
  current = undefined;
  const state = read();
  applyTheme(state.palette, state.mode);
}
const listeners = new Set<() => void>();
function update(next: Partial<ThemeState>, persist = true) {
  current = { ...read(), ...next };
  try { localStorage.setItem(KEY, JSON.stringify(current)); } catch { /* Keep the in-memory preference when storage is unavailable. */ }
  applyTheme(current.palette, current.mode);
  listeners.forEach(fn => fn());
  if (persist) window.dispatchEvent(new CustomEvent(THEME_PREFERENCE_EVENT, { detail: { ...current } }));
}
/** Cloud data passes through the same allowlists as browser preferences. */
export function restoreTheme(value?: Partial<ThemeState> | null) {
  update({
    palette: palette(value?.palette),
    mode: ["light", "dark", "system"].includes(value?.mode ?? "") ? value!.mode! : DEFAULT.mode,
    custom: sanitizeRecipe(value?.custom),
    customLight: sanitizeCustomThemeVariables(value?.customLight),
    customDark: sanitizeCustomThemeVariables(value?.customDark),
  }, false);
}
export function useTheme() {
  const [state, setState] = useState(read);
  useEffect(() => {
    const sync = () => setState({ ...read() });
    const mediaSync = () => { const value = read(); applyTheme(value.palette, value.mode); sync(); };
    const storageSync = (event: StorageEvent) => { if (event.key === KEY || event.key === null) { current = undefined; mediaSync(); } };
    listeners.add(sync);
    const media = window.matchMedia("(prefers-color-scheme: dark)");
    media.addEventListener("change", mediaSync);
    window.addEventListener("storage", storageSync);
    return () => { listeners.delete(sync); media.removeEventListener("change", mediaSync); window.removeEventListener("storage", storageSync); };
  }, []);
  const set = useCallback((next: Partial<Pick<ThemeState, "palette" | "mode">>) => update(next), []);
  const setCustomVariable = useCallback((mode: "light" | "dark", key: string, value: string) => {
    const name = mode === "dark" ? "customDark" : "customLight";
    const variables = { ...read()[name] };
    if (!value.trim()) delete variables[key];
    else {
      const sanitized = sanitizeCustomThemeVariables({ [key]: value.trim() });
      if (!sanitized[key]) return;
      variables[key] = sanitized[key];
    }
    update({ [name]: variables });
  }, []);
  /** An undefined field returns that setting to the base theme's own value. */
  const setCustom = useCallback((patch: { [K in keyof CustomRecipe]?: CustomRecipe[K] | undefined }) => {
    const next: Record<string, unknown> = { ...read().custom, ...patch };
    for (const key of Object.keys(patch)) if (patch[key as keyof CustomRecipe] === undefined) delete next[key];
    update({ custom: sanitizeRecipe(next) });
  }, []);
  /** Replace the whole custom theme at once (import, random, reset) with one save. */
  const replaceCustom = useCallback((value: Pick<ThemeState, "custom" | "customLight" | "customDark">) => update({ custom: sanitizeRecipe(value.custom), customLight: sanitizeCustomThemeVariables(value.customLight), customDark: sanitizeCustomThemeVariables(value.customDark) }), []);
  const resetCustomVariables = useCallback((mode?: "light" | "dark") => update(mode ? { [mode === "dark" ? "customDark" : "customLight"]: {} } : { customLight: {}, customDark: {} }), []);
  const resolved: "light" | "dark" = state.mode === "system" ? (prefersDark() ? "dark" : "light") : state.mode;
  return { ...state, resolved, set, setCustom, replaceCustom, setCustomVariable, resetCustomVariables };
}
