import { useCallback, useEffect, useMemo, useRef, useState } from "react";
import { Shuffle } from "lucide-react";
import { cn } from "cn";
import { randomUUID } from "../uuid";
import { createAvatar } from "@dicebear/core";
import * as micah from "@dicebear/micah";
import * as adventurer from "@dicebear/adventurer";
import * as notionists from "@dicebear/notionists";
import * as lorelei from "@dicebear/lorelei";
import * as pixelArt from "@dicebear/pixel-art";
import { commonText as text, useCommonTranslation } from "../i18n/i18n";
import { Button } from "./button";
import { AutoField } from "../forms/auto-form";
import type { AvatarValue } from "../api/api";
export type { AvatarValue } from "../api/api";
const t = (key: string) => text(`identity:${key}`);
const avatarStyles = ["portrait", "adventurer", "notionists", "lorelei", "pixel-art", "pixel", "initials", "emoji"] as const;
const illustrations: readonly string[] = ["portrait", "adventurer", "notionists", "lorelei", "pixel-art"];
/**
 * Seeds generated since the 2026-12 avatar rework start with `2.` and use the
 * wider palettes and robot parts below. Older seeds keep their original
 * options, so a saved avatar never redraws itself.
 */
export const SEED_VERSION = "2.";
const isV2 = (seed?: string) => !!seed?.startsWith(SEED_VERSION);
/** Facing, head tilt and face width for new illustrated seeds: the artwork packs draw every face front-on at one width. */
export function avatarPose(key: string) {
  const hash = avatarHash(`${key}:pose`);
  return { flip: hash % 2, tilt: [-10, -6, -3, 0, 3, 6, 10][(hash >>> 1) % 7]!, width: [0.9, 0.95, 1, 1.05, 1.1][(hash >>> 4) % 5]! };
}
// Natural skin and hair, so faces are told apart by more than candy-coloured hair.
const micahSkin = ["ffdbb4", "edb98a", "d08b5b", "ae5d29", "8d5524", "614335"];
const micahHairColor = ["2c1b18", "4a312c", "724133", "a55728", "b58143", "d6b370", "c93305", "e8e1e1", "000000"];
// Bald "mrClean" only in the masculine preset; otherwise a third of faces were bald.
const micahHair = { neutral: ["fonze", "mrT", "dougFunny", "dannyPhantom", "full", "turban", "pixie"], male: ["fonze", "mrT", "dougFunny", "mrClean", "dannyPhantom", "turban"], female: ["full", "pixie", "dannyPhantom", "dougFunny", "fonze", "turban"] } as const;
/** Bundled, deterministic artwork; never sends identity or seeds to a remote avatar service. */
function illustration(style: AvatarValue["style"], seed: string, gender?: AvatarValue["gender"], v2 = false) {
  const options = { seed, size: 128 };
  // Appearance presets, not inferred identity. Keep unannotated historical avatars unchanged:
  // these pools pick from the seed, so changing them would redraw saved avatars.
  const hairKind = gender === "male" ? "short" : "long";
  const variantHair = (numbers: number[]) => numbers.map(number => `variant${String(number).padStart(2, "0")}`);
  const namedHair = (count: number) => Array.from({ length: count }, (_, index) => `${hairKind}${String(index + 1).padStart(2, "0")}`);
  switch (style) {
    case "adventurer": return createAvatar(adventurer, { ...options, ...(gender && gender !== "neutral" ? { hair: namedHair(gender === "male" ? 19 : 26) as NonNullable<adventurer.Options["hair"]> } : {}) });
    case "notionists": return createAvatar(notionists, { ...options, ...(gender ? { beardProbability: gender === "male" ? 25 : 0 } : {}), ...(gender && gender !== "neutral" ? { hair: variantHair(gender === "male" ? [3, 5, 7, 9, 12, 18, 21, 22, 27, 31, 38, 40, 44, 49, 50, 53, 55, 60] : [1, 2, 8, 10, 11, 16, 17, 23, 28, 30, 36, 39, 41, 45, 46, 47, 57, 58, 61, 62, 63]) as NonNullable<notionists.Options["hair"]> } : {}) });
    case "lorelei": return createAvatar(lorelei, { ...options, ...(gender ? { beardProbability: gender === "male" ? 25 : 0 } : {}), ...(gender && gender !== "neutral" ? { hair: variantHair(gender === "male" ? [1, 2, 3, 4, 5, 6, 7, 8, 9, 12, 22, 25, 27, 28, 36, 39, 44, 47] : [10, 13, 14, 15, 16, 18, 19, 21, 23, 24, 29, 30, 32, 35, 37, 40, 41, 42, 45, 48]) as NonNullable<lorelei.Options["hair"]> } : {}) });
    case "pixel-art": return createAvatar(pixelArt, { ...options, ...(gender ? { beardProbability: gender === "male" ? 25 : 0 } : {}), ...(gender && gender !== "neutral" ? { hair: namedHair(gender === "male" ? 24 : 21) as NonNullable<pixelArt.Options["hair"]> } : {}) });
    default: if (v2) return createAvatar(micah, { ...options, baseColor: micahSkin, hairColor: micahHairColor, eyebrowsColor: ["2c1b18"], facialHairColor: micahHairColor,
      glassesProbability: 20, earringsProbability: gender === "female" ? 60 : gender === "male" ? 5 : 25, facialHairProbability: gender === "male" ? 45 : gender === "female" ? 0 : 10,
      hair: [...micahHair[gender ?? "neutral"]] as NonNullable<micah.Options["hair"]> });
    return createAvatar(micah, { ...options, ...(gender ? { facialHairProbability: gender === "male" ? 25 : 0 } : {}), ...(gender && gender !== "neutral" ? { hair: (gender === "male" ? ["fonze", "mrT", "dougFunny", "mrClean", "dannyPhantom"] : ["full", "pixie"]) as NonNullable<micah.Options["hair"]> } : {}) });
  }
}
export function illustrationSource(style: AvatarValue["style"], seed: string, gender?: AvatarValue["gender"], v2 = false) {
  return illustration(style, seed, gender, v2).toDataUri();
}

