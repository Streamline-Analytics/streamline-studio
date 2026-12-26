import { shortcut } from "../utils/shortcuts";
import React, { useEffect, useRef, useState } from "react";
import { invoke } from "@tauri-apps/api/core";
import {
  Sparkles,
  Settings,
  X,
  Trash2,
  ShieldCheck,
  AlertTriangle,
  Play,
  GitBranch,
  CornerDownLeft,
  Copy,
  CheckCircle2,
  XCircle,
  Loader2,
  Wrench,
  FilePlus2,
} from "lucide-react";
import {
  AiChatTurn,
  AiConfig,
  AiSqlResponse,
  ConnectionProfile,
  QueryResultPayload,
} from "../types";

export interface AiSeedRequest {
  id: number;
  prompt: string;
  planSummary?: string;
}

interface ValidationState {
  status: "idle" | "checking" | "healing" | "passed" | "healed" | "failed" | "skipped_write";
  detail?: string;
}

interface ChatCard {
  id: string;
  role: "user" | "assistant" | "error";
  text: string;
  sql?: string | null;
  isReadOnly?: boolean;
  modelUsed?: string;
  validation?: ValidationState;
}

interface Props {
  activeConn: ConnectionProfile | null;
  activeDatabase: string;
  currentSql: string;
  lastError: string | null;
  planSummary: string;
  schemaContext: string;
  aiConfig: AiConfig;
  seedRequest: AiSeedRequest | null;
  onInsertSql: (sql: string) => void;
  onOpenNewTab: (sql: string) => void;
  onRunSql: (sql: string, planMode: "none" | "estimated") => void;
  onOpenSettings: () => void;
  onToast: (msg: string) => void;
  onClose: () => void;
}

function isProviderConfigured(cfg: AiConfig): boolean {
  if (cfg.provider === "openai_compatible") {
    return cfg.endpoint.trim().length > 0 && cfg.model.trim().length > 0;
  }
  if (cfg.provider === "azure_openai" && cfg.use_entra_sso) {
    return cfg.endpoint.trim().length > 0 && cfg.model.trim().length > 0;
  }
  return cfg.api_key.trim().length > 0 && cfg.model.trim().length > 0;
}

function providerLabel(cfg: AiConfig): string {
  switch (cfg.provider) {
    case "openai":
      return `OpenAI · ${cfg.model || "gpt-4o"}`;
    case "gemini":
      return `Gemini · ${cfg.model || "gemini-2.5-flash"}`;
    case "azure_openai":
      return `Azure OpenAI · ${cfg.model || "deployment"}`;
    case "openai_compatible":
      return `Local/OpenAI · ${cfg.model || "model"}`;
  }
}

