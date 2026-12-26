/**
 * OS-locale & local-timezone timestamp formatting utility (v1.1.0).
 * Reads the user's OS locale and timezone automatically via `Intl.DateTimeFormat`,
 * with a persisted `Local / UTC` toggle shared across Refresh History, Drift Snapshots,
 * Query History, and All Queries Live Trace.
 */

export type TimeDisplayMode = "local" | "utc";

const STORAGE_KEY = "streamline.timeDisplayMode";

export function getStoredTimeDisplayMode(): TimeDisplayMode {
  try {
    const raw = localStorage.getItem(STORAGE_KEY);
    if (raw === "utc" || raw === "local") return raw;
  } catch {
    // ignore storage errors
  }
  return "local";
}

export function setStoredTimeDisplayMode(mode: TimeDisplayMode): void {
  try {
    localStorage.setItem(STORAGE_KEY, mode);
  } catch {
    // ignore storage errors
  }
}

// L03: Cache Intl.DateTimeFormat instances, resolved IANA zone, and today's short TZ abbreviation
// at module scope (with lightweight 60s refresh) so formatting large tables avoids per-row Intl overhead.
let cachedTzPartsFmt: Intl.DateTimeFormat | null = null;
let cachedShortMediumFmt: Intl.DateTimeFormat | null = null;
let cachedTzMetaAt = 0;
let cachedTzIana = "Local";
let cachedTzShort = "Local";

function refreshTzMetaIfNeeded(): void {
  const now = Date.now();
  if (cachedTzMetaAt > 0 && now - cachedTzMetaAt < 60_000) return;
  cachedTzMetaAt = now;
  try {
    cachedTzIana = Intl.DateTimeFormat().resolvedOptions().timeZone || "Local";
  } catch {
    cachedTzIana = "Local";
  }
  try {
    const fmt = getTzPartsFormatter();
    const parts = fmt ? fmt.formatToParts(new Date(now)) : [];
    const tz = parts.find((p) => p.type === "timeZoneName")?.value?.trim();
    cachedTzShort = tz || cachedTzIana || "Local";
  } catch {
    cachedTzShort = cachedTzIana || "Local";
  }
}

export function resetTimeZoneCache(): void {
  cachedTzMetaAt = 0;
  cachedTzPartsFmt = null;
  cachedShortMediumFmt = null;
}

function getTzPartsFormatter(): Intl.DateTimeFormat | null {
  if (cachedTzPartsFmt) return cachedTzPartsFmt;
  try {
    cachedTzPartsFmt = new Intl.DateTimeFormat(undefined, { timeZoneName: "short" });
    return cachedTzPartsFmt;
  } catch {
    return null;
  }
}

function getShortMediumFormatter(): Intl.DateTimeFormat | null {
  if (cachedShortMediumFmt) return cachedShortMediumFmt;
  try {
    cachedShortMediumFmt = new Intl.DateTimeFormat(undefined, {
      dateStyle: "short",
      timeStyle: "medium",
    });
    return cachedShortMediumFmt;
  } catch {
    return null;
  }
}

export function getLocalTimeZoneShort(): string {
  refreshTzMetaIfNeeded();
  return cachedTzShort;
}

export function getLocalTimeZoneIana(): string {
  refreshTzMetaIfNeeded();
  return cachedTzIana;
}

/**
 * Parse an ISO-8601 UTC string (treating naive ISO strings without a TZ suffix as UTC,
 * as returned by Power BI / XMLA / Fabric APIs), numeric epoch, or pure-digit epoch string into a `Date`.
 * M19: Explicitly checks `raw === null || raw === undefined || raw === ""` so `0` / `"0"` (1970)
 * and 9-digit epochs like `"946684800"` (2000-01-01) parse identically across Desktop & VS Code!
 */
export function parseUtcTimestamp(
  raw: string | number | null | undefined,
  epochUnit?: "s" | "ms"
): Date | null {
  if (raw === null || raw === undefined || raw === "") return null;
  if (typeof raw === "number") {
    if (!Number.isFinite(raw)) return null;
    const ms =
      epochUnit === "ms"
        ? raw
        : epochUnit === "s"
        ? raw * 1000
        : Math.abs(raw) < 1e11
        ? raw * 1000
        : raw;
    const d = new Date(ms);
    return Number.isNaN(d.getTime()) ? null : d;
  }
  const trimmed = String(raw).trim();
  if (!trimmed) return null;
  // Handle pure numeric epoch strings (including "0", 9-digit seconds like "946684800", 10-digit seconds, 12-13 digit ms)
  if (/^-?\d{1,13}$/.test(trimmed)) {
    const num = Number(trimmed);
    if (Number.isFinite(num)) {
      const ms =
        epochUnit === "ms"
          ? num
          : epochUnit === "s"
          ? num * 1000
          : Math.abs(num) < 1e11
          ? num * 1000
          : num;
      const d = new Date(ms);
      return Number.isNaN(d.getTime()) ? null : d;
    }
  }
  // Normalize trailing " UTC" into "Z" and space separator into "T"
  let normalized = trimmed.replace(/\s+UTC$/i, "Z");
  normalized = normalized.replace(/^(\d{4}-\d{2}-\d{2})\s+(\d{2}:\d{2}(?::\d{2}(?:\.\d+)?)?)/, "$1T$2");
  if (
    /^\d{4}-\d{2}-\d{2}T\d{2}:\d{2}/.test(normalized) &&
    !/(?:[zZ]|[+-]\d{2}(?::?\d{2})?)$/.test(normalized)
  ) {
    normalized += "Z";
  }
  const d = new Date(normalized);
  return Number.isNaN(d.getTime()) ? null : d;
}

export interface FormattedTimestamp {
  display: string;
  tooltip: string;
  isValid: boolean;
}

export function formatTimestamp(
  raw: string | number | null | undefined,
  mode: TimeDisplayMode
): FormattedTimestamp {
  if (raw == null || raw === "") {
    return { display: "—", tooltip: "", isValid: false };
  }
  const date = parseUtcTimestamp(raw);
  if (!date) {
    const s = String(raw);
    return { display: s, tooltip: s, isValid: false };
  }
  const utcIso = date.toISOString();
  const utcPretty = `${utcIso.slice(0, 19).replace("T", " ")} UTC`;
  let localPretty: string;
  let rowTzShort = "";
  try {
    const dtFmt = getShortMediumFormatter();
    localPretty = dtFmt ? dtFmt.format(date) : date.toLocaleString();
    const tzFmt = getTzPartsFormatter();
    const parts = tzFmt ? tzFmt.formatToParts(date) : [];
    rowTzShort = parts.find((p) => p.type === "timeZoneName")?.value?.trim() || "";
  } catch {
    localPretty = date.toLocaleString();
  }
  const tzName = getLocalTimeZoneIana();
  const tzLabel = rowTzShort ? `${rowTzShort} · ${tzName}` : tzName;
  // If row's DST abbreviation differs from today's header abbreviation, surface it inline too
  const todayTz = getLocalTimeZoneShort();
  const displayLocal = rowTzShort && todayTz && rowTzShort !== todayTz ? `${localPretty} ${rowTzShort}` : localPretty;
  if (mode === "utc") {
    return {
      display: utcPretty,
      tooltip: `UTC: ${utcIso}\nLocal (${tzLabel}): ${localPretty}`,
      isValid: true,
    };
  }
  return {
    display: displayLocal,
    tooltip: `Local (${tzLabel}): ${localPretty}\nUTC: ${utcIso}`,
    isValid: true,
  };
}
