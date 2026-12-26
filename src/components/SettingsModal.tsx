import { shortcut } from "../utils/shortcuts";
import React, { useEffect, useRef, useState } from "react";
import { invoke } from "@tauri-apps/api/core";
import { Moon, Sun, Monitor, RotateCcw, Sparkles, SlidersHorizontal, X, ArrowUpCircle, RefreshCw } from "lucide-react";
import { AiConfig, AiProviderKind, AppSettings, AppUpdateInfo, DEFAULT_SETTINGS, ThemeMode } from "../types";

interface Props {
  settings: AppSettings;
  initialTab?: "general" | "ai";
  updateInfo?: AppUpdateInfo | null;
  onCheckUpdate?: () => void;
  onOpenUpdateModal?: () => void;
  onChange: (next: AppSettings) => void;
  onAiSaved?: (cfg: AiConfig) => void;
  onClose: () => void;
}

const THEME_OPTIONS: { id: ThemeMode; label: string; desc: string; icon: React.ReactNode }[] = [
  { id: "light", label: "Light", desc: "Crisp daylight", icon: <Sun size={16} /> },
  { id: "dark", label: "Dark", desc: "Deep slate studio", icon: <Moon size={16} /> },
  { id: "system", label: "System", desc: "Follow OS", icon: <Monitor size={16} /> },
];

function defaultsForProvider(p: AiProviderKind): Partial<AiConfig> {
  switch (p) {
    case "openai":
      return { endpoint: "https://api.openai.com/v1", model: "gpt-4o", use_entra_sso: false };
    case "gemini":
      return {
        endpoint: "https://generativelanguage.googleapis.com",
        model: "gemini-2.5-flash",
        use_entra_sso: false,
      };
    case "azure_openai":
      return { endpoint: "https://my-resource.openai.azure.com", model: "gpt-4o", use_entra_sso: true };
    case "openai_compatible":
      return { endpoint: "http://localhost:11434/v1", model: "qwen2.5-coder:14b", use_entra_sso: false };
  }
}

