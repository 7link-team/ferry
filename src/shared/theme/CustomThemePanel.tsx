import { Download,RotateCcw,Shuffle,Upload } from 'lucide-react';
import { useLayoutEffect,useRef,useState } from 'react';
import { useTranslation } from 'react-i18next';
import '../i18n/i18n';

import { Button } from '../ui/button';
import { Checkbox } from '../ui/checkbox';
import { Input } from '../ui/input';
import { Switch } from '../ui/switch';
import { Tabs,TabsContent,TabsList,TabsTrigger } from '../ui/tabs';
import { CUSTOM_BASES,CUSTOM_FONTS,CUSTOM_RADII,DEFAULT_RECIPE,randomSeed,type CustomRecipe,SEED_SWATCHES } from './custom-theme';
import { PALETTE_PREVIEWS,useTheme } from './theme';

const colorKeys = [
  { key: '--background', labelKey: 'background' },
  { key: '--foreground', labelKey: 'foreground' },
  { key: '--card', labelKey: 'card' },
  { key: '--card-foreground', labelKey: 'cardForeground' },
  { key: '--popover', labelKey: 'popover' },
  { key: '--popover-foreground', labelKey: 'popoverForeground' },
  { key: '--primary', labelKey: 'primary' },
  { key: '--primary-foreground', labelKey: 'primaryForeground' },
  { key: '--secondary', labelKey: 'secondary' },
  { key: '--secondary-foreground', labelKey: 'secondaryForeground' },
  { key: '--muted', labelKey: 'muted' },
  { key: '--muted-foreground', labelKey: 'mutedForeground' },
  { key: '--accent', labelKey: 'accent' },
  { key: '--accent-foreground', labelKey: 'accentForeground' },
  { key: '--destructive', labelKey: 'destructive' },
  { key: '--destructive-foreground', labelKey: 'destructiveForeground' },
  { key: '--success', labelKey: 'success' },
  { key: '--warning', labelKey: 'warning' },
  { key: '--border', labelKey: 'border' },
  { key: '--input', labelKey: 'input' },
  { key: '--ring', labelKey: 'ring' },
];

const shadowPresets = [
  { value: 'none', labelKey: 'none' },
  { value: 'soft', labelKey: 'soft', sm: '0 1px 2px 0 rgb(0 0 0 / 0.05)', md: '0 4px 6px -1px rgb(0 0 0 / 0.08), 0 2px 4px -2px rgb(0 0 0 / 0.04)', lg: '0 10px 15px -3px rgb(0 0 0 / 0.08), 0 4px 6px -4px rgb(0 0 0 / 0.04)' },
  { value: 'medium', labelKey: 'medium', sm: '0 1px 2px 0 rgb(0 0 0 / 0.08)', md: '0 8px 16px -4px rgb(0 0 0 / 0.12), 0 4px 8px -4px rgb(0 0 0 / 0.06)', lg: '0 20px 25px -5px rgb(0 0 0 / 0.12), 0 8px 10px -6px rgb(0 0 0 / 0.06)' },
  { value: 'hard', labelKey: 'hard', sm: '3px 3px 0 0 rgb(0 0 0 / 1)', md: '5px 5px 0 0 rgb(0 0 0 / 1)', lg: '8px 8px 0 0 rgb(0 0 0 / 1)' },
  { value: 'glow', labelKey: 'glow', sm: '0 1px 2px 0 rgb(99 102 241 / 0.2)', md: '0 4px 18px rgb(99 102 241 / 0.35)', lg: '0 10px 25px -5px rgb(99 102 241 / 0.4)' },
];

