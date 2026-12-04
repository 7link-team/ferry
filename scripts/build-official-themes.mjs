/**
 * Map vendored official token snapshots (see snapshot-official-themes.mjs) to Ferry's semantic
 * variables. Never edit the generated CSS by hand; `--check` verifies it without writing.
 */
import { readFileSync, writeFileSync } from "node:fs";

const dir = name => new URL(`../src/shared/theme/${name}/`, import.meta.url);
const load = name => JSON.parse(readFileSync(new URL("tokens.json", dir(name)), "utf8"));
const ROLES = ["background", "foreground", "card", "card-foreground", "popover", "popover-foreground", "primary", "primary-foreground", "secondary", "secondary-foreground", "muted", "muted-foreground", "accent", "accent-foreground", "destructive", "destructive-foreground", "success", "success-foreground", "warning", "warning-foreground", "border", "input", "ring", "sidebar", "sidebar-foreground", "sidebar-primary", "sidebar-primary-foreground", "sidebar-accent", "sidebar-accent-foreground", "sidebar-border", "sidebar-ring", "chart-1", "chart-2", "chart-3", "chart-4", "chart-5"];

/** Each role names its upstream token; `lookup` resolves it per mode and fails on unknown names. */
function block(selector, mapping, lookup) {
  const missing = ROLES.filter(role => !(role in mapping));
  if (missing.length) throw new Error(`${selector} lacks roles: ${missing.join(", ")}`);
  return `${selector} {\n${ROLES.map(role => {
    const token = mapping[role], value = lookup(token);
    if (!value) throw new Error(`${selector}: unknown upstream token ${token}`);
    return `  --${role}: ${value}; /* ${token} */`;
  }).join("\n")}\n}`;
}
const pick = source => token => {
  const mix = /^mix\((\w[\w-]*) (\d+)%, (\w[\w-]*)\)$/.exec(token);
  if (mix) { const a = source[mix[1]], b = source[mix[3]]; return a && b ? `color-mix(in oklab, ${a} ${mix[2]}%, ${b})` : undefined; }
  return source[token];
};

const themes = [];

// Fluent 2 (web): neutral layers for surfaces, brand for primary actions, status tokens for state.
{
  const tokens = load("fluent");
  const map = {
    background: "colorNeutralBackground2", foreground: "colorNeutralForeground1",
    card: "colorNeutralBackground1", "card-foreground": "colorNeutralForeground1",
    popover: "colorNeutralBackground1", "popover-foreground": "colorNeutralForeground1",
    primary: "colorBrandBackground", "primary-foreground": "colorNeutralForegroundOnBrand",
    secondary: "colorNeutralBackground3", "secondary-foreground": "colorNeutralForeground1",
    muted: "colorNeutralBackground3", "muted-foreground": "colorNeutralForeground3",
    accent: "colorSubtleBackgroundHover", "accent-foreground": "colorNeutralForeground1",
    destructive: "colorStatusDangerBackground3", "destructive-foreground": "colorNeutralForegroundOnBrand",
    success: "colorStatusSuccessBackground3", "success-foreground": "colorNeutralForegroundOnBrand",
    warning: "colorStatusWarningBackground3", "warning-foreground": "colorNeutralForeground1Static",
    border: "colorNeutralStroke2", input: "colorNeutralStroke1", ring: "colorStrokeFocus2",
    // NavDrawer: neutral background 4; a selected item keeps that surface, turns semibold and shows
    // the brand indicator (drawn in theme.css); hover uses the subtle background.
    sidebar: "colorNeutralBackground4", "sidebar-foreground": "colorNeutralForeground2",
    "sidebar-primary": "colorNeutralBackground4", "sidebar-primary-foreground": "colorNeutralForeground2",
    "sidebar-accent": "colorSubtleBackgroundHover", "sidebar-accent-foreground": "colorNeutralForeground2Hover",
    "sidebar-border": "colorNeutralStroke2", "sidebar-ring": "colorStrokeFocus2",
    "chart-1": "colorPaletteBlueBorderActive", "chart-2": "colorPaletteTealBorderActive", "chart-3": "colorPaletteBerryBorderActive",
    "chart-4": "colorPaletteMarigoldBorderActive", "chart-5": "colorPalettePurpleBorderActive",
  };
  // Tokens the component adapter (theme.css) uses, under Fluent's own CSS variable names.
  const FLUENT_VARS = ["borderRadiusSmall", "borderRadiusMedium", "borderRadiusXLarge", "shadow4", "shadow16", "shadow64",
    "fontFamilyBase", "fontFamilyMonospace", "durationNormal", "durationFaster", "curveEasyEase",
    "colorNeutralForeground1", "colorNeutralForeground2", "colorNeutralForeground2Hover", "colorNeutralForeground2Pressed", "colorNeutralForeground3", "colorNeutralForegroundOnBrand",
    "colorNeutralForegroundDisabled", "colorNeutralBackgroundDisabled", "colorNeutralStrokeDisabled",
    "colorNeutralBackground1", "colorNeutralBackground1Hover", "colorNeutralBackground1Pressed", "colorNeutralBackground4",
    "colorSubtleBackgroundHover", "colorSubtleBackgroundPressed", "colorSubtleBackgroundSelected",
    "colorNeutralStroke1", "colorNeutralStroke1Hover", "colorNeutralStroke1Pressed", "colorNeutralStroke2",
    "colorNeutralStrokeAccessible", "colorNeutralStrokeAccessibleHover", "colorNeutralStrokeAccessiblePressed",
    "colorBrandBackground", "colorBrandBackgroundHover", "colorBrandBackgroundPressed",
    "colorCompoundBrandBackground", "colorCompoundBrandBackgroundHover", "colorCompoundBrandBackgroundPressed",
    "colorCompoundBrandStroke", "colorCompoundBrandStrokePressed", "colorNeutralForeground2BrandSelected",
    "colorStatusDangerBackground3", "colorStatusDangerBackground3Hover", "colorStatusDangerBackground3Pressed"];
  const shape = mode => FLUENT_VARS.map(name => {
    if (tokens[mode][name] === undefined) throw new Error(`unknown Fluent token ${name}`);
    return `  --${name}: ${tokens[mode][name]};`;
  }).join("\n");
  themes.push({ name: "fluent", header: `Fluent 2 web themes from ${tokens.$source.package}@${tokens.$source.version} (tokens ${tokens.$source.tokens}), MIT: ./LICENSE.`,
    css: `${block(':root[data-theme="fluent"]', map, pick(tokens.light)).replace(/\n}$/, `\n${shape("light")}\n}`)}\n${block(':root[data-theme="fluent"].dark', map, pick(tokens.dark)).replace(/\n}$/, `\n${shape("dark")}\n}`)}` });
}

