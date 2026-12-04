/**
 * Custom theme recipe: an official base theme (components, shape, surfaces) plus a seed colour,
 * corner and font presets. The seed is expanded per mode into contrast-checked roles and written
 * into the base theme's own variables, so every base keeps its component anatomy.
 */
import type { ThemeVariables } from "./theme-validation";

export const CUSTOM_BASES = ["modern", "fluent", "material", "flexoki", "neoBrutalism"] as const;
export const CUSTOM_RADII = ["sharp", "round", "pill"] as const;
export const CUSTOM_FONTS = ["system", "serif", "mono"] as const;
export type CustomBase = (typeof CUSTOM_BASES)[number];
export type CustomRadius = (typeof CUSTOM_RADII)[number];
export type CustomFont = (typeof CUSTOM_FONTS)[number];
/** Absent seed/radius/font mean "as the base theme defines it". */
export type CustomRecipe = { base: CustomBase; seed?: string; radius?: CustomRadius; font?: CustomFont };
export const DEFAULT_RECIPE: CustomRecipe = { base: "modern" };
export const SEED_SWATCHES = ["#6366f1", "#2563eb", "#0891b2", "#0d9488", "#16a34a", "#ca8a04", "#ea580c", "#dc2626", "#db2777", "#9333ea", "#475569"] as const;

const HEX = /^#[0-9a-f]{6}$/i;
const oneOf = <T extends string>(list: readonly T[], value: unknown): T | undefined => list.includes(value as T) ? value as T : undefined;
export function sanitizeRecipe(value: unknown): CustomRecipe {
  if (!value || typeof value !== "object" || Array.isArray(value)) return { ...DEFAULT_RECIPE };
  const raw = value as Record<string, unknown>;
  const recipe: CustomRecipe = { base: oneOf(CUSTOM_BASES, raw.base) ?? DEFAULT_RECIPE.base };
  if (typeof raw.seed === "string" && HEX.test(raw.seed)) recipe.seed = raw.seed.toLowerCase();
  const radius = oneOf(CUSTOM_RADII, raw.radius), font = oneOf(CUSTOM_FONTS, raw.font);
  if (radius) recipe.radius = radius;
  if (font) recipe.font = font;
  return recipe;
}

// --- OKLCH <-> sRGB (Björn Ottosson's OKLab) ---------------------------------------------------
type Lch = { l: number; c: number; h: number };
const toLinear = (v: number) => v <= 0.04045 ? v / 12.92 : ((v + 0.055) / 1.055) ** 2.4;
const toGamma = (v: number) => v <= 0.0031308 ? 12.92 * v : 1.055 * v ** (1 / 2.4) - 0.055;
function hexToRgb(hex: string) { const n = parseInt(hex.slice(1), 16); return [(n >> 16) & 255, (n >> 8) & 255, n & 255].map(v => v / 255) as [number, number, number]; }
function rgbToHex(rgb: number[]) { return `#${rgb.map(v => Math.round(Math.min(1, Math.max(0, v)) * 255).toString(16).padStart(2, "0")).join("")}`; }
export function hexToOklch(hex: string): Lch {
  const [r, g, b] = hexToRgb(hex).map(toLinear) as [number, number, number];
  const l = Math.cbrt(0.4122214708 * r + 0.5363325363 * g + 0.0514459929 * b);
  const m = Math.cbrt(0.2119034982 * r + 0.6806995451 * g + 0.1073969566 * b);
  const s = Math.cbrt(0.0883024619 * r + 0.2817188376 * g + 0.6299787005 * b);
  const L = 0.2104542553 * l + 0.793617785 * m - 0.0040720468 * s;
  const a = 1.9779984951 * l - 2.428592205 * m + 0.4505937099 * s;
  const bb = 0.0259040371 * l + 0.7827717662 * m - 0.808675766 * s;
  return { l: L, c: Math.hypot(a, bb), h: ((Math.atan2(bb, a) * 180) / Math.PI + 360) % 360 };
}
function oklchToLinear({ l: L, c, h }: Lch) {
  const a = c * Math.cos((h * Math.PI) / 180), b = c * Math.sin((h * Math.PI) / 180);
  const l = (L + 0.3963377774 * a + 0.2158037573 * b) ** 3;
  const m = (L - 0.1055613458 * a - 0.0638541728 * b) ** 3;
  const s = (L - 0.0894841775 * a - 1.291485548 * b) ** 3;
  return [4.0767416621 * l - 3.3077115913 * m + 0.2309699292 * s, -1.2684380046 * l + 2.6097574011 * m - 0.3413193965 * s, -0.0041960863 * l - 0.7034186147 * m + 1.707614701 * s];
}
/** Clamp into sRGB by reducing chroma, which keeps hue and lightness. */
export function oklchToHex(color: Lch): string {
  let { c } = color;
  for (let i = 0; i < 24; i++) {
    const rgb = oklchToLinear({ ...color, c });
    if (rgb.every(v => v >= -0.0005 && v <= 1.0005)) return rgbToHex(rgb.map(toGamma));
    c *= 0.9;
  }
  return rgbToHex(oklchToLinear({ ...color, c: 0 }).map(toGamma));
}
const luminance = (hex: string) => { const [r, g, b] = hexToRgb(hex).map(toLinear) as [number, number, number]; return 0.2126 * r + 0.7152 * g + 0.0722 * b; };
export function contrast(a: string, b: string) { const [x, y] = [luminance(a), luminance(b)].sort((p, q) => q - p) as [number, number]; return (x + 0.05) / (y + 0.05); }