/**
 * What a viewer notices first, weighted: hair, colours and the background tint
 * count double. Two looks are "different" only when these add up, so a batch
 * never offers the same face with another haircut.
 */
const salient: Record<string, Record<string, number>> = {
  portrait: { hair: 2, flip: 1, tilt: 1, width: 1, hairColor: 2, baseColor: 2, hue: 1, eyes: 1, mouth: 1, eyebrows: 1, glasses: 1, facialHair: 1, earrings: 1, shirt: 1, shirtColor: 1 },
  adventurer: { hair: 2, flip: 1, tilt: 1, width: 1, hairColor: 2, skinColor: 2, hue: 1, eyes: 1, mouth: 1, eyebrows: 1, glasses: 1, features: 1, earrings: 1 },
  notionists: { hair: 2, flip: 1, tilt: 1, width: 1, hue: 2, body: 1, lips: 1, beard: 2, nose: 1, eyes: 1, glasses: 2, brows: 1, gesture: 1 },
  lorelei: { hair: 2, flip: 1, tilt: 1, width: 1, hue: 2, head: 1, eyes: 1, eyebrows: 1, mouth: 1, nose: 1, glasses: 2, beard: 2, earrings: 1, freckles: 1 },
  "pixel-art": { hair: 2, flip: 1, tilt: 1, width: 1, hairColor: 2, skinColor: 2, hue: 1, clothing: 1, clothingColor: 1, eyes: 1, mouth: 1, glasses: 1, beard: 1, hat: 2, accessories: 1 },
  pixel: { head: 2, face: 2, hue: 2 },
  robot: { head: 2, eyes: 2, mouth: 1, antenna: 1, hue: 2 },
};
export type AvatarLook = Record<string, string | number>;
const robotParts = (hash: number) => ({ head: (hash >>> 4) % 3, face: (hash >>> 9) % 4 });
const robotV2Parts = (key: string) => { const hash = avatarHash(`${key}:parts`); return { head: hash % 5, eyes: (hash >>> 5) % 6, mouth: (hash >>> 11) % 4, antenna: (hash >>> 15) % 4 }; };
/** Head outline, ears, top edge and bottom edge on a 64-unit grid. */
const robotHeads = [
  { d: "M12 20h40v30H12zM6 28h6v14H6zm46 0h6v14h-6z", top: 20, bottom: 50 },
  { d: "M14 18h36v2h2v28h-2v2H14v-2h-2V20h2zM8 30h4v10H8zm44 0h4v10h-4z", top: 18, bottom: 50 },
  { d: "M8 24h48v24H8zM4 32h4v8H4zm52 0h4v8h-4z", top: 24, bottom: 48 },
  { d: "M16 14h32v38H16zM10 26h6v12h-6zm38 0h6v12h-6z", top: 14, bottom: 52 },
  { d: "M12 22h40v4h2v20h-2v4H12v-4h-2V26h2zM6 32h4v6H6zm48 0h4v6h-4z", top: 22, bottom: 50 },
];
const robotEyes = ["M22 31h6v6h-6zm14 0h6v6h-6z", "M21 33h8v3h-8zm14 0h8v3h-8z", "M24 31h16v5H24z", "M24 32h3v3h-3zm13 0h3v3h-3z", "M21 31h4v2h4v4h-8zm22 0h-4v2h-4v4h8z", "M20 30h9v8h-9zm15 0h9v8h-9z"];
const robotMouths = ["M26 40h12v3H26z", "M24 39h3v3h10v-3h3v5H24z", "M25 40h2v3h-2zm4 0h2v3h-2zm4 0h2v3h-2zm4 0h2v3h-2z", "M29 39h6v5h-6z"];
const robotAntenna = (kind: number, top: number) => [`M30 ${top - 10}h4v10h-4zM28 ${top - 14}h8v4h-8z`, `M22 ${top - 8}h3v8h-3zM39 ${top - 8}h3v8h-3z`, `M30 ${top - 8}h4v8h-4zM34 ${top - 10}h8v4h-8z`, ""][kind]!;
/** The visible traits of one avatar, for telling looks apart. */
export function avatarLook(kind: "user" | "agent" | "workspace", id: string, value: AvatarValue): AvatarLook {
  const key = `${kind}:${id}:${value.seed ?? ""}`;
  const hash = avatarHash(key);
  const hue = Math.floor((hash % 360) / 30);
  if (value.style === "pixel") return isV2(value.seed) ? { ...robotV2Parts(key), hue } : { ...robotParts(hash), hue };
  if (!illustrations.includes(value.style)) return { hue };
  const extra = illustration(value.style, key, value.gender, isV2(value.seed)).toJson().extra as Record<string, unknown>;
  const traits = salient[value.style]!;
  const pose = isV2(value.seed) ? avatarPose(key) : { flip: 0, tilt: 0, width: 1 };
  return { hue, ...Object.fromEntries(Object.keys(traits).filter(trait => trait !== "hue").map(trait => [trait, String(extra[trait] ?? "")])), ...pose };
}
const traitsOf = (style: AvatarValue["style"], seed?: string) => salient[style === "pixel" && isV2(seed) ? "robot" : style] ?? { hue: 1 };
export function lookDistance(style: AvatarValue["style"], a: AvatarLook, b: AvatarLook) {
  const traits = salient[style === "pixel" && "eyes" in a ? "robot" : style] ?? { hue: 1 };
  return Object.entries(traits).reduce((sum, [trait, weight]) => sum + (a[trait] === b[trait] ? 0 : weight), 0);
}
/**
 * Fresh seeds whose looks differ clearly from each other and from `avoid`
 * (recently shown). Endless: when a style runs short of distinct looks the
 * bar drops step by step instead of repeating or giving up.
 */
