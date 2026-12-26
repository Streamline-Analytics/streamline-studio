// AWS errors can include private URLs and account information.
export function glueIssue(error: unknown): string {
  const message = String(error);
  if (/AccessDenied|not authorized|forbidden|403/i.test(message)) return "This role can’t list Glue databases.";
  if (/SSO|expired|login|credentials|session token|security token|unauthenticated/i.test(message)) {
    return "Sign in to AWS to load Glue databases.";
  }
  return "Couldn’t load Glue databases.";
}

// Prefer the database's tier over a workspace name shared by multiple layers.
// Underscores separate words in names such as warehouse_01_silver.
export function isUpstreamSource(database: string, name = ""): boolean {
  const tokens = (s: string) => s.toLowerCase().split(/[^a-z0-9]+/).filter(Boolean);
  const layers = tokens(database);
  if (layers.some((word) => ["silver", "gold", "curated", "mart"].includes(word))) return false;
  const raw = ["bronze", "raw", "landing", "staging", "stg", "src", "source", "erp", "mirror"];
  return [...layers, ...tokens(name)].some((word) => raw.includes(word));
}

export function traceLimit(engines: string[], includesModel: boolean): number {
  return includesModel || engines.includes("fabric") || engines.includes("athena") ? 0 : 80;
}