/** Roles derived from the seed for one mode; text on each fill meets WCAG AA (4.5:1). */
export type SeedRoles = { primary: string; onPrimary: string; container: string; onContainer: string; accentText: string; pastel: string; pastelSoft: string };
export function seedRoles(seed: string, dark: boolean): SeedRoles {
  const { l, c, h } = hexToOklch(seed);
  const tone = (L: number, C: number) => oklchToHex({ l: L, c: Math.min(c, C), h });
  const inkLight = tone(0.98, 0.01), inkDark = tone(0.2, 0.03);
  let primary: string;
  if (dark) {
    let L = Math.max(l, 0.72);
    primary = tone(L, 0.16);
    while (contrast(primary, inkDark) < 4.5 && L < 0.95) primary = tone((L += 0.02), 0.16);
  } else {
    let L = l;
    primary = seed;
    // Light text by default: keep the colour when it carries white text, or when it is a genuinely
    // light colour (yellow, cyan) that carries dark text; otherwise darken it until white reads.
    const lightSeed = l >= 0.72 && contrast(seed, inkDark) >= 4.5;
    if (!lightSeed) while (contrast(primary, inkLight) < 4.5 && L > 0.2) primary = tone((L -= 0.01), c);
  }
  const onPrimary = !dark && contrast(primary, inkLight) >= 4.5 ? inkLight : contrast(primary, inkLight) >= contrast(primary, inkDark) ? inkLight : inkDark;
  return {
    primary, onPrimary,
    container: dark ? tone(0.33, 0.07) : tone(0.93, 0.05),
    onContainer: dark ? tone(0.93, 0.04) : tone(0.3, 0.1),
    accentText: dark ? tone(0.8, 0.14) : tone(0.48, 0.16),
    pastel: tone(0.82, 0.14), pastelSoft: tone(0.9, 0.1),
  };
}

const RADIUS: Record<CustomRadius, ThemeVariables> = {
  sharp: { "--radius": "0.125rem", "--button-radius": "2px", "--site-radius": "2px", "--site-radius-lg": "4px", "--md-card-radius": "4px", "--md-corner-extra-small": "2px", "--md-corner-extra-large": "4px" },
  round: { "--radius": "1rem", "--button-radius": "12px", "--site-radius": "12px", "--site-radius-lg": "20px", "--md-card-radius": "28px", "--md-corner-extra-small": "12px", "--md-corner-extra-large": "28px" },
  pill: { "--radius": "0.75rem", "--button-radius": "9999px", "--site-radius": "10px", "--site-radius-lg": "20px", "--md-card-radius": "24px", "--md-corner-extra-small": "12px", "--md-corner-extra-large": "28px" },
};
const FONT: Record<CustomFont, string> = {
  system: "system-ui, sans-serif",
  serif: 'Georgia, "Noto Serif SC", "Songti SC", "SimSun", serif',
  mono: 'var(--font-mono), "Courier New", monospace',
};

/** Variables the recipe writes for one mode, in the base theme's own names. */
export function recipeVariables(recipe: CustomRecipe, dark: boolean): ThemeVariables {
  const vars: ThemeVariables = {};
  if (recipe.seed) {
    const r = seedRoles(recipe.seed, dark);
    const shared = { "--primary": r.primary, "--primary-foreground": r.onPrimary, "--ring": r.primary, "--chart-1": r.primary };
    switch (recipe.base) {
      case "modern": Object.assign(vars, shared, { "--sidebar-primary": r.primary, "--sidebar-primary-foreground": r.onPrimary }); break;
      case "fluent": Object.assign(vars, {
        "--site-primary": r.primary, "--site-on-primary": r.onPrimary,
        "--site-primary-hover": `color-mix(in oklab, ${r.primary} 88%, ${r.onPrimary})`, "--site-primary-pressed": `color-mix(in oklab, ${r.primary} 80%, ${dark ? "#ffffff" : "#000000"})`,
        "--site-pill": r.container, "--site-pill-foreground": r.accentText, "--chart-1": r.accentText,
      }); break;
      case "material": Object.assign(vars, shared, {
        "--md-sys-color-primary": r.primary, "--md-sys-color-on-primary": r.onPrimary, "--md-primary": r.primary,
        "--md-sys-color-secondary-container": r.container, "--md-sys-color-on-secondary-container": r.onContainer,
        "--secondary": r.container, "--secondary-foreground": r.onContainer, "--accent": r.container, "--accent-foreground": r.onContainer,
        "--sidebar-primary": r.container, "--sidebar-primary-foreground": r.onContainer,
      }); break;
      case "flexoki": Object.assign(vars, { "--flexoki-cy": r.primary, "--flexoki-on-accent": r.onPrimary }); break;
      case "neoBrutalism": Object.assign(vars, { "--raft-attention-400": r.pastel, "--raft-selected": r.pastelSoft }); break;
    }
  }
  if (recipe.radius) Object.assign(vars, RADIUS[recipe.radius]);
  if (recipe.font) Object.assign(vars, { "--font-body": FONT[recipe.font], "--font-heading": FONT[recipe.font] });
  return vars;
}

/** Every property a recipe may set, so switching recipes can clear the previous one. */
export const RECIPE_VARIABLE_KEYS = [...new Set([
  ...CUSTOM_BASES.flatMap(base => Object.keys(recipeVariables({ base, seed: "#6366f1" }, false))),
  ...Object.values(RADIUS).flatMap(Object.keys), "--font-body", "--font-heading",
])];

/** A pleasant random seed: mid lightness, solid chroma, any hue. */
export function randomSeed() { return oklchToHex({ l: 0.5 + Math.random() * 0.12, c: 0.13 + Math.random() * 0.06, h: Math.random() * 360 }); }
