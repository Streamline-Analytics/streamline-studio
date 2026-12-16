import React from "react";
import { Moon, Sun, Monitor, RotateCcw, X } from "lucide-react";
import { AppSettings, DEFAULT_SETTINGS, ThemeMode } from "../types";

interface Props {
  settings: AppSettings;
  onChange: (next: AppSettings) => void;
  onClose: () => void;
}

const THEME_OPTIONS: { id: ThemeMode; label: string; desc: string; icon: React.ReactNode }[] = [
  { id: "dark", label: "Dark", desc: "Deep slate studio", icon: <Moon size={16} /> },
  { id: "light", label: "Light", desc: "Crisp daylight", icon: <Sun size={16} /> },
  { id: "system", label: "System", desc: "Follow macOS", icon: <Monitor size={16} /> },
];

export const SettingsModal: React.FC<Props> = ({ settings, onChange, onClose }) => {
  const update = <K extends keyof AppSettings>(key: K, val: AppSettings[K]) => {
    onChange({ ...settings, [key]: val });
  };

  return (
    <div className="modal-backdrop" onClick={onClose}>
      <div className="modal settings-modal" onClick={(e) => e.stopPropagation()}>
        <div className="settings-header">
          <div>
            <h3 style={{ margin: 0 }}>Settings</h3>
            <div style={{ fontSize: 11, color: "var(--text-muted)", marginTop: 2 }}>
              Changes apply immediately and are saved automatically (⌘,)
            </div>
          </div>
          <button className="btn btn-ghost" style={{ padding: "0 6px" }} onClick={onClose} title="Close">
            <X size={15} />
          </button>
        </div>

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
      </div>
    </div>
  );
};