/** #rrggbb for the native colour input, resolved by the browser from any CSS colour. */
function cssColorToHex(value: string | undefined): string {
  const v = value?.trim();
  if (!v) return '';
  if (/^#[0-9a-f]{6}$/i.test(v)) return v.toLowerCase();
  if (typeof document === 'undefined') return '';
  const probe = document.createElement('span');
  probe.style.color = v;
  document.body.appendChild(probe);
  const rgb = getComputedStyle(probe).color;
  probe.remove();
  const m = /rgba?\(([\d.]+),\s*([\d.]+),\s*([\d.]+)/.exec(rgb);
  if (!m) return '';
  const toHex = (n: string) => Math.round(Number(n)).toString(16).padStart(2, '0');
  return `#${toHex(m[1]!)}${toHex(m[2]!)}${toHex(m[3]!)}`;
}

/** Labelled row of mutually exclusive choices; selected uses the theme's primary button. */
function Choice<T extends string>({ label, options, value, onChange }: { label: string; options: { value: T | undefined; label: string; swatch?: readonly [string, string] }[]; value: T | undefined; onChange: (value: T | undefined) => void }) {
  return (
    <section className="space-y-2">
      <h3 className="text-sm font-medium">{label}</h3>
      <div role="group" aria-label={label} className="flex flex-wrap gap-2">
        {options.map(option => (
          <Button key={option.value ?? 'base'} type="button" size="sm" variant={option.value === value ? 'default' : 'outline'} aria-pressed={option.value === value} onClick={() => onChange(option.value)} className="gap-2">
            {option.swatch && <span aria-hidden="true" className="flex size-4 items-center justify-center rounded-[4px] border border-black/10" style={{ background: option.swatch[0] }}><span className="block size-2 rounded-[2px]" style={{ background: option.swatch[1] }} /></span>}
            {option.label}
          </Button>
        ))}
      </div>
    </section>
  );
}

export function CustomThemePanel() {
  const { t: translate } = useTranslation('theme');
  const t = (key: string) => translate(key, { keySeparator: false });
  const theme = useTheme();
  const { custom, customLight, customDark, setCustom, replaceCustom, setCustomVariable } = theme;
  const [mode, setMode] = useState<'light' | 'dark'>(theme.resolved);
  const [importText, setImportText] = useState('');
  const [showImport, setShowImport] = useState(false);
  const importInput = useRef<HTMLTextAreaElement>(null);
  const scrollPanel = useRef<HTMLDivElement>(null);
  const [feedback, setFeedback] = useState('');
  const [colorDrafts, setColorDrafts] = useState<Record<string, string>>({});
  const [seedDraft, setSeedDraft] = useState<string>();

  useLayoutEffect(() => {
    if (!showImport) return;
    importInput.current?.focus({ preventScroll: true });
    const panel = scrollPanel.current;
    if (panel) panel.scrollTop = panel.scrollHeight;
  }, [showImport]);

  const overrides = mode === 'light' ? customLight : customDark;
  const draftKey = (themeMode: string, key: string) => `${themeMode}:${key}`;
  /** Swatch shows the override, else the live value while that mode is displayed. */
  const swatchHex = (themeMode: 'light' | 'dark', key: string) => {
    const override = cssColorToHex((themeMode === 'light' ? customLight : customDark)[key]);
    if (override) return override;
    if (typeof document !== 'undefined' && themeMode === theme.resolved) return cssColorToHex(getComputedStyle(document.documentElement).getPropertyValue(key)) || '#000000';
    return '#000000';
  };
  const setColor = (themeMode: 'light' | 'dark', key: string, value: string) => {
    setColorDrafts(prev => ({ ...prev, [draftKey(themeMode, key)]: value }));
    setCustomVariable(themeMode, key, value);
  };
  const clearDraft = (themeMode: string, key: string) => setColorDrafts(prev => { const next = { ...prev }; delete next[draftKey(themeMode, key)]; return next; });

  const applyShadowPreset = (presetValue: string) => {
    const preset = shadowPresets.find(p => p.value === presetValue);
    for (const size of ['sm', 'md', 'lg'] as const) setCustomVariable(mode, `--shadow-${size}`, preset && preset.value !== 'none' ? preset[size] ?? 'none' : 'none');
  };

  const handleRandomize = () => { replaceCustom({ custom: { ...custom, seed: randomSeed() }, customLight: {}, customDark: {} }); setColorDrafts({}); setSeedDraft(undefined); };
  const handleReset = () => { replaceCustom({ custom: DEFAULT_RECIPE, customLight: {}, customDark: {} }); setColorDrafts({}); setSeedDraft(undefined); setFeedback(t('resetDone')); };
  const handleExport = () => {
    try {
      const url = URL.createObjectURL(new Blob([JSON.stringify({ custom, light: customLight, dark: customDark }, null, 2)], { type: 'application/json;charset=utf-8' }));
      const link = document.createElement('a'); link.href = url; link.download = 'theme.json';
      document.body.append(link); link.click(); link.remove();
      setTimeout(() => URL.revokeObjectURL(url), 30_000);
      setFeedback(t('exported'));
    } catch { setFeedback(t('exportFailed')); }
  };
  const handleImport = () => {
    try {
      const parsed = JSON.parse(importText) as { custom?: CustomRecipe; light?: Record<string, string>; dark?: Record<string, string> };
      if (!parsed || typeof parsed !== 'object' || Array.isArray(parsed) || (!parsed.custom && !parsed.light && !parsed.dark)) throw new Error('invalid');
      // Files exported before recipes existed carry only overrides; they keep the current recipe.
      replaceCustom({ custom: parsed.custom ?? custom, customLight: parsed.light ?? {}, customDark: parsed.dark ?? {} });
      setImportText(''); setShowImport(false); setColorDrafts({}); setSeedDraft(undefined);
      setFeedback(t('imported'));
    } catch { setFeedback(t('importFailed')); }
  };

  const seedLabel = t('customPanel.colors.primary');
  const followBase = t('customPanel.followBase');
  return (
    <div className="flex min-h-0 flex-1 flex-col overflow-hidden">
      <div ref={scrollPanel} data-slot="custom-theme-scroll" className="min-h-0 flex-1 space-y-6 overflow-y-auto overscroll-contain p-5">
        <Choice label={t('customPanel.base')} value={custom.base} onChange={base => base && setCustom({ base })}
          options={CUSTOM_BASES.map(base => ({ value: base, label: t(base), swatch: PALETTE_PREVIEWS[base] }))} />

        <section className="space-y-2">
          <h3 className="text-sm font-medium">{seedLabel}</h3>
          <div role="group" aria-label={seedLabel} className="flex flex-wrap items-center gap-2">
            <Button type="button" size="sm" variant={custom.seed ? 'outline' : 'default'} aria-pressed={!custom.seed} onClick={() => { setCustom({ seed: undefined }); setSeedDraft(undefined); }}>{followBase}</Button>
            {SEED_SWATCHES.map(color => (
              <button key={color} type="button" aria-label={color} aria-pressed={custom.seed === color} onClick={() => { setCustom({ seed: color }); setSeedDraft(undefined); }}
                className="size-8 shrink-0 rounded-full border-2 border-transparent outline-none ring-offset-2 ring-offset-background transition-shadow focus-visible:ring-2 focus-visible:ring-ring aria-pressed:ring-2 aria-pressed:ring-foreground max-sm:size-10" style={{ background: color }} />
            ))}
          </div>
          <div className="flex items-center gap-2">
            <Input type="text" aria-label={seedLabel} value={seedDraft ?? custom.seed ?? ''} placeholder={followBase} className="h-9 w-32 text-sm"
              onChange={e => { const value = e.target.value.trim(); setSeedDraft(value); if (/^#[0-9a-f]{6}$/i.test(value)) setCustom({ seed: value }); else if (!value) setCustom({ seed: undefined }); }}
              onBlur={() => setSeedDraft(undefined)} />
            <input type="color" aria-label={t('customPanel.pickColor')} value={custom.seed ?? '#6366f1'} onChange={e => { setCustom({ seed: e.target.value }); setSeedDraft(undefined); }} className="size-9 cursor-pointer rounded-md border-0 bg-transparent p-0" />
          </div>
        </section>

        <Choice label={t('customPanel.radius')} value={custom.radius} onChange={radius => setCustom({ radius })}
          options={[{ value: undefined, label: followBase }, ...CUSTOM_RADII.map(radius => ({ value: radius, label: t(`customPanel.radii.${radius}`) }))]} />
        <Choice label={t('customPanel.fontFamily')} value={custom.font} onChange={font => setCustom({ font })}
          options={[{ value: undefined, label: followBase }, ...CUSTOM_FONTS.map(font => ({ value: font, label: t(`customPanel.fonts.${font}`) }))]} />

        <section className="space-y-2">
          <div className="flex flex-wrap items-center justify-between gap-2">
            <h3 className="text-sm font-medium">{t('customPanel.preview')}</h3>
            <div role="group" aria-label={t('appearance')} className="flex gap-1">
              {(['light', 'dark'] as const).map(value => <Button key={value} type="button" size="sm" variant={theme.resolved === value ? 'secondary' : 'ghost'} aria-pressed={theme.resolved === value} onClick={() => theme.set({ mode: value })}>{t(`mode.${value}`)}</Button>)}
            </div>
          </div>
          <div data-slot="custom-theme-preview" className="grid gap-3 rounded-[var(--radius)] border bg-background p-3 text-foreground sm:grid-cols-[9rem_minmax(0,1fr)]">
            <div className="flex gap-1 rounded-[var(--radius)] bg-sidebar p-2 text-sm text-sidebar-foreground sm:flex-col">
              <span className="rounded-[var(--button-radius)] bg-sidebar-primary px-3 py-1.5 font-medium text-sidebar-primary-foreground">{t('customPanel.sample.nav')}</span>
              <span className="px-3 py-1.5">{t('customPanel.sample.navOther')}</span>
            </div>
            <div className="min-w-0 space-y-3">
              <Tabs defaultValue="a"><TabsList><TabsTrigger value="a">{t('customPanel.sample.tab1')}</TabsTrigger><TabsTrigger value="b">{t('customPanel.sample.tab2')}</TabsTrigger></TabsList></Tabs>
              <div data-slot="card" className="space-y-3 rounded-xl border bg-card p-4 text-card-foreground shadow-sm">
                <div>
                  <p className="text-sm font-semibold">{t('customPanel.sample.title')}</p>
                  <p className="text-sm text-muted-foreground">{t('customPanel.sample.body')}</p>
                </div>
                <Input aria-label={t('customPanel.sample.input')} placeholder={t('customPanel.sample.input')} />
                <div className="flex flex-wrap items-center gap-4 text-sm">
                  <label className="flex items-center gap-2"><Switch defaultChecked aria-label={t('customPanel.sample.switch')} />{t('customPanel.sample.switch')}</label>
                  <label className="flex items-center gap-2"><Checkbox defaultChecked />{t('customPanel.sample.checkbox')}</label>
                </div>
                <div className="flex flex-wrap justify-end gap-2">
                  <Button type="button" variant="outline" size="sm">{t('customPanel.sample.cancel')}</Button>
                  <Button type="button" size="sm">{t('customPanel.sample.save')}</Button>
                </div>
              </div>
            </div>
          </div>
        </section>

        <details className="group rounded-[var(--radius)] border">
          <summary className="cursor-pointer list-none px-4 py-3 text-sm font-medium marker:hidden">{t('customPanel.advanced')}</summary>
          <div className="space-y-4 border-t p-4">
            <p className="text-sm text-muted-foreground">{t('customPanel.advancedHint')}</p>
            <Tabs value={mode} onValueChange={v => setMode(v as 'light' | 'dark')} className="gap-4">
              <TabsList data-slot="custom-theme-tabs" className="grid w-full grid-cols-2">
                <TabsTrigger value="light">{t('mode.light')}</TabsTrigger>
                <TabsTrigger value="dark">{t('mode.dark')}</TabsTrigger>
              </TabsList>
              {(['light', 'dark'] as const).map(m => (
                <TabsContent key={m} value={m} className="space-y-4">
                  <div className="grid gap-3 sm:grid-cols-2">
                    {colorKeys.map(({ key, labelKey }) => {
                      const label = t(`customPanel.colors.${labelKey}`);
                      return (
                        <div key={key} className="flex flex-wrap items-center justify-between gap-2">
                          <span className="text-sm">{label}</span>
                          <div className="flex items-center gap-2">
                            <Input type="text" aria-label={`${label} (${t(`mode.${m}`)})`} value={colorDrafts[draftKey(m, key)] ?? (m === 'light' ? customLight : customDark)[key] ?? ''}
                              onChange={e => setColor(m, key, e.target.value)} onBlur={() => clearDraft(m, key)} className="h-8 w-28 text-xs" placeholder={t('customPanel.auto')} />
                            <input type="color" aria-label={`${label} (${t(`mode.${m}`)}) ${t('customPanel.pickColor')}`} value={swatchHex(m, key)} onChange={e => setColor(m, key, e.target.value)} className="size-8 cursor-pointer rounded border-0 p-0" />
                          </div>
                        </div>
                      );
                    })}
                  </div>
                  <div className="flex flex-wrap items-center justify-between gap-2">
                    <label className="text-sm" htmlFor={`border-width-${m}`}>{t('customPanel.borderWidth')} ({parseInt(overrides['--border-width'] ?? '1', 10)}px)</label>
                    <input id={`border-width-${m}`} type="range" min="0" max="4" step="1" value={parseInt(overrides['--border-width'] ?? '1', 10)} onChange={e => setCustomVariable(mode, '--border-width', `${e.target.value}px`)} className="w-32" />
                  </div>
                  <div className="flex flex-wrap items-center justify-between gap-2">
                    <label className="text-sm" htmlFor={`shadow-${m}`}>{t('customPanel.shadowPreset')}</label>
                    <select id={`shadow-${m}`} onChange={e => applyShadowPreset(e.target.value)} defaultValue="" className="h-8 max-w-full rounded-md border bg-background px-2 text-sm">
                      <option value="" disabled>{t('customPanel.choosePreset')}</option>
                      {shadowPresets.map(p => <option key={p.value} value={p.value}>{t(`customPanel.shadows.${p.labelKey}`)}</option>)}
                    </select>
                  </div>
                </TabsContent>
              ))}
            </Tabs>
          </div>
        </details>

        {showImport && <textarea ref={importInput} aria-label={t('customPanel.importPlaceholder')} value={importText} onChange={e => setImportText(e.target.value)}
          placeholder={t('customPanel.importPlaceholder')} className="min-h-[120px] w-full rounded-md border bg-transparent p-2 text-sm" />}
      </div>

      <footer data-slot="custom-theme-footer" className="shrink-0 space-y-2 border-t bg-inherit p-4">
        <div className="flex flex-wrap items-center gap-2">
          <Button variant="outline" size="sm" onClick={handleRandomize}><Shuffle className="mr-1 size-3.5" />{t('customPanel.randomize')}</Button>
          <Button variant="outline" size="sm" onClick={handleReset}><RotateCcw className="mr-1 size-3.5" />{t('customPanel.reset')}</Button>
          <Button variant="outline" size="sm" onClick={handleExport}><Download className="mr-1 size-3.5" />{t('customPanel.export')}</Button>
          <Button variant="outline" size="sm" onClick={() => setShowImport(v => !v)}><Upload className="mr-1 size-3.5" />{t('customPanel.import')}</Button>
          {showImport && <Button size="sm" onClick={handleImport}>{t('customPanel.applyImport')}</Button>}
        </div>
        {feedback && <p role="status" className="text-sm text-muted-foreground">{feedback}</p>}
      </footer>
    </div>
  );
}
