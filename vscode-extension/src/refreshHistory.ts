// Shared by the desktop and VS Code. Only confirm() can issue a write.
// A timer, a reopened view and Reload can only read history.
export interface RefreshHistoryEntry {
  request_id: string;
  id: string;
  refresh_type: string;
  status: string;
  start_time: string;
  end_time: string;
  duration_secs: number | null;
  error_message: string;
  service_exception_json: string;
}

export interface RefreshReceipt {
  request_id: string | null;
  message: string;
}

interface Request {
  sentAt: number;
  id: string | null;
  sending: boolean;
}

export interface HistoryState {
  entries: RefreshHistoryEntry[];
  loading: boolean;
  sending: boolean;
  canTrigger: boolean;
  error: string;
  submissionError: boolean;
  notice: string;
  requestId: string | null;
  checking: boolean;
}

export const initialHistory: HistoryState = {
  entries: [], loading: true, sending: false, canTrigger: false, error: "",
  notice: "", requestId: null, checking: false, submissionError: false,
};

// Retain only submission metadata during this app session. Closing the
// panel stops reads without losing a just-accepted request on reopen.
const pending = new Map<string, Request>();
const waitForHistory = 120_000;
const followRunning = 15 * 60_000;

export function refreshKey(profile: {
  id: string; host: string; username?: string; tenant_id?: string; warehouse?: string; catalog?: string;
}, model: string): string {
  const workspace = profile.warehouse || profile.host;
  const pinned = workspace && profile.catalog;
  return JSON.stringify([
    pinned ? "" : profile.id, profile.tenant_id, profile.username, workspace, profile.catalog, pinned ? "" : model,
  ]);
}

export function isRefreshing(entry: RefreshHistoryEntry): boolean {
  return !entry.end_time && /^(unknown|in ?progress|running|queued|notstarted)$/i.test(entry.status);
}

// Read only known display fields, even when an older CLI supplies raw service JSON.
export function refreshFailure(entry: RefreshHistoryEntry) {
  if (entry.status.toLowerCase() !== "failed" && !entry.error_message) return null;
  const message = entry.error_message?.trim() || "";
  const safe = message && !/[{}=;\\@]|:\/\/|bearer\s|RedactedViaCredScan/i.test(message)
    ? message.slice(0, 240) : "";
  const driver = /^ERROR\s+\[([A-Z0-9]{5})\]\s+(.+)$/i.exec(safe);
  const summary = driver ? driver[2] + " (" + driver[1] + ")"
    : safe || "Check the failure details in Power BI.";
  const lines: string[] = [];
  if (entry.request_id) lines.push("Request ID  " + entry.request_id);
  if (driver) lines.push("Driver  " + safe);
  let gateway = false;
  try {
    const data = JSON.parse(entry.service_exception_json || "{}");
    const labels = {
      errorCode: "Power BI", code: "Code", reason: "Reason", hResult: "HRESULT",
      attemptId: "Attempt", attemptType: "Phase",
    };
    for (const [key, label] of Object.entries(labels)) {
      const value = data?.[key];
      if (typeof value !== "string" || !/^[\w.-]{1,128}$/.test(value)) continue;
      if (key === "code" && value === data.errorCode) continue;
      lines.push(label + "  " + value);
      if (value.startsWith("DM_GWPipeline_")) gateway = true;
    }
  } catch { /* A legacy error may be plain text. Do not display the raw payload. */ }
  const hint = gateway
    ? "Check the gateway logs at this start time. If another run succeeded, compare the two before changing the model."
    : "";
  return { summary, hint, details: lines.join("\n") };
}

