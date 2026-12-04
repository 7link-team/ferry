import { act } from "react";
import { createRoot,type Root } from "react-dom/client";
import { afterEach,beforeEach,expect,it,vi } from "vitest";
import { i18n } from "../../shared/i18n/i18n";
import { setLocale,supportedLocales } from "../../shared/i18n/locale";
import themeMessages from "../../shared/i18n/locales/theme.json";
import { applyTheme,initTheme,PALETTES,restoreTheme,useTheme } from "../../shared/theme/theme";
import { contrast,hexToOklch,oklchToHex,sanitizeRecipe,seedRoles } from "../../shared/theme/custom-theme";
import { sanitizeCustomThemeVariables } from "../../shared/theme/theme-validation";
import { ThemeSwitcher } from "../../shared/theme/ThemeSwitcher";

let root: Root;
let host: HTMLDivElement;
let theme: ReturnType<typeof useTheme>;
let mediaChange: (() => void) | undefined;
let dark = false;
function Probe() { theme = useTheme(); return null; }
beforeEach(() => {
  localStorage.clear();
  dark = false;
  vi.stubGlobal("IS_REACT_ACT_ENVIRONMENT", true);
  vi.stubGlobal("matchMedia", () => ({ matches: dark, addEventListener: (_: string, listener: () => void) => { mediaChange = listener; }, removeEventListener: () => {} }));
  initTheme();
  host = document.createElement("div"); document.body.append(host); root = createRoot(host);
});
afterEach(() => { act(() => root.unmount()); host.remove(); vi.unstubAllGlobals(); });
it("migrates saved legacy palettes to modern while preserving the display mode", () => {
  for (const palette of ["erp", "shadcn", "unknown", "pinkKawaii"]) {
    localStorage.setItem("ferry.theme", JSON.stringify({ palette, mode: "dark" }));
    initTheme();
    expect(document.documentElement.dataset.theme).toBe("modern");
    expect(document.documentElement.classList.contains("dark")).toBe(true);
    expect(document.documentElement.hasAttribute("data-palette")).toBe(false);
  }
  expect(PALETTES.map(p => p.value)).toEqual(["modern", "fluent", "material", "flexoki", "neoBrutalism", "custom"]);
});
it("moves retired palettes to their official-spec successors locally and from the account", () => {
  for (const [legacy, successor] of [["business", "fluent"], ["eyeCare", "flexoki"]] as const) {
    localStorage.setItem("ferry.theme", JSON.stringify({ palette: legacy, mode: "dark" }));
    initTheme();
    expect(document.documentElement.dataset.theme).toBe(successor);
    expect(document.documentElement.classList.contains("dark")).toBe(true);
  }
  act(() => root.render(<Probe />));
  act(() => restoreTheme({ palette: "eyeCare" as never, mode: "light" }));
  expect(theme.palette).toBe("flexoki");
  expect(document.documentElement.dataset.theme).toBe("flexoki");
});