export function distinctSeeds({ kind, id, style, gender, count, avoid = [], seed = () => SEED_VERSION + randomUUID() }: {
  kind: "user" | "agent" | "workspace"; id: string; style: AvatarValue["style"]; gender: AvatarValue["gender"];
  count: number; avoid?: AvatarLook[]; seed?: () => string;
}) {
  const total = Object.values(traitsOf(style, SEED_VERSION)).reduce((sum, weight) => sum + weight, 0);
  const picked: { seed: string; look: AvatarLook }[] = [];
  let bar = Math.max(1, Math.ceil(total * 0.4));
  for (let tries = 0; picked.length < count; tries++) {
    if (tries > 0 && tries % 60 === 0 && bar > 1) bar--;
    const next = seed();
    const look = avatarLook(kind, id, { style, seed: next, gender });
    const seen = [...avoid, ...picked.map(item => item.look)];
    // Only compare like with like: an older robot look has other traits.
    if (bar > 1 && seen.some(other => Object.keys(other).length === Object.keys(look).length && lookDistance(style, look, other) < bar)) continue;
    picked.push({ seed: next, look });
  }
  return picked;
}
export const generatedStyle = (style: AvatarValue["style"]) => style === "pixel" || illustrations.includes(style);
export function avatarHash(value: string) {
  let hash = 2166136261;
  for (const character of value) hash = Math.imul(hash ^ character.codePointAt(0)!, 16777619);
  return hash >>> 0;
}
export function IdentityAvatar({ id, name, kind, value, className = "size-10" }: {
  id: string; name: string; kind: "user" | "agent" | "workspace"; value?: AvatarValue | null | undefined; className?: string;
}) {
  const [failed, setFailed] = useState("");
  const hash = avatarHash(`${kind}:${id}:${value?.seed ?? ""}`);
  const hue = hash % 360;
  const style = value?.style ?? (kind === "agent" ? "pixel" : kind === "workspace" ? "initials" : "portrait");
  const illustration = useMemo(() => ["pixel", "initials", "emoji"].includes(style) || style === "image" && value?.image && failed !== value.image
    ? "" : illustrationSource(style, `${kind}:${id}:${value?.seed ?? ""}`, value ? value.gender : "neutral", isV2(value?.seed)), [style, kind, id, value?.seed, value?.gender, value?.image, failed]);
  const color = `hsl(${hue} 55% 42%)`;
  const background = `hsl(${hue} 55% 90%)`;
  const variedRobot = value?.gender !== undefined;
  const robot = robotParts(hash);
  const robotV2 = isV2(value?.seed) ? robotV2Parts(`${kind}:${id}:${value?.seed ?? ""}`) : null;
  const pose = isV2(value?.seed) && illustration ? avatarPose(`${kind}:${id}:${value?.seed ?? ""}`) : null;
  return <span aria-hidden="true" className={`inline-flex shrink-0 items-center justify-center overflow-hidden rounded-full ${className}`} style={{ backgroundColor: background, color }}>
    {style === "image" && value?.image && failed !== value.image ? <img alt="" src={value.image} className="size-full object-cover" onError={() => setFailed(value.image!)} />
      : style === "emoji" ? <span className="text-[1.35em] leading-none">{value?.emoji || "🙂"}</span>
      : style === "initials" ? <span className="font-semibold">{Array.from(name.trim()).slice(0, 2).join("").toLocaleUpperCase()}</span>
      : (style === "pixel" || kind === "agent" && style === "image") && robotV2 ? <svg viewBox="0 0 64 64" className="size-full" shapeRendering="crispEdges">
        <path d={`${robotHeads[robotV2.head]!.d}M24 ${robotHeads[robotV2.head]!.bottom}h16v6H24z${robotAntenna(robotV2.antenna, robotHeads[robotV2.head]!.top)}`} fill={color} />
        <path d="M18 28h28v16H18z" fill={background} />
        <path d={`${robotEyes[robotV2.eyes]}${robotMouths[robotV2.mouth]}`} fill={color} />
      </svg>
      : style === "pixel" || kind === "agent" && style === "image" ? <svg viewBox="0 0 64 64" className="size-full" shapeRendering="crispEdges">
        <path d={variedRobot ? ["M28 6h8v12h-8zM10 22h44v28H10zM4 30h6v12H4zm50 0h6v12h-6zM20 50h24v6H20z", "M24 8h4v12h-4zM36 8h4v12h-4zM12 20h40v32H12zM6 28h6v16H6zm46 0h6v16h-6zM24 52h16v6H24z", "M30 8h4v6h10v4H30zM8 24h48v24H8zM4 32h4v8H4zm52 0h4v8h-4zM16 48h8v8h-8zm24 0h8v8h-8z"][robot.head] : "M28 8h8v8h-8zM12 22h40v28H12zM6 30h6v12H6zm46 0h6v12h-6zM20 50h24v6H20z"} fill={color} />
        <path d="M18 28h28v16H18z" fill={background} />
        <path d={variedRobot ? ["M21 31h6v6h-6zm16 0h6v6h-6zM26 41h12v3H26z", "M20 32h9v3h-9zm15 0h9v3h-9zM28 39h8v6h-8z", "M21 30h3v3h3v3h-6zm16 0h3v3h3v3h-6zM25 40h4v3h6v-3h4v6H25z", "M20 31h8v6h-8zm16 0h8v6h-8zM24 40h16v2H24zm5 2h6v3h-6z"][robot.face] : hash % 2 ? "M22 31h6v6h-6zm14 0h6v6h-6zM26 40h12v3H26z" : "M21 33h8v3h-8zm14 0h8v3h-8zM29 39h6v4h-6z"} fill={color} />
      </svg> : <img alt="" src={illustration} className="size-full object-cover" style={pose ? { transform: `rotate(${pose.tilt}deg) scale(${pose.flip ? -pose.width : pose.width}, 1)` } : undefined} />}
  </span>;
}

