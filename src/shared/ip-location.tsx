import { commonText as t } from "./i18n/i18n";
import { currentLocale } from "./i18n/locale";

/** Where an address is, as the server's offline databases know it. */
export type IpLocation = { country: string; region: string; city: string };

function countryName(code: string, locale: string): string {
  try { return new Intl.DisplayNames([locale], { type: "region" }).of(code) ?? code; } catch { return code; }
}

/** "Malaysia · Penang · George Town" in the reader's language, or "" when unknown. */
export function locationText(place: IpLocation | null | undefined): string {
  if (!place?.country) return "";
  const country = countryName(place.country, currentLocale());
  // City states repeat one name at every level; the databases use its English one.
  const said = [country, countryName(place.country, "en")];
  const parts = [place.region, place.city].filter((part, index, all) => part && !said.includes(part) && all.indexOf(part) === index);
  return [country, ...parts].join(" · ");
}

const sources: Record<string, [string, string]> = {
  geolite2: ["GeoLite2 (MaxMind)", "https://www.maxmind.com"],
  dbip: ["IP Geolocation by DB-IP", "https://db-ip.com"],
  ip2location: ["IP2Location LITE", "https://lite.ip2location.com"],
  ip2region: ["ip2region", "https://github.com/lionsoul2014/ip2region"],
};
/** The credit the databases' licences ask for wherever their data is shown. */
export function LocationAttribution({ names }: { names: string[] | undefined }) {
  const used = (names ?? []).flatMap(name => sources[name] ? [sources[name]] : []);
  if (!used.length) return null;
  return <p className="flex flex-wrap gap-x-2 text-xs text-muted-foreground">
    <span>{t("security:locationSources")}</span>
    {used.map(([label, url]) => <a key={url} href={url} target="_blank" rel="noreferrer" className="underline-offset-4 hover:underline">{label}</a>)}
  </p>;
}