export const AiPanel: React.FC<Props> = ({
  activeConn,
  activeDatabase,
  currentSql,
  lastError,
  planSummary,
  schemaContext,
  aiConfig,
  seedRequest,
  onInsertSql,
  onOpenNewTab,
  onRunSql,
  onOpenSettings,
  onToast,
  onClose,
}) => {
  const [messages, setMessages] = useState<ChatCard[]>([]);
  const [input, setInput] = useState("");
  const [busy, setBusy] = useState(false);
  const feedRef = useRef<HTMLDivElement | null>(null);
  const lastSeedIdRef = useRef<number>(0);

  useEffect(() => {
    if (feedRef.current) {
      feedRef.current.scrollTop = feedRef.current.scrollHeight;
    }
  }, [messages, busy]);

  const dryRunSql = async (sql: string): Promise<{ ok: boolean; error?: string }> => {
    if (!activeConn) return { ok: false, error: "No active connection" };
    try {
      const res = await invoke<QueryResultPayload>("execute_query", {
        tabId: `ai-dry-run-${Date.now()}`,
        profile: activeConn,
        database: activeDatabase || activeConn.database || null,
        sql,
        maxRows: 100,
        estimatedPlan: true,
        actualPlan: false,
      });
      const errMsg = res.messages.find((m) => m.level === "error");
      if (errMsg) {
        return { ok: false, error: errMsg.text };
      }
      return { ok: true };
    } catch (e) {
      return { ok: false, error: String(e) };
    }
  };

  const updateCard = (id: string, patch: Partial<ChatCard>) => {
    setMessages((prev) => prev.map((m) => (m.id === id ? { ...m, ...patch } : m)));
  };

  const sendPrompt = async (
    promptText: string,
    opts?: { errorFeedback?: string; overridePlanSummary?: string; overrideCurrentSql?: string }
  ) => {
    const trimmed = promptText.trim();
    if (!trimmed || busy) return;

    if (!isProviderConfigured(aiConfig)) {
      setMessages((prev) => [
        ...prev,
        {
          id: `err-${Date.now()}`,
          role: "error",
          text: "Configure an AI provider (OpenAI, Google Gemini, Azure OpenAI, or Local Ollama) in Settings first.",
        },
      ]);
      return;
    }

    const userCard: ChatCard = {
      id: `u-${Date.now()}`,
      role: "user",
      text: trimmed,
    };

    const engine = activeConn?.engine || "sql_server";
    const isDax = engine === "power_bi";
    const db = activeDatabase || activeConn?.database || "";

    const history: AiChatTurn[] = messages
      .filter((m) => m.role === "user" || m.role === "assistant")
      .slice(-8)
      .map((m) => ({
        role: m.role === "user" ? "user" : "assistant",
        content: m.sql ? `${m.text}\n\`\`\`${isDax ? "dax" : "sql"}\n${m.sql}\n\`\`\`` : m.text,
      }));

    setMessages((prev) => [...prev, userCard]);
    setInput("");
    setBusy(true);

    try {
      const res = await invoke<AiSqlResponse>("ai_generate_sql", {
        req: {
          prompt: trimmed,
          engine,
          database: db,
          current_sql: opts?.overrideCurrentSql ?? currentSql,
          schema_context: schemaContext,
          error_feedback: opts?.errorFeedback ?? "",
          plan_summary: opts?.overridePlanSummary ?? planSummary,
          history,
        },
      });

      const cardId = `a-${Date.now()}-${Math.random().toString(36).slice(2, 6)}`;
      const initialValidation: ValidationState = !res.sql
        ? { status: "idle" }
        : !res.is_read_only
        ? {
            status: "skipped_write",
            detail: "Write / DDL query detected — dry-run & auto-run disabled. Review and click Approve to run.",
          }
        : aiConfig.auto_dry_run && activeConn
        ? {
            status: "checking",
            detail: isDax
              ? "Validating DAX against Semantic Model..."
              : "Validating via Est. Plan (0 bytes scanned)...",
          }
        : { status: "idle" };

      setMessages((prev) => [
        ...prev,
        {
          id: cardId,
          role: "assistant",
          text: res.explanation,
          sql: res.sql,
          isReadOnly: res.is_read_only,
          modelUsed: res.model_used,
          validation: initialValidation,
        },
      ]);

      // Auto dry-run + 1-shot self-heal for read-only SQL / DAX
      if (res.sql && res.is_read_only && aiConfig.auto_dry_run && activeConn) {
        const firstCheck = await dryRunSql(res.sql);
        if (firstCheck.ok) {
          updateCard(cardId, {
            validation: {
              status: "passed",
              detail: isDax
                ? "Validated DAX against Semantic Model"
                : "Validated via Est. Plan (0 bytes scanned)",
            },
          });
        } else {
          const errText = firstCheck.error || "Dry-run syntax error";
          updateCard(cardId, {
            validation: {
              status: "healing",
              detail: `Dry-run caught error — auto-fixing: ${errText.slice(0, 140)}`,
            },
          });

          try {
            const healed = await invoke<AiSqlResponse>("ai_generate_sql", {
              req: {
                prompt: isDax
                  ? "The previous DAX failed semantic model validation. Fix the DAX syntax, table/column/measure references, and EVALUATE block so it compiles cleanly."
                  : "The previous SQL failed zero-scan EXPLAIN / SHOWPLAN validation. Fix the SQL so it compiles cleanly against the schema and dialect.",
                engine,
                database: db,
                current_sql: res.sql,
                schema_context: schemaContext,
                error_feedback: errText,
                plan_summary: "",
                history: [
                  ...history,
                  { role: "user", content: trimmed },
                  {
                    role: "assistant",
                    content: `${res.explanation}\n\`\`\`${isDax ? "dax" : "sql"}\n${res.sql}\n\`\`\``,
                  },
                ],
              },
            });

            if (healed.sql && healed.is_read_only) {
              const secondCheck = await dryRunSql(healed.sql);
              if (secondCheck.ok) {
                updateCard(cardId, {
                  text: healed.explanation || res.explanation,
                  sql: healed.sql,
                  isReadOnly: healed.is_read_only,
                  validation: {
                    status: "healed",
                    detail: isDax
                      ? "Auto-fixed & validated DAX against Semantic Model"
                      : "Auto-fixed & validated via Est. Plan (0 bytes scanned)",
                  },
                });
              } else {
                updateCard(cardId, {
                  text: healed.explanation || res.explanation,
                  sql: healed.sql,
                  isReadOnly: healed.is_read_only,
                  validation: {
                    status: "failed",
                    detail: secondCheck.error || errText,
                  },
                });
              }
            } else {
              updateCard(cardId, {
                validation: { status: "failed", detail: errText },
              });
            }
          } catch {
            updateCard(cardId, {
              validation: { status: "failed", detail: errText },
            });
          }
        }
      }
    } catch (e) {
      setMessages((prev) => [
        ...prev,
        {
          id: `err-${Date.now()}`,
          role: "error",
          text: String(e),
        },
      ]);
    } finally {
      setBusy(false);
    }
  };

  useEffect(() => {
    if (seedRequest && seedRequest.id !== lastSeedIdRef.current) {
      lastSeedIdRef.current = seedRequest.id;
      void sendPrompt(seedRequest.prompt, { overridePlanSummary: seedRequest.planSummary });
    }
  }, [seedRequest]);

  const configured = isProviderConfigured(aiConfig);
  const isDaxMode = activeConn?.engine === "power_bi";

  return (
    <aside className="ai-panel">
      <div className="ai-header">
        <div style={{ display: "flex", alignItems: "center", gap: 6, minWidth: 0 }}>
          <Sparkles size={14} color={isDaxMode ? "var(--accent-power_bi)" : "var(--accent-fabric)"} style={{ flexShrink: 0 }} />
          <span style={{ fontWeight: 700, fontSize: 12, whiteSpace: "nowrap" }}>
            {isDaxMode ? "AI DAX Copilot" : "AI SQL Copilot"}
          </span>
          {activeConn && (
            <span className={`badge badge-${activeConn.engine}`} style={{ fontSize: 9 }}>
              {activeConn.engine === "sql_server"
                ? "SQL"
                : activeConn.engine === "power_bi"
                ? "DAX"
                : activeConn.engine}
            </span>
          )}
        </div>
        <div style={{ display: "flex", alignItems: "center", gap: 2 }}>
          <button
            className="btn btn-ghost"
            style={{ height: 24, padding: "0 5px" }}
            title="AI Provider Settings"
            onClick={onOpenSettings}
          >
            <Settings size={13} />
          </button>
          <button
            className="btn btn-ghost"
            style={{ height: 24, padding: "0 5px" }}
            title="Clear AI Chat"
            onClick={() => setMessages([])}
            disabled={messages.length === 0 || busy}
          >
            <Trash2 size={13} />
          </button>
          <button
            className="btn btn-ghost"
            style={{ height: 24, padding: "0 5px" }}
            title={shortcut("Close AI Panel (⌘K)")}
            onClick={onClose}
          >
            <X size={14} />
          </button>
        </div>
      </div>

      <div className="ai-subbar">
        <span className="ai-privacy-pill" title="Only schema metadata (table/column names) is sent. Row data is never transmitted.">
          <ShieldCheck size={11} /> Metadata only · 0 rows sent
        </span>
        <span className="ai-model-pill" title="Active BYOK AI provider & model">
          {configured ? providerLabel(aiConfig) : "Not configured"}
        </span>
      </div>

      {!configured && (
        <div className="ai-setup-banner">
          <div style={{ fontSize: 12, fontWeight: 600, marginBottom: 4 }}>
            Connect your AI account (BYOK)
          </div>
          <div style={{ fontSize: 11, color: "var(--text-secondary)", lineHeight: 1.45, marginBottom: 8 }}>
            Bring your own OpenAI, Google Gemini, Azure OpenAI (API Key or Entra SSO), or Local Ollama / LM Studio model.
          </div>
          <button className="btn btn-primary" style={{ width: "100%", justifyContent: "center" }} onClick={onOpenSettings}>
            <Settings size={12} /> Configure AI Provider
          </button>
        </div>
      )}

      {/* Contextual quick action chips */}
      <div className="ai-quick-bar">
        {lastError && (
          <button
            className="ai-chip ai-chip-err"
            disabled={busy}
            onClick={() =>
              void sendPrompt(
                isDaxMode
                  ? "Fix the DAX error in my current query."
                  : "Fix the SQL error in my current query.",
                { errorFeedback: lastError }
              )
            }
          >
            <Wrench size={11} /> Fix Last Error
          </button>
        )}
        {currentSql.trim().length > 0 && (
          <button
            className="ai-chip"
            disabled={busy}
            onClick={() =>
              void sendPrompt(
                isDaxMode
                  ? "Rewrite and optimize my current DAX query / measure for VertiPaq Storage Engine pushdown, eliminating CALLBACKDATAID and unnecessary iterators while keeping the exact same output."
                  : "Review and optimize my current SQL query for readability and performance while keeping the same output."
              )
            }
          >
            <Sparkles size={11} /> {isDaxMode ? "Optimize DAX" : "Optimize SQL"}
          </button>
        )}
        {planSummary && (
          <button
            className="ai-chip"
            disabled={busy}
            onClick={() =>
              void sendPrompt(
                isDaxMode
                  ? "Analyze the Formula Engine vs Storage Engine bottlenecks, CALLBACKDATAID callbacks, and xmSQL scans in these Server Timings, then rewrite the DAX for faster execution."
                  : "Explain the bottlenecks in this execution plan and suggest concrete SQL or index optimizations.",
                { overridePlanSummary: planSummary }
              )
            }
          >
            <GitBranch size={11} /> {isDaxMode ? "Analyze Timings" : "Explain Plan"}
          </button>
        )}
      </div>

      {/* Chat message feed */}
      <div className="ai-messages" ref={feedRef}>
        {messages.length === 0 && (
          <div className="ai-empty">
            <Sparkles size={22} color={isDaxMode ? "var(--accent-power_bi)" : "var(--accent-fabric)"} style={{ opacity: 0.75 }} />
            <div style={{ fontWeight: 600, fontSize: 12, color: "var(--text-primary)" }}>
              Ask in plain English
            </div>
            <div style={{ fontSize: 11, color: "var(--text-secondary)", lineHeight: 1.5 }}>
              {isDaxMode ? (
                <>
                  Write, rewrite, and tune <strong>DAX</strong> for your Power BI / Fabric Semantic Model — auto-validated and aware of <code>FE/SE</code> Server Timings.
                </>
              ) : (
                <>
                  Generate dialect-accurate SQL for{" "}
                  <strong>{activeConn ? activeConn.engine.replace("_", " ").toUpperCase() : "your database"}</strong>,
                  auto-validated via zero-scan <code>Est. Plan</code>.
                </>
              )}
            </div>
            <div className="ai-examples">
              {isDaxMode ? (
                <>
                  <button
                    type="button"
                    className="ai-example-btn"
                    onClick={() =>
                      setInput("Rewrite this DAX measure using VAR/RETURN and remove any CALLBACKDATAID bottlenecks")
                    }
                  >
                    “Rewrite measure with VAR/RETURN &amp; remove CALLBACKDATAID”
                  </button>
                  <button
                    type="button"
                    className="ai-example-btn"
                    onClick={() =>
                      setInput("Write a SUMMARIZECOLUMNS query showing top 20 categories with YoY growth %")
                    }
                  >
                    “SUMMARIZECOLUMNS top 20 with YoY growth %”
                  </button>
                  <button
                    type="button"
                    className="ai-example-btn"
                    onClick={() =>
                      setInput("Profile row counts across the main tables in this semantic model")
                    }
                  >
                    “Row counts across the semantic model tables”
                  </button>
                </>
              ) : (
                <>
                  <button
                    type="button"
                    className="ai-example-btn"
                    onClick={() => setInput("Show the top 20 rows from the largest table with clean column aliases")}
                  >
                    “Top 20 rows with clean column aliases”
                  </button>
                  <button
                    type="button"
                    className="ai-example-btn"
                    onClick={() => setInput("Find duplicate keys across the tables in this schema")}
                  >
                    “Find duplicate keys in this schema”
                  </button>
                  <button
                    type="button"
                    className="ai-example-btn"
                    onClick={() => setInput("Write a monthly rollup aggregation with YoY growth %")}
                  >
                    “Monthly rollup aggregation with YoY growth %”
                  </button>
                </>
              )}
            </div>
          </div>
        )}

        {messages.map((m) => {
          if (m.role === "user") {
            return (
              <div key={m.id} className="ai-bubble ai-bubble-user">
                {m.text}
              </div>
            );
          }
          if (m.role === "error") {
            return (
              <div key={m.id} className="ai-bubble ai-bubble-error">
                <AlertTriangle size={13} style={{ flexShrink: 0, marginTop: 1 }} />
                <span>{m.text}</span>
              </div>
            );
          }
          return (
            <div key={m.id} className="ai-bubble ai-bubble-assistant">
              {m.text && <div className="ai-explanation">{m.text}</div>}

              {m.sql && (
                <div className="ai-sql-card">
                  <div className="ai-sql-card-head">
                    {m.isReadOnly ? (
                      <span className="ai-badge ai-badge-ro">READ-ONLY</span>
                    ) : (
                      <span className="ai-badge ai-badge-write">
                        <AlertTriangle size={10} /> WRITE / DDL · Approval Required
                      </span>
                    )}
                    <button
                      className="mini-btn"
                      title="Copy SQL"
                      onClick={() => {
                        navigator.clipboard.writeText(m.sql || "");
                        onToast("Copied generated SQL");
                      }}
                    >
                      <Copy size={10} />
                    </button>
                  </div>

                  <pre className="ai-sql-pre">{m.sql}</pre>

                  {m.validation && m.validation.status !== "idle" && (
                    <div className={`ai-val-bar ai-val-${m.validation.status}`}>
                      {(m.validation.status === "checking" || m.validation.status === "healing") && (
                        <Loader2 size={12} className="ai-spin" />
                      )}
                      {(m.validation.status === "passed" || m.validation.status === "healed") && (
                        <CheckCircle2 size={12} />
                      )}
                      {m.validation.status === "failed" && <XCircle size={12} />}
                      {m.validation.status === "skipped_write" && <AlertTriangle size={12} />}
                      <span style={{ flex: 1 }}>{m.validation.detail}</span>
                      {m.validation.status === "failed" && (
                        <button
                          className="mini-btn"
                          disabled={busy}
                          onClick={() =>
                            void sendPrompt("Fix the dry-run validation error in this SQL.", {
                              errorFeedback: m.validation?.detail || "",
                              overrideCurrentSql: m.sql || "",
                            })
                          }
                        >
                          Fix
                        </button>
                      )}
                    </div>
                  )}

                  <div className="ai-sql-actions">
                    <button
                      className="btn"
                      style={{ height: 24, padding: "0 8px", fontSize: 11 }}
                      onClick={() => {
                        onInsertSql(m.sql!);
                        onToast("Inserted SQL into active editor");
                      }}
                      title="Replace active editor SQL"
                    >
                      Insert
                    </button>
                    <button
                      className="btn"
                      style={{ height: 24, padding: "0 7px", fontSize: 11 }}
                      onClick={() => onOpenNewTab(m.sql!)}
                      title="Open SQL in a new query tab"
                    >
                      <FilePlus2 size={11} /> Tab
                    </button>
                    {m.isReadOnly && activeConn && (
                      <button
                        className="btn"
                        style={{ height: 24, padding: "0 7px", fontSize: 11 }}
                        onClick={() => onRunSql(m.sql!, "estimated")}
                        title="Run zero-scan Est. Plan in active tab"
                      >
                        <GitBranch size={11} /> Plan
                      </button>
                    )}
                    {activeConn && (
                      <button
                        className={`btn ${m.isReadOnly ? "btn-primary" : "btn-danger"}`}
                        style={{ height: 24, padding: "0 8px", fontSize: 11, marginLeft: "auto" }}
                        onClick={() => onRunSql(m.sql!, "none")}
                        title={
                          m.isReadOnly
                            ? "Insert & Execute Read-Only SQL"
                            : "Explicit approval: execute Write/DDL SQL"
                        }
                      >
                        <Play size={10} fill="currentColor" />
                        {m.isReadOnly ? "Run" : "Approve & Run"}
                      </button>
                    )}
                  </div>
                </div>
              )}
            </div>
          );
        })}

        {busy && (
          <div className="ai-bubble ai-bubble-assistant" style={{ display: "flex", alignItems: "center", gap: 8 }}>
            <Loader2 size={13} className="ai-spin" color="var(--accent-fabric)" />
            <span style={{ fontSize: 12, color: "var(--text-secondary)" }}>Thinking &amp; generating SQL...</span>
          </div>
        )}
      </div>

      {/* Composer */}
      <div className="ai-composer">
        <textarea
          className="ai-textarea"
          rows={3}
          placeholder={shortcut("Ask AI to write, fix, or optimize SQL… (⌘↵ to send)")}
          value={input}
          onChange={(e) => setInput(e.target.value)}
          onKeyDown={(e) => {
            if ((e.metaKey || e.ctrlKey) && e.key === "Enter") {
              e.preventDefault();
              void sendPrompt(input);
            }
          }}
          disabled={busy}
        />
        <div className="ai-composer-footer">
          <span style={{ fontSize: 10, color: "var(--text-muted)" }}>
            {schemaContext ? `${schemaContext.split("\n").length} schema objects loaded` : "Expand a DB for schema context"}
          </span>
          <button
            className="btn btn-primary"
            style={{ height: 26, padding: "0 10px" }}
            disabled={busy || !input.trim()}
            onClick={() => void sendPrompt(input)}
          >
            <CornerDownLeft size={12} /> Generate
          </button>
        </div>
      </div>
    </aside>
  );
};
