import React, { useEffect, useState } from "react";
import { invoke } from "@tauri-apps/api/core";
import { ArrowUpCircle, CheckCircle2, Copy, Download, ExternalLink, RefreshCw, Terminal, X } from "lucide-react";
import { AppUpdateInfo } from "../types";

interface Props {
  info: AppUpdateInfo | null;
  onRefresh: () => Promise<void>;
  onClose: () => void;
  onToast: (msg: string) => void;
}

export const UpdateModal: React.FC<Props> = ({ info, onRefresh, onClose, onToast }) => {
  const [checking, setChecking] = useState(false);
  const [downloading, setDownloading] = useState(false);
  const [downloadedPath, setDownloadedPath] = useState<string | null>(null);
  const [error, setError] = useState<string | null>(null);

  useEffect(() => {
    const onKey = (e: KeyboardEvent) => {
      if (e.key === "Escape") onClose();
    };
    window.addEventListener("keydown", onKey);
    return () => window.removeEventListener("keydown", onKey);
  }, [onClose]);

  const handleCheck = async () => {
    setChecking(true);
    setError(null);
    try {
      await onRefresh();
    } catch (e) {
      setError(String(e));
    } finally {
      setChecking(false);
    }
  };

  const handleDownload = async () => {
    if (!info?.asset_url || !info.asset_name) return;
    setDownloading(true);
    setError(null);
    try {
      const saved = await invoke<string>("download_and_open_update", {
        assetUrl: info.asset_url,
        assetName: info.asset_name,
      });
      setDownloadedPath(saved);
      onToast(`Downloaded & opened ${info.asset_name}`);
    } catch (e) {
      setError(String(e));
    } finally {
      setDownloading(false);
    }
  };

  const handleOpenRelease = async () => {
    const url =
      info?.release_url ||
      "https://github.com/Streamline-Analytics/streamline-studio/releases/latest";
    try {
      await invoke("open_release_page", { url });
    } catch (e) {
      setError(String(e));
    }
  };

  const handleCopyBrew = async () => {
    if (!info?.brew_command) return;
    try {
      await navigator.clipboard.writeText(info.brew_command);
      onToast("Copied Homebrew upgrade command to clipboard.");
    } catch (e) {
      onToast(`Copy failed: ${String(e)}`);
    }
  };

  return (
    <div className="modal-backdrop" onClick={onClose}>
      <div
        className="modal"
        style={{ width: "min(600px, 92vw)", display: "flex", flexDirection: "column", gap: 12 }}
        onClick={(e) => e.stopPropagation()}
      >
        <div style={{ display: "flex", alignItems: "center", justifyContent: "space-between", gap: 10 }}>
          <h3 style={{ margin: 0, display: "flex", alignItems: "center", gap: 8 }}>
            {info?.update_available ? (
              <ArrowUpCircle size={18} color="var(--accent-green)" />
            ) : (
              <CheckCircle2 size={18} color="var(--accent-fabric)" />
            )}
            <span>
              {info?.update_available ? "Streamline Studio Update Available" : "Software Updates"}
            </span>
          </h3>
          <button className="btn btn-ghost" style={{ padding: "0 6px" }} onClick={onClose} title="Close (Esc)">
            <X size={15} />
          </button>
        </div>

        {info ? (
          <>
            <div
              style={{
                display: "flex",
                alignItems: "center",
                justifyContent: "space-between",
                gap: 12,
                padding: "10px 12px",
                borderRadius: 8,
                border: "1px solid var(--border-strong)",
                background: "var(--bg-elevated)",
                fontSize: 12.5,
              }}
            >
              <div>
                <div>
                  Installed: <strong>v{info.current_version}</strong>
                  {info.latest_version && (
                    <>
                      {" "}
                      → Latest:{" "}
                      <strong
                        style={{
                          color: info.update_available ? "var(--accent-green)" : "var(--text-primary)",
                        }}
                      >
                        v{info.latest_version}
                      </strong>
                    </>
                  )}
                </div>
                <div style={{ fontSize: 11, color: "var(--text-muted)", marginTop: 3 }}>
                  Platform: {info.platform_label}
                  {info.published_at ? ` · Released ${info.published_at.slice(0, 10)}` : ""}
                </div>
              </div>
              <button className="btn" onClick={() => void handleCheck()} disabled={checking}>
                <RefreshCw size={12} /> {checking ? "Checking..." : "Re-check"}
              </button>
            </div>

            {info.release_notes && (
              <div>
                <div style={{ fontSize: 11, fontWeight: 700, color: "var(--text-secondary)", marginBottom: 5 }}>
                  RELEASE NOTES
                </div>
                <pre
                  style={{
                    margin: 0,
                    maxHeight: 220,
                    overflow: "auto",
                    padding: "10px 12px",
                    borderRadius: 6,
                    border: "1px solid var(--border)",
                    background: "var(--bg-root)",
                    fontSize: 11.5,
                    lineHeight: 1.55,
                    whiteSpace: "pre-wrap",
                    wordBreak: "break-word",
                    fontFamily: "var(--font-mono)",
                    userSelect: "text",
                  }}
                >
                  {info.release_notes}
                </pre>
              </div>
            )}

            {info.brew_command && (
              <div
                style={{
                  padding: "9px 11px",
                  borderRadius: 6,
                  border: "1px solid var(--border)",
                  background: "var(--bg-root)",
                  fontSize: 11.5,
                }}
              >
                <div style={{ display: "flex", alignItems: "center", justifyContent: "space-between", gap: 8 }}>
                  <span style={{ color: "var(--text-secondary)", display: "flex", alignItems: "center", gap: 5 }}>
                    <Terminal size={12} /> Homebrew quick upgrade (Desktop + CLI):
                  </span>
                  <button className="btn" style={{ height: 22, fontSize: 11 }} onClick={() => void handleCopyBrew()}>
                    <Copy size={11} /> Copy
                  </button>
                </div>
                <code
                  style={{
                    display: "block",
                    marginTop: 5,
                    color: "var(--accent-fabric)",
                    userSelect: "text",
                  }}
                >
                  {info.brew_command}
                </code>
              </div>
            )}

            {downloadedPath && (
              <div
                style={{
                  padding: "8px 10px",
                  borderRadius: 6,
                  background: "rgba(34, 197, 94, 0.12)",
                  border: "1px solid rgba(34, 197, 94, 0.35)",
                  fontSize: 12,
                  color: "var(--text-primary)",
                }}
              >
                Installer downloaded &amp; opened: <code>{downloadedPath}</code>
              </div>
            )}

            {error && (
              <div
                style={{
                  padding: "8px 10px",
                  borderRadius: 6,
                  background: "rgba(239, 68, 68, 0.12)",
                  border: "1px solid rgba(239, 68, 68, 0.35)",
                  fontSize: 12,
                  color: "var(--accent-red)",
                }}
              >
                {error}
              </div>
            )}

            <div className="modal-footer" style={{ marginTop: 4 }}>
              <button className="btn" onClick={() => void handleOpenRelease()}>
                <ExternalLink size={13} /> View on GitHub
              </button>
              {info.asset_url && info.asset_name && (
                <button
                  className="btn btn-primary"
                  onClick={() => void handleDownload()}
                  disabled={downloading}
                >
                  <Download size={13} />{" "}
                  {downloading ? "Downloading..." : `Download & Open (${info.asset_name})`}
                </button>
              )}
            </div>
          </>
        ) : (
          <div style={{ padding: "12px 0", fontSize: 12.5, color: "var(--text-secondary)" }}>
            Click below to check GitHub Releases for a newer version of Streamline Studio.
            <div style={{ marginTop: 12 }}>
              <button className="btn btn-primary" onClick={() => void handleCheck()} disabled={checking}>
                <RefreshCw size={13} /> {checking ? "Checking..." : "Check for Updates"}
              </button>
            </div>
          </div>
        )}
      </div>
    </div>
  );
};