it("provides complete theme catalogs and reactively translates without changing the selected palette", () => {
  const expected = Object.keys(themeMessages['en-US']).sort();
  for (const locale of supportedLocales) {
    expect(Object.keys(themeMessages[locale]).sort()).toEqual(expected);
    for (const value of Object.values(themeMessages[locale])) expect(value.trim()).not.toBe('');
  }
  act(() => {
    setLocale('en-US');
    root.render(<ThemeSwitcher />);
  });
  expect(host.querySelector('[aria-label="Theme"]')?.textContent).toContain('Modern Minimal');
  act(() => setLocale('ja-JP'));
  expect(host.querySelector('[aria-label="テーマ"]')?.textContent).toContain('モダンミニマル');
  expect(document.documentElement.dataset.theme).toBe('modern');
  expect(i18n.t('importFailed', { ns: 'theme', keySeparator: false })).toContain('JSON');
  act(() => setLocale('zh-CN'));
});
it("persists separate light and dark customization, clears overrides on leaving custom, and restores on reload", () => {
  act(() => root.render(<Probe />));
  act(() => { theme.set({ palette: "custom", mode: "light" }); theme.setCustomVariable("light", "--primary", "#123456"); theme.setCustomVariable("dark", "--primary", "#abcdef"); });
  expect(document.documentElement.style.getPropertyValue("--primary")).toBe("#123456");
  act(() => theme.set({ mode: "dark" }));
  expect(document.documentElement.style.getPropertyValue("--primary")).toBe("#abcdef");
  act(() => theme.set({ palette: "fluent" }));
  expect(document.documentElement.style.getPropertyValue("--primary")).toBe("");
  act(() => theme.set({ palette: "custom" }));
  initTheme();
  expect(document.documentElement.style.getPropertyValue("--primary")).toBe("#abcdef");
  act(() => theme.resetCustomVariables());
  expect(theme.customLight).toEqual({}); expect(theme.customDark).toEqual({});
});
it("renders a custom theme as its base theme, recoloured by the seed, with overrides applied last", () => {
  act(() => root.render(<Probe />));
  const style = document.documentElement.style;
  act(() => { theme.set({ palette: "custom", mode: "light" }); theme.setCustom({ base: "material", seed: "#2563eb", radius: "pill", font: "serif" }); });
  expect(document.documentElement.dataset.theme).toBe("material");
  expect(document.documentElement.hasAttribute("data-custom-theme")).toBe(true);
  expect(style.getPropertyValue("--md-sys-color-primary")).toBe("#2563eb");
  expect(style.getPropertyValue("--button-radius")).toBe("9999px");
  expect(style.getPropertyValue("--font-body")).toContain("serif");
  act(() => theme.setCustomVariable("light", "--primary", "#123456"));
  expect(style.getPropertyValue("--primary")).toBe("#123456");
  act(() => theme.setCustom({ base: "fluent", radius: undefined }));
  expect(document.documentElement.dataset.theme).toBe("fluent");
  expect(style.getPropertyValue("--md-sys-color-primary")).toBe("");
  expect(style.getPropertyValue("--site-primary")).toBe("#2563eb");
  expect(style.getPropertyValue("--button-radius")).toBe("");
  act(() => theme.set({ palette: "modern" }));
  expect(document.documentElement.hasAttribute("data-custom-theme")).toBe(false);
  expect(style.getPropertyValue("--site-primary")).toBe("");
  expect(style.getPropertyValue("--font-body")).toBe("");
  expect(theme.custom).toEqual({ base: "fluent", seed: "#2563eb", font: "serif" });
});
it("generates readable roles from any seed in both modes and sanitises recipes", () => {
  for (const seed of ["#ffff00", "#00ffff", "#6366f1", "#111111", "#ff0000", "#ffffff"]) for (const dark of [false, true]) {
    const roles = seedRoles(seed, dark);
    expect(contrast(roles.primary, roles.onPrimary)).toBeGreaterThanOrEqual(4.5);
    expect(contrast(roles.container, roles.onContainer)).toBeGreaterThanOrEqual(4.5);
  }
  expect(seedRoles("#123456", false).primary).toBe("#123456");
  expect(oklchToHex(hexToOklch("#6750a4"))).toBe("#6750a4");
  expect(sanitizeRecipe({ base: "custom", seed: "red", radius: "huge", font: "serif", extra: 1 })).toEqual({ base: "modern", font: "serif" });
  restoreTheme({ palette: "custom", mode: "light", custom: { base: "neoBrutalism", seed: "#16A34A" } as never, customLight: {}, customDark: {} });
  expect(document.documentElement.dataset.theme).toBe("neoBrutalism");
  expect(document.documentElement.style.getPropertyValue("--raft-attention-400")).toMatch(/^#[0-9a-f]{6}$/);
});
it("applies system mode changes immediately to the document and hook", () => {
  act(() => root.render(<Probe />));
  act(() => { dark = true; mediaChange?.(); });
  expect(theme.resolved).toBe("dark");
  expect(document.documentElement.style.colorScheme).toBe("dark");
});
it("rejects unrecognized variables and executable CSS but retains semantic status colors", () => {
  expect(sanitizeCustomThemeVariables({ "--primary": "url(https://example.test)", "--unknown": "#123456", "--success": "#123456", "--warning": "#abcdef", "--radius": "9rem" })).toEqual({ "--success": "#123456", "--warning": "#abcdef" });
  localStorage.setItem("ferry.theme", "null"); initTheme();
  applyTheme("modern", "light");
  expect(document.documentElement.dataset.theme).toBe("modern");
});
it("keeps theme changes usable when local storage refuses writes", () => {
  act(() => root.render(<Probe />));
  const spy = vi.spyOn(Storage.prototype, "setItem").mockImplementation(() => { throw new Error("denied"); });
  try {
    act(() => theme.set({ palette: "material", mode: "dark" }));
    expect(theme.palette).toBe("material"); expect(theme.resolved).toBe("dark");
    act(() => theme.set({ mode: "light" }));
    expect(theme.palette).toBe("material"); expect(theme.resolved).toBe("light");
  } finally { spy.mockRestore(); }
});
