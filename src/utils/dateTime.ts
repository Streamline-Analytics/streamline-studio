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

// L03: Cache Intl.DateTimeFormat instances at module scope so rendering large tables is zero-allocation
let cachedTzPartsFmt: Intl.DateTimeFormat | null = null;
let cachedShortMediumFmt: Intl.DateTimeFormat | null = null;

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
  try {
    const fmt = getTzPartsFormatter();
    const parts = fmt ? fmt.formatToParts(new Date()) : [];
    const tz = parts.find((p) => p.type === "timeZoneName")?.value?.trim();
    if (tz) return tz;
    return Intl.DateTimeFormat().resolvedOptions().timeZone || "Local";
  } catch {
    return "Local";
  }
}

export function getLocalTimeZoneIana(): string {
  try {
    return Intl.DateTimeFormat().resolvedOptions().timeZone || "Local";
  } catch {
    return "Local";
  }
}

/**
 * Parse an ISO-8601 UTC string (treating naive ISO strings without a TZ suffix as UTC,
 * as returned by Power BI / XMLA / Fabric APIs), numeric epoch, or pure-digit epoch string into a `Date`.
 * M19: Uses `< 1e11` threshold so pre-2001 ms timestamps (e.g. `946684800000` for 2000-01-01) stay ms
 * while 10-digit Unix seconds (e.g. `1700000000`) convert cleanly to milliseconds.
 */
export function parseUtcTimestamp(raw: string | number | null | undefined): Date | null {
  if (raw == null || raw === "") return null;
  if (typeof raw === "number") {
    if (!Number.isFinite(raw)) return null;
    const ms = Math.abs(raw) < 1e11 ? raw * 1000 : raw;
    const d = new Date(ms);
    return Number.isNaN(d.getTime()) ? null : d;
  }
  const trimmed = String(raw).trim();
  if (!trimmed) return null;
  // Handle pure numeric epoch strings (10-digit seconds or 12-13 digit milliseconds)
  if (/^-?\d{10,13}$/.test(trimmed)) {
    const num = Number(trimmed);
    if (Number.isFinite(num)) {
      const ms = Math.abs(num) < 1e11 ? num * 1000 : num;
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