const CANDIDATES = 8;
const emojis = ["🙂", "😊", "😎", "🤓", "🧑‍💻", "👩‍🚀", "🦊", "🐼", "🐱", "🐶", "🦁", "🦉", "🤖", "👾", "🚀", "💡", "✨", "🌻", "🌊", "🌙", "🎯", "🎨", "🧠", "⚡"];
export function AvatarEditor({ id, name, kind, value, onChange, readOnly = false, onBusyChange }: {
  id: string; name: string; kind: "user" | "agent" | "workspace"; value?: AvatarValue | null | undefined; onChange: (value: AvatarValue) => void; readOnly?: boolean;
  onBusyChange?: ((busy: boolean) => void) | undefined;
}) {
  useCommonTranslation();
  const input = useRef<HTMLInputElement>(null);
  const [error, setError] = useState("");
  const [uploading, setUploading] = useState(false);
  useEffect(() => { onBusyChange?.(uploading); }, [uploading, onBusyChange]);
  const style = value?.style ?? (kind === "agent" ? "pixel" : kind === "workspace" ? "initials" : "portrait");
  const gender = value?.gender ?? "neutral";
  // Every look shown in this session, so a new batch never brings one back.
  const shown = useRef<AvatarLook[]>([]);
  const [batch, setBatch] = useState<{ key: string; seeds: string[] }>({ key: "", seeds: [] });
  const batchKey = `${style}:${gender}`;
  const shuffle = useCallback(() => {
    if (readOnly || !generatedStyle(style)) return;
    const current = value?.seed !== undefined ? [avatarLook(kind, id, { style, seed: value.seed, gender })] : [];
    const picked = distinctSeeds({ kind, id, style, gender, count: CANDIDATES, avoid: [...current, ...shown.current] });
    shown.current = [...shown.current, ...picked.map(item => item.look)].slice(-64);
    setBatch({ key: `${style}:${gender}`, seeds: picked.map(item => item.seed) });
  }, [readOnly, style, gender, kind, id, value?.seed]);
  // A new style or appearance starts a new batch; picking from one keeps it.
  useEffect(() => { if (batch.key !== batchKey) shuffle(); }, [batch.key, batchKey, shuffle]);
  async function upload(file?: File) {
    if (!file) return;
    setError(""); setUploading(true);
    let bitmap: ImageBitmap | undefined;
    try {
      if (file.size > 5 * 1024 * 1024 || !["image/png", "image/jpeg", "image/webp"].includes(file.type)) throw Error(t("imageHelp"));
      bitmap = await createImageBitmap(file);
      if (!bitmap.width || !bitmap.height || bitmap.width > 8192 || bitmap.height > 8192) throw Error(t("imageHelp"));
      const canvas = document.createElement("canvas"); canvas.width = canvas.height = 128;
      const context = canvas.getContext("2d"); if (!context) throw Error(t("imageFailed"));
      const size = Math.min(bitmap.width, bitmap.height);
      context.drawImage(bitmap, (bitmap.width - size) / 2, (bitmap.height - size) / 2, size, size, 0, 0, 128, 128);
      const image = canvas.toDataURL("image/png");
      if (image.length > 96 * 1024) throw Error(t("imageHelp"));
      onChange({ style: "image", image });
    } catch (cause) { setError(cause instanceof Error ? cause.message : t("imageFailed")); }
    finally { bitmap?.close(); setUploading(false); if (input.current) input.current.value = ""; }
  }
  return <div className="space-y-3" data-avatar-editor>
    <div className="flex flex-col items-center gap-3 sm:flex-row sm:gap-4">
      <IdentityAvatar id={id} name={name} kind={kind} value={value} className="size-20 text-2xl" />
      {!readOnly && <div className="grid w-full min-w-0 flex-1 grid-cols-2 gap-2 sm:grid-cols-4" role="group" aria-label={t("avatar")}>
        {avatarStyles.filter(style => kind !== "workspace" || ["initials", "emoji", "image"].includes(style)).map(style => <Button key={style} type="button" variant={style === (value?.style ?? (kind === "agent" ? "pixel" : kind === "workspace" ? "initials" : "portrait")) ? "secondary" : "outline"} className="h-auto min-h-24 min-w-0 flex-col gap-2 px-2 py-3 whitespace-normal text-center" aria-label={t(style)} aria-pressed={value?.style === style || !value && style === (kind === "agent" ? "pixel" : kind === "workspace" ? "initials" : "portrait")} onClick={() => onChange({ style, seed: value?.seed, gender: value?.gender ?? "neutral", ...(style === "emoji" ? { emoji: value?.emoji || emojis[kind === "agent" ? 12 : 0] } : {}) })}>
          <IdentityAvatar id={id} name={name} kind={kind} value={{ style, seed: value?.seed, gender: value?.gender ?? "neutral", ...(style === "emoji" ? { emoji: value?.emoji || emojis[kind === "agent" ? 12 : 0] } : {}) }} className="size-12 text-base" />
          <span className="max-w-full break-words text-xs">{t(style)}</span>
        </Button>)}
      </div>}
    </div>
    {!readOnly && <>
      {value?.style === "emoji" && <div className="grid grid-cols-6 gap-1 sm:grid-cols-8" role="group" aria-label={t("emoji")}>
        {emojis.map(emoji => <Button type="button" key={emoji} variant={value.emoji === emoji ? "secondary" : "ghost"} className="min-h-11 min-w-11 text-2xl" aria-label={emoji} aria-pressed={value.emoji === emoji} onClick={() => onChange({ style: "emoji", emoji })}>{emoji}</Button>)}
      </div>}
      {!readOnly && ["portrait", "adventurer", "notionists", "lorelei", "pixel-art"].includes(value?.style ?? (kind === "agent" ? "pixel" : kind === "workspace" ? "initials" : "portrait")) && <AutoField label={t("gender")} help={t("genderHelp")}><select className="h-11 w-full min-w-0 rounded-md border bg-background px-3 text-sm" value={value?.gender ?? "neutral"}
        onChange={event => onChange({ style: value?.style ?? "portrait", gender: event.target.value as AvatarValue["gender"], seed: SEED_VERSION + randomUUID() })}>
        {["neutral", "male", "female"].map(gender => <option key={gender} value={gender}>{t(gender)}</option>)}
      </select></AutoField>}
      {generatedStyle(style) && batch.key === batchKey && <div className="space-y-2" data-avatar-candidates>
        <div className="flex flex-wrap items-center justify-between gap-2">
          <p id={`${id}-avatar-pick`} className="text-sm font-medium">{t("pickOne")}</p>
          <Button type="button" variant="outline" size="sm" className="min-h-11 sm:min-h-8" data-avatar-shuffle disabled={uploading} onClick={shuffle}><Shuffle className="size-4" />{t("regenerate")}</Button>
        </div>
        <div className="grid grid-cols-4 gap-2 sm:grid-cols-8" role="group" aria-labelledby={`${id}-avatar-pick`}>
          {batch.seeds.map((seed, index) => <button key={seed} type="button" data-avatar-candidate={index} aria-label={`${t("pickOne")} ${index + 1}`} aria-pressed={value?.seed === seed}
            className={cn("flex aspect-square min-h-11 items-center justify-center rounded-lg border p-1 transition-colors hover:bg-accent", value?.seed === seed ? "border-primary ring-2 ring-primary" : "border-border")}
            onClick={() => onChange({ style, gender, seed })}>
            <IdentityAvatar id={id} name={name} kind={kind} value={{ style, gender, seed }} className="size-full" />
          </button>)}
        </div>
      </div>}
      <div className="flex flex-wrap gap-2">
        <Button type="button" variant="outline" className="min-h-11" disabled={uploading} onClick={() => input.current?.click()}>{t(uploading ? "processing" : "upload")}</Button>
        <input ref={input} className="hidden" type="file" accept="image/png,image/jpeg,image/webp" onChange={event => void upload(event.target.files?.[0])} />
      </div>
      <p className="text-xs text-muted-foreground">{t("imageHelp")}</p>
      <p className="text-xs text-muted-foreground">{t("artworkCredits")} {[["Micah Lanier / Micah", "micah"], ["Lisa Wischofsky / Adventurer", "adventurer"], ["Zoish / Notionists", "notionists"], ["Lisa Wischofsky / Lorelei", "lorelei"], ["DiceBear / Pixel Art", "pixel-art"]].map(([name, slug], index) => <span key={slug}>{index > 0 && " · "}<a className="underline underline-offset-2" href={`https://www.dicebear.com/styles/${slug}/`} target="_blank" rel="noreferrer">{name}</a></span>)}</p>
    </>}
    {error && <p role="alert" className="text-sm text-destructive">{error}</p>}
  </div>;
}