export function refreshProgress(request: Request | undefined, entries: RefreshHistoryEntry[], now: number, openedAt = now) {
  // History is newest first. Older rows may be left in an unknown state
  // even after a later scheduled refresh has finished.
  const active = entries.length > 0 && isRefreshing(entries[0]);
  const idle = { notice: "", locked: active, delay: 0, finished: false };
  if (!request) {
    if (!active) return idle;
    const checking = now - openedAt < followRunning;
    return { ...idle, delay: checking ? 15_000 : 0, notice: checking
      ? "A refresh is already in progress." : "A refresh was running at the last check. Reload to check again." };
  }
  if (request.sending) return { ...idle, locked: true, notice: "Sending refresh request…", delay: 2_000 };
  const age = now - request.sentAt;
  const id = request.id?.toLowerCase();
  const match = id ? entries.find(r => r.request_id.toLowerCase() === id) : undefined;
  if (match && !isRefreshing(match)) {
    const notice = match.status === "Completed" ? "Your refresh completed."
      : match.status === "Failed" ? "Your refresh failed. " + refreshFailure(match)?.summary
      : "Power BI reported the status “" + match.status + "” for your refresh.";
    return { ...idle, finished: true, notice };
  }
  const expired = age >= (match ? followRunning : waitForHistory);
  let notice = match
    ? "Your refresh is in progress."
    : "Power BI accepted the request. Waiting for it to appear in history.";
  if (!request.id) notice = "Power BI accepted the request without a tracking ID. Check the latest API refresh in history.";
  if (expired) {
    notice = match
      ? "Your refresh was still running at the last check. Reload to check again."
      : "Power BI accepted the request, but Studio could not verify a matching run. Check Power BI before trying again.";
  }
  const delay = expired ? 0 : age < 5_000 ? 2_000 : age < 15_000 ? 5_000 : age < 60_000 ? 10_000 : 30_000;
  return { notice, locked: active || !expired, delay, finished: false };
}

export class RefreshSession {
  private readonly openedAt = Date.now();
  private timer?: ReturnType<typeof setTimeout>;
  private stopped = false;
  private busy = false;
  private state = initialHistory;
  private key: string;
  private read: () => Promise<RefreshHistoryEntry[]>;
  private post: () => Promise<RefreshReceipt>;
  private update: (state: HistoryState) => void;

  constructor(key: string, read: () => Promise<RefreshHistoryEntry[]>, post: () => Promise<RefreshReceipt>, update: (state: HistoryState) => void) {
    this.key = key;
    this.read = read;
    this.post = post;
    this.update = update;
    for (const [k, req] of pending) {
      if (!req.sending && Date.now() - req.sentAt > followRunning) pending.delete(k);
    }
  }

  dispose(): void {
    this.stopped = true;
    clearTimeout(this.timer);
  }

  private publish(changes: Partial<HistoryState>): void {
    if (this.stopped) return;
    this.state = { ...this.state, ...changes };
    this.update(this.state);
  }

  async reload(background = false): Promise<void> {
    if (this.busy || this.stopped) return;
    clearTimeout(this.timer);
    this.busy = true;
    if (!background) this.publish({ loading: true, canTrigger: false, error: "", checking: false, submissionError: false });
    try {
      const entries = await this.read();
      if (this.stopped) return;
      const request = pending.get(this.key);
      const progress = refreshProgress(request, entries, Date.now(), this.openedAt);
      if (progress.finished) pending.delete(this.key);
      this.publish({
        entries, loading: false, error: "", canTrigger: !progress.locked,
        notice: progress.notice, requestId: request?.id ?? null, checking: !!progress.delay,
      });
      if (progress.delay && !this.stopped) {
        this.timer = setTimeout(() => void this.reload(true), progress.delay);
      }
    } catch (err) {
      this.publish({ entries: [], loading: false, checking: false, canTrigger: false, submissionError: false, error: String(err) });
    } finally {
      this.busy = false;
    }
  }

  async confirm(): Promise<void> {
    if (this.busy || this.stopped || !this.state.canTrigger) return;
    if (refreshProgress(pending.get(this.key), this.state.entries, Date.now()).locked) {
      await this.reload();
      return;
    }
    this.busy = true;
    clearTimeout(this.timer);
    pending.set(this.key, { sentAt: Date.now(), id: null, sending: true });
    this.publish({ sending: true, canTrigger: false, error: "", notice: "", requestId: null, checking: false });
    try {
      const receipt = await this.post();
      const id = receipt.request_id || null;
      pending.set(this.key, { sentAt: Date.now(), id, sending: false });
      this.publish({ sending: false, requestId: id, notice: "Power BI accepted the request. Checking history…" });
    } catch (err) {
      pending.delete(this.key);
      this.publish({ sending: false, canTrigger: false, submissionError: true, error: String(err) + " Reload history before trying again." });
      return;
    } finally {
      this.busy = false;
    }
    await this.reload(true);
  }
}