// Material 3 baseline: surface containers by elevation, secondary-container as the active indicator.
{
  const tokens = load("material");
  const map = {
    background: "surface", foreground: "on-surface",
    card: "surface-container-low", "card-foreground": "on-surface",
    popover: "surface-container", "popover-foreground": "on-surface",
    primary: "primary", "primary-foreground": "on-primary",
    secondary: "secondary-container", "secondary-foreground": "on-secondary-container",
    muted: "surface-container-high", "muted-foreground": "on-surface-variant",
    accent: "secondary-container", "accent-foreground": "on-secondary-container",
    destructive: "error", "destructive-foreground": "on-error",
    success: "success", "success-foreground": "on-success",
    warning: "warning", "warning-foreground": "on-warning",
    border: "outline-variant", input: "outline", ring: "secondary",
    sidebar: "surface-container-low", "sidebar-foreground": "on-surface-variant",
    "sidebar-primary": "secondary-container", "sidebar-primary-foreground": "on-secondary-container",
    "sidebar-accent": "surface-container-highest", "sidebar-accent-foreground": "on-surface",
    "sidebar-border": "outline-variant", "sidebar-ring": "secondary",
    "chart-1": "primary", "chart-2": "tertiary", "chart-3": "success", "chart-4": "warning", "chart-5": "secondary",
  };
  // System colors the component adapter (theme.css) uses, under Material's own CSS variable names.
  const MD_COLORS = ["surface", "surface-container-lowest", "surface-container-low", "surface-container", "surface-container-high", "surface-container-highest",
    "on-surface", "on-surface-variant", "outline", "outline-variant", "primary", "on-primary", "secondary-container", "on-secondary-container", "error"];
  const withCustom = mode => ({ ...tokens[mode], success: tokens.customColors.success[mode].color, "on-success": tokens.customColors.success[mode].onColor, warning: tokens.customColors.warning[mode].color, "on-warning": tokens.customColors.warning[mode].onColor });
  const shape = mode => {
    const s = tokens.shape, c = tokens[mode];
    return `  --md-corner-extra-small: ${s["corner-extra-small"]};\n  --md-corner-small: ${s["corner-small"]};\n  --md-corner-medium: ${s["corner-medium"]};\n  --md-corner-large: ${s["corner-large"]};\n  --md-corner-extra-large: ${s["corner-extra-large"]};\n  --md-corner-full: ${s["corner-full"]};\n  --md-surface-container-high: ${c["surface-container-high"]};\n  --md-on-surface: ${c["on-surface"]};\n  --md-primary: ${c.primary};\n  --md-font: "${tokens.typeface.plain}";\n${MD_COLORS.map(name => {
      if (!c[name]) throw new Error(`unknown Material token ${name}`);
      return `  --md-sys-color-${name}: ${c[name]};`;
    }).join("\n")}`;
  };
  themes.push({ name: "material", header: `Material 3 baseline from ${tokens.$source.package}@${tokens.$source.version} (${tokens.$source.designSystem}), Apache-2.0: ./LICENSE.\n * success/warning: ${tokens.$source.customColors.package}@${tokens.$source.customColors.version} customColor(), harmonized to ${tokens.$source.customColors.source}.`,
    css: `${block(':root[data-theme="material"]', map, pick(withCustom("light"))).replace(/\n}$/, `\n${shape("light")}\n}`)}\n${block(':root[data-theme="material"].dark', map, pick(withCustom("dark"))).replace(/\n}$/, `\n${shape("dark")}\n}`)}` });
}

let stale = [];
for (const theme of themes) {
  const css = `/* Generated by scripts/build-official-themes.mjs from ./tokens.json; do not edit.\n * ${theme.header} */\n${theme.css}\n`;
  const file = new URL("tokens.generated.css", dir(theme.name));
  if (process.argv.includes("--check")) { let current = ""; try { current = readFileSync(file, "utf8"); } catch { /* missing */ } if (current !== css) stale.push(theme.name); }
  else writeFileSync(file, css);
}
if (stale.length) throw new Error(`Stale official theme CSS (${stale.join(", ")}). Run node scripts/build-official-themes.mjs.`);