export const SettingsModal: React.FC<Props> = ({
  settings,
  initialTab = "general",
  updateInfo,
  onCheckUpdate,
  onOpenUpdateModal,
  onChange,
  onAiSaved,
  onClose,
}) => {
  const [tab, setTab] = useState<"general" | "ai">(initialTab);
  const [aiCfg, setAiCfg] = useState<AiConfig>({
    provider: "openai",
    endpoint: "https://api.openai.com/v1",
    model: "gpt-4o",
    api_key: "",
    tenant_id: "",
    use_entra_sso: false,
    auto_dry_run: true,
  });
  const [aiStatus, setAiStatus] = useState<{ ok: boolean; text: string } | null>(null);
  const [testingAi, setTestingAi] = useState(false);
  const [savingAi, setSavingAi] = useState(false);
  const requestedAiConfig = useRef(false);
  const [aiReady, setAiReady] = useState(false);

  useEffect(() => {
    if (tab !== "ai" || requestedAiConfig.current) return;
    requestedAiConfig.current = true;
    invoke<AiConfig>("get_ai_config")
      .then((c) => { setAiCfg(c); setAiReady(true); })
      .catch((e) => {
        requestedAiConfig.current = false;
        setAiStatus({ ok: false, text: String(e) });
      });
  }, [tab]);

  useEffect(() => {
    const onKey = (e: KeyboardEvent) => {
      if (e.key === "Escape") onClose();
    };
    window.addEventListener("keydown", onKey);
    return () => window.removeEventListener("keydown", onKey);
  }, [onClose]);

  const update = <K extends keyof AppSettings>(key: K, val: AppSettings[K]) => {
    onChange({ ...settings, [key]: val });
  };

  const handleSaveAi = async () => {
    setSavingAi(true);
    setAiStatus(null);
    try {
      const saved = await invoke<AiConfig>("save_ai_config", { config: aiCfg });
      setAiCfg(saved);
      onAiSaved?.(saved);
      setAiStatus({ ok: true, text: "Saved AI settings (API key stored in OS Keychain)." });
    } catch (e) {
      setAiStatus({ ok: false, text: String(e) });
    } finally {
      setSavingAi(false);
    }
  };

  const handleTestAi = async () => {
    setTestingAi(true);
    setAiStatus(null);
    try {
      const msg = await invoke<string>("test_ai_connection", { config: aiCfg });
      setAiStatus({ ok: true, text: msg });
    } catch (e) {
      setAiStatus({ ok: false, text: String(e) });
    } finally {
      setTestingAi(false);
    }
  };

  return (
    <div
      className="modal-backdrop"
      onMouseDown={(e) => {
        if (e.target === e.currentTarget) onClose();
      }}
    >
      <div className="modal settings-modal" onMouseDown={(e) => e.stopPropagation()}>
        <div className="settings-header">
          <div>
            <h3 style={{ margin: 0 }}>Settings</h3>
            <div style={{ fontSize: 11, color: "var(--text-muted)", marginTop: 2 }}>
              Preferences &amp; Bring-Your-Own-AI configuration ({shortcut("⌘,")})
            </div>
          </div>
          <button className="btn btn-ghost" style={{ padding: "0 6px" }} onClick={onClose} title="Close">
            <X size={15} />
          </button>
        </div>

        <div className="settings-tabs">
          <button
            className={`output-tab ${tab === "general" ? "active" : ""}`}
            onClick={() => setTab("general")}
          >
            <SlidersHorizontal size={13} /> General &amp; Editor
          </button>
          <button
            className={`output-tab ${tab === "ai" ? "active" : ""}`}
            onClick={() => setTab("ai")}
          >
            <Sparkles size={13} /> AI Assistant (BYOK)
          </button>
        </div>

        {tab === "general" ? (
          <>
            <div className="settings-section">
              <div className="settings-section-title">Appearance</div>
              <div className="theme-grid">
                {THEME_OPTIONS.map((opt) => {
                  const active = settings.theme === opt.id;
                  return (
                    <button
                      key={opt.id}
                      type="button"
                      className={`theme-card ${active ? "active" : ""}`}
                      onClick={() => update("theme", opt.id)}
                    >
                      <div className="theme-card-icon">{opt.icon}</div>
                      <div className="theme-card-label">{opt.label}</div>
                      <div className="theme-card-desc">{opt.desc}</div>
                    </button>
                  );
                })}
              </div>
            </div>

            <div className="settings-section">
              <div className="settings-section-title">SQL Editor &amp; Results</div>

              <div className="settings-row">
                <div>
                  <div className="settings-row-label">Editor Font Size</div>
                  <div className="settings-row-desc">Monospace font size in the query editor</div>
                </div>
                <div style={{ display: "flex", alignItems: "center", gap: 6 }}>
                  <button
                    className="btn"
                    style={{ width: 28, justifyContent: "center", padding: 0 }}
                    onClick={() => update("editorFontSize", Math.max(11, settings.editorFontSize - 1))}
                  >
                    -
                  </button>
                  <span style={{ fontFamily: "var(--font-mono)", fontSize: 12, minWidth: 34, textAlign: "center" }}>
                    {settings.editorFontSize}px
                  </span>
                  <button
                    className="btn"
                    style={{ width: 28, justifyContent: "center", padding: 0 }}
                    onClick={() => update("editorFontSize", Math.min(20, settings.editorFontSize + 1))}
                  >
                    +
                  </button>
                </div>
              </div>

              <div className="settings-row">
                <div>
                  <div className="settings-row-label">Max Rows per Result Grid</div>
                  <div className="settings-row-desc">Row cap fetched per query execution</div>
                </div>
                <select
                  className="select-input"
                  style={{ width: 130 }}
                  value={settings.maxRows}
                  onChange={(e) => update("maxRows", Number(e.target.value))}
                >
                  <option value={1000}>1,000 rows</option>
                  <option value={10000}>10,000 rows</option>
                  <option value={50000}>50,000 rows</option>
                  <option value={100000}>100,000 rows</option>
                </select>
              </div>

              <label className="settings-row settings-toggle-row">
                <div>
                  <div className="settings-row-label">SQL IntelliSense &amp; Autocomplete</div>
                  <div className="settings-row-desc">Suggest tables, alias columns, and SQL keywords while typing</div>
                </div>
                <input
                  type="checkbox"
                  checked={settings.intellisense}
                  onChange={(e) => update("intellisense", e.target.checked)}
                />
              </label>

              <label className="settings-row settings-toggle-row">
                <div>
                  <div className="settings-row-label">Word Wrap</div>
                  <div className="settings-row-desc">Wrap long SQL lines inside the editor</div>
                </div>
                <input
                  type="checkbox"
                  checked={settings.wordWrap}
                  onChange={(e) => update("wordWrap", e.target.checked)}
                />
              </label>

              <label className="settings-row settings-toggle-row">
                <div>
                  <div className="settings-row-label">Show Line Numbers</div>
                  <div className="settings-row-desc">Display gutter line numbers in SQL tabs</div>
                </div>
                <input
                  type="checkbox"
                  checked={settings.lineNumbers}
                  onChange={(e) => update("lineNumbers", e.target.checked)}
                />
              </label>

              <label className="settings-row settings-toggle-row">
                <div>
                  <div className="settings-row-label">Editor Minimap</div>
                  <div className="settings-row-desc">Show code overview scrollbar on the right</div>
                </div>
                <input
                  type="checkbox"
                  checked={settings.minimap}
                  onChange={(e) => update("minimap", e.target.checked)}
                />
              </label>
            </div>

            <div className="settings-section">
              <div className="settings-section-title">DAX &amp; Semantic Models</div>

              <label className="settings-row settings-toggle-row">
                <div>
                  <div className="settings-row-label">Enable Server Timings by Default</div>
                  <div className="settings-row-desc">Capture FE / SE / xmSQL timings automatically on DAX Execute ({shortcut("⌘↵ / F5")})</div>
                </div>
                <input
                  type="checkbox"
                  checked={!!settings.defaultDaxTimings}
                  onChange={(e) => update("defaultDaxTimings", e.target.checked)}
                />
              </label>

              <label className="settings-row settings-toggle-row">
                <div>
                  <div className="settings-row-label">Enable Query Plan by Default</div>
                  <div className="settings-row-desc">Capture Physical &amp; Logical DAX Query Plans automatically on Execute</div>
                </div>
                <input
                  type="checkbox"
                  checked={!!settings.defaultDaxPlan}
                  onChange={(e) => update("defaultDaxPlan", e.target.checked)}
                />
              </label>

              <label className="settings-row settings-toggle-row">
                <div>
                  <div className="settings-row-label">Disable Query Builder Comments</div>
                  <div className="settings-row-desc">Omit /* START QUERY BUILDER */ wrapper comments in generated DAX</div>
                </div>
                <input
                  type="checkbox"
                  checked={!!settings.disableQueryBuilderComments}
                  onChange={(e) => update("disableQueryBuilderComments", e.target.checked)}
                />
              </label>
            </div>

            <div className="settings-section">
              <div className="settings-section-title">Software Updates</div>
              <div className="settings-row">
                <div>
                  <div className="settings-row-label">
                    Streamline Studio {updateInfo ? `v${updateInfo.current_version}` : ""}
                  </div>
                  <div className="settings-row-desc">
                    {updateInfo?.update_available
                      ? `Update available: v${updateInfo.latest_version}`
                      : updateInfo
                      ? `Up to date (latest: v${updateInfo.latest_version})`
                      : "Check GitHub Releases for newer Desktop & CLI builds"}
                  </div>
                </div>
                <div style={{ display: "flex", gap: 6 }}>
                  {onCheckUpdate && (
                    <button className="btn" onClick={onCheckUpdate}>
                      <RefreshCw size={12} /> Check Now
                    </button>
                  )}
                  {onOpenUpdateModal && (
                    <button
                      className={`btn ${updateInfo?.update_available ? "btn-update-pill" : ""}`}
                      onClick={onOpenUpdateModal}
                    >
                      <ArrowUpCircle size={12} /> {updateInfo?.update_available ? `Update to v${updateInfo.latest_version}` : "Release Info"}
                    </button>
                  )}
                </div>
              </div>
            </div>

            <div className="modal-footer">
              <button
                className="btn btn-ghost"
                onClick={() => onChange(DEFAULT_SETTINGS)}
                title="Reset all preferences to defaults"
              >
                <RotateCcw size={13} /> Reset Defaults
              </button>
              <button className="btn btn-primary" onClick={onClose}>
                Done
              </button>
            </div>
          </>
        ) : (
          <>
            <div className="settings-section">
              <div
                style={{
                  fontSize: 11,
                  color: "var(--text-secondary)",
                  background: "var(--bg-root)",
                  border: "1px solid var(--border)",
                  borderRadius: 6,
                  padding: "8px 10px",
                  marginBottom: 12,
                  lineHeight: 1.45,
                }}
              >
                <strong>Local-first privacy:</strong> Requests go directly from your machine to your chosen AI provider. API keys are saved in your OS Keychain. Only schema metadata (table/column names) is sent — <strong>never row data</strong>.
              </div>

              <div className="form-grid">
                <div className="form-field full">
                  <label>AI Provider</label>
                  <select
                    className="select-input"
                    value={aiCfg.provider}
                    onChange={(e) => {
                      const p = e.target.value as AiProviderKind;
                      setAiCfg((prev) => ({ ...prev, provider: p, ...defaultsForProvider(p) }));
                      setAiStatus(null);
                    }}
                  >
                    <option value="openai">OpenAI (ChatGPT / GPT-4o / o3)</option>
                    <option value="gemini">Google Gemini (AI Studio)</option>
                    <option value="azure_openai">Azure OpenAI / Microsoft Foundry</option>
                    <option value="openai_compatible">Local / OpenAI-Compatible (Ollama, LM Studio, vLLM)</option>
                  </select>
                </div>

                <div className="form-field full">
                  <label>
                    {aiCfg.provider === "azure_openai"
                      ? "Azure OpenAI Endpoint"
                      : "API Base URL"}
                  </label>
                  <input
                    className="text-input"
                    value={aiCfg.endpoint}
                    onChange={(e) => setAiCfg({ ...aiCfg, endpoint: e.target.value })}
                    placeholder="https://api.openai.com/v1"
                  />
                </div>

                <div className="form-field full">
                  <label>
                    {aiCfg.provider === "azure_openai" ? "Deployment Name" : "Model Name"}
                  </label>
                  <input
                    className="text-input"
                    value={aiCfg.model}
                    onChange={(e) => setAiCfg({ ...aiCfg, model: e.target.value })}
                    placeholder="gpt-4o / gemini-2.5-flash / qwen2.5-coder:14b"
                  />
                </div>

                {aiCfg.provider === "azure_openai" && (
                  <div className="form-field full" style={{ flexDirection: "row", alignItems: "center", gap: 8 }}>
                    <input
                      id="ai-entra-sso"
                      type="checkbox"
                      checked={aiCfg.use_entra_sso}
                      onChange={(e) => setAiCfg({ ...aiCfg, use_entra_sso: e.target.checked })}
                    />
                    <label htmlFor="ai-entra-sso" style={{ margin: 0, cursor: "pointer" }}>
                      Use Microsoft Entra ID Browser SSO (no API key required)
                    </label>
                  </div>
                )}

                {aiCfg.provider === "azure_openai" && aiCfg.use_entra_sso ? (
                  <div className="form-field full">
                    <label>Entra Tenant ID (optional)</label>
                    <input
                      className="text-input"
                      placeholder="organizations (auto) or tenant GUID"
                      value={aiCfg.tenant_id}
                      onChange={(e) => setAiCfg({ ...aiCfg, tenant_id: e.target.value })}
                    />
                  </div>
                ) : (
                  <div className="form-field full">
                    <label>
                      API Key {aiCfg.provider === "openai_compatible" ? "(optional for local servers)" : "(stored in OS Keychain)"}
                    </label>
                    <input
                      className="text-input"
                      type="password"
                      placeholder={aiCfg.provider === "openai_compatible" ? "Optional Bearer token" : "sk-... / AIza..."}
                      value={aiCfg.api_key}
                      onChange={(e) => setAiCfg({ ...aiCfg, api_key: e.target.value })}
                    />
                  </div>
                )}
              </div>

              <label className="settings-row settings-toggle-row" style={{ marginTop: 10 }}>
                <div>
                  <div className="settings-row-label">Auto Dry-Run Read-Only SQL</div>
                  <div className="settings-row-desc">
                    Automatically validate generated SELECT queries via zero-scan Est. Plan &amp; auto-fix syntax errors
                  </div>
                </div>
                <input
                  type="checkbox"
                  checked={aiCfg.auto_dry_run}
                  onChange={(e) => setAiCfg({ ...aiCfg, auto_dry_run: e.target.checked })}
                />
              </label>

              {aiStatus && (
                <div
                  style={{
                    marginTop: 10,
                    padding: "8px 10px",
                    borderRadius: 6,
                    fontSize: 12,
                    fontFamily: "var(--font-mono)",
                    background: aiStatus.ok ? "rgba(34,197,94,0.12)" : "rgba(248,113,113,0.12)",
                    border: `1px solid ${aiStatus.ok ? "rgba(34,197,94,0.4)" : "rgba(248,113,113,0.4)"}`,
                    color: aiStatus.ok ? "var(--accent-green)" : "var(--accent-red)",
                    wordBreak: "break-word",
                  }}
                >
                  {aiStatus.text}
                </div>
              )}
            </div>

            <div className="modal-footer">
              <button className="btn" onClick={() => void handleTestAi()} disabled={!aiReady || testingAi}>
                {testingAi ? "Testing..." : "Test AI Connection"}
              </button>
              <div style={{ display: "flex", gap: 8 }}>
                <button className="btn btn-ghost" onClick={onClose}>
                  Close
                </button>
                <button className="btn btn-primary" onClick={() => void handleSaveAi()} disabled={!aiReady || savingAi}>
                  {savingAi ? "Saving..." : "Save AI Settings"}
                </button>
              </div>
            </div>
          </>
        )}
      </div>
    </div>
  );
};
