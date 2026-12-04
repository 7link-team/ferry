/**
 * Refresh the vendored upstream token snapshots used by build-official-themes.mjs.
 * Needs network and a scratch install of the pinned packages; normal builds never run this.
 *
 *   mkdir .tmp/theme-src && cd .tmp/theme-src && npm init -y
 *   npm i --ignore-scripts @fluentui/react-theme@9.2.2 @material/web@2.5.0 @material/material-color-utilities@0.4.0
 *   node scripts/snapshot-official-themes.mjs .tmp/theme-src
 */
import { build } from "esbuild";
import { copyFileSync, readFileSync, writeFileSync } from "node:fs";
import { createRequire } from "node:module";
import { join, resolve } from "node:path";
import { pathToFileURL } from "node:url";

const scratch = resolve(process.argv[2] ?? ".tmp/theme-src");
const modules = join(scratch, "node_modules");
const out = name => new URL(`../src/shared/theme/${name}/`, import.meta.url);
const json = value => `${JSON.stringify(value, null, 2)}\n`;
const versionOf = name => JSON.parse(readFileSync(join(modules, name, "package.json"), "utf8")).version;

// Fluent 2: the published web themes, unmodified.
const fluent = createRequire(join(scratch, "package.json"))("@fluentui/react-theme");
writeFileSync(new URL("tokens.json", out("fluent")), json({
  $source: { package: "@fluentui/react-theme", version: versionOf("@fluentui/react-theme"), tokens: versionOf("@fluentui/tokens"), exports: ["webLightTheme", "webDarkTheme"] },
  light: fluent.webLightTheme, dark: fluent.webDarkTheme,
}));
copyFileSync(join(modules, "@fluentui/react-theme/LICENSE"), new URL("LICENSE", out("fluent")));

// Material 3: baseline system tokens from the official Material Web token export.
const sass = join(modules, "@material/web/tokens/versions/latest/sass");
const vars = file => Object.fromEntries([...readFileSync(join(sass, file), "utf8").matchAll(/^\$([\w-]+):\s*(.+);$/gm)].map(match => [match[1], match[2].trim()]));
const palette = vars("_md-ref-palette.scss");
const resolveRef = value => value.replace(/md-ref-palette\.\$([\w-]+)/g, (_, key) => palette[key]);
const sysColor = file => Object.fromEntries(Object.entries(vars(file)).filter(([, value]) => value.startsWith("#") || value.startsWith("md-ref-palette")).map(([key, value]) => [key, resolveRef(value)]));
const version = /\/\/ Version: (.+)/.exec(readFileSync(join(sass, "_md-sys-color.scss"), "utf8"))[1];
// Material has no success/warning roles; derive them with the official custom-color API,
// harmonized to the baseline source color, from Material's own green 500 and orange 500.
const bundle = join(scratch, "mcu.bundle.mjs");
await build({ stdin: { contents: 'export * from "@material/material-color-utilities";', resolveDir: scratch }, bundle: true, format: "esm", platform: "node", outfile: bundle, logLevel: "warning" });
const { argbFromHex, customColor, hexFromArgb } = await import(pathToFileURL(bundle).href);
const source = "#6750a4";
const custom = Object.fromEntries([["success", "#4caf50"], ["warning", "#ff9800"]].map(([name, seed]) => {
  const group = customColor(argbFromHex(source), { name, value: argbFromHex(seed), blend: true });
  const hex = scheme => Object.fromEntries(Object.entries(scheme).map(([key, value]) => [key, hexFromArgb(value)]));
  return [name, { seed, light: hex(group.light), dark: hex(group.dark) }];
}));
writeFileSync(new URL("tokens.json", out("material")), json({
  $source: { package: "@material/web", version: versionOf("@material/web"), designSystem: `Google Material 3 ${version}`, path: "tokens/versions/latest/sass", customColors: { package: "@material/material-color-utilities", version: versionOf("@material/material-color-utilities"), source, blend: true } },
  light: sysColor("_md-sys-color.scss"), dark: sysColor("_md-sys-color__dark.scss"),
  shape: vars("_md-sys-shape.scss"), typeface: vars("_md-ref-typeface.scss"), customColors: custom,
}));
copyFileSync(join(modules, "@material/web/LICENSE"), new URL("LICENSE", out("material")));

