import React, { useEffect, useRef, useState } from "react";
import { invoke } from "@tauri-apps/api/core";
import { open } from "@tauri-apps/plugin-dialog";
import {
  Pencil,
  X,
  CheckCircle2,
  AlertTriangle,
  ShieldCheck,
  Sparkles,
  FileCode2,
  CloudUpload,
  Eye,
  RefreshCw,
} from "lucide-react";
import {
  ConnectionProfile,
  MeasureEditApplyResult,
  MeasureEditPreview,
  MeasureEditSpec,
  ModelMeasure,
  ModelSchema,
} from "../types";

interface Props {
  profile: ConnectionProfile | null;
  database: string;
  initialTmdlPath?: string | null;
  initialTable?: string;
  initialMeasure?: string;
  initialExpression?: string;
  initialDescription?: string;
  initialFormatString?: string;
  initialDisplayFolder?: string;
  onSaved?: (res: MeasureEditApplyResult) => void;
  onToast: (msg: string) => void;
  onClose: () => void;
}

export const MeasureAuthoringModal: React.FC<Props> = ({
  profile,
  database,
  initialTmdlPath = null,
  initialTable = "",
  initialMeasure = "",
  initialExpression = "",
  initialDescription = "",
  initialFormatString = "",
  initialDisplayFolder = "",
  onSaved,
  onToast,
  onClose,
}) => {
  const [targetKind, setTargetKind] = useState<"tmdl" | "xmla">(
    initialTmdlPath ? "tmdl" : profile ? "xmla" : "tmdl"
  );
  const [tmdlPath, setTmdlPath] = useState<string>(initialTmdlPath || "");
  const [measures, setMeasures] = useState<ModelMeasure[]>([]);
  const [loadingSchema, setLoadingSchema] = useState(false);

  const [tableName, setTableName] = useState(initialTable);
  const [measureName, setMeasureName] = useState(initialMeasure);
  const [newName, setNewName] = useState("");
  const [expression, setExpression] = useState(initialExpression);
  const [description, setDescription] = useState(initialDescription);
  const [formatString, setFormatString] = useState(initialFormatString);
  const [displayFolder, setDisplayFolder] = useState(initialDisplayFolder);
  const [isHidden, setIsHidden] = useState<boolean>(false);

  const [preview, setPreview] = useState<MeasureEditPreview | null>(null);
  const [frozenPreview, setFrozenPreview] = useState<{
    preview: MeasureEditPreview;
    targetKind: "tmdl" | "xmla";
    tmdlPath: string | null;
    profile: ConnectionProfile | null;
    database: string | null;
    spec: MeasureEditSpec;
  } | null>(null);
  const [hydratedBaseline, setHydratedBaseline] = useState<ModelMeasure | null>(null);
  const [hydrationFailed, setHydrationFailed] = useState(false);
  const [schemaReloadNonce, setSchemaReloadNonce] = useState(0);
  const previewReqSeqRef = useRef(0);
  const [busy, setBusy] = useState(false);
  const [applying, setApplying] = useState(false);
  const [error, setError] = useState<string | null>(null);

  const invalidatePreview = () => {
    previewReqSeqRef.current += 1;
    setPreview(null);
    setFrozenPreview(null);
    setBusy(false);
  };

  useEffect(() => {
    let cancelled = false;
    const load = async () => {
      if (targetKind === "tmdl" && !tmdlPath.trim()) {
        setLoadingSchema(false);
        return;
      }
      if (targetKind === "xmla" && !profile) {
        setLoadingSchema(false);
        return;
      }
      // H01: Invalidate any prior preview as soon as a new schema target starts loading
      invalidatePreview();
      setLoadingSchema(true);
      setHydrationFailed(false);
      setError(null);
      try {
        const list: ModelMeasure[] =
          targetKind === "tmdl"
            ? (
                await invoke<{ schema: ModelSchema }>("dax_load_tmdl", {
                  path: tmdlPath.trim(),
                })
              ).schema.measures || []
            : (
                await invoke<ModelSchema>("dax_schema", {
                  profile,
                  database: database || profile?.database || "",
                })
              ).measures || [];
        if (cancelled) return;
        setMeasures(list);
        const targetMeasure = (initialMeasure || measureName).toLowerCase();
        const found = targetMeasure
          ? list.find(
              (m) =>
                m.name.toLowerCase() === targetMeasure &&
                (!tableName || m.table_name.toLowerCase() === tableName.toLowerCase())
            )
          : undefined;
        if (found) {
          setTableName(found.table_name);
          setMeasureName(found.name);
          setHydratedBaseline(found);
          if (!expression) setExpression(found.expression || "");
          if (!description) setDescription(found.description || "");
          if (!formatString) setFormatString(found.format_string || "");
          if (!displayFolder) setDisplayFolder(found.display_folder || "");
          setIsHidden(!!found.is_hidden);
          // H01: Programmatic hydration always invalidates any prior preview
          invalidatePreview();
        } else if (!initialMeasure && list.length > 0 && !measureName) {
          selectMeasure(list[0]);
        } else {
          setHydratedBaseline(null);
        }
      } catch (e) {
        if (!cancelled) {
          setHydrationFailed(true);
          setError(String(e));
        }
      } finally {
        if (!cancelled) setLoadingSchema(false);
      }
    };
    void load();
    return () => {
      cancelled = true;
    };
  }, [targetKind, tmdlPath, profile?.id, database, schemaReloadNonce]);

  const selectMeasure = (m: ModelMeasure) => {
    setTableName(m.table_name);
    setMeasureName(m.name);
    setNewName("");
    setExpression(m.expression || "");
    setDescription(m.description || "");
    setFormatString(m.format_string || "");
    setDisplayFolder(m.display_folder || "");
    setIsHidden(!!m.is_hidden);
    setHydratedBaseline(m);
    setHydrationFailed(false);
    invalidatePreview();
    setError(null);
  };

  const handleBrowseTmdl = async () => {
    try {
      const picked = await open({
        directory: true,
        multiple: false,
        title: "Select PBIP / .SemanticModel TMDL Folder",
      });
      if (typeof picked === "string" && picked.trim()) {
        setTmdlPath(picked.trim());
        setTargetKind("tmdl");
        invalidatePreview();
      }
    } catch (e) {
      onToast(`Folder dialog failed: ${String(e)}`);
    }
  };

  const handleFormatDax = async () => {
    if (!expression.trim()) return;
    try {
      const formatted = await invoke<string>("dax_format", { query: expression });
      setExpression(formatted);
      invalidatePreview();
    } catch (e) {
      onToast(`Format failed: ${String(e)}`);
    }
  };

  const buildSpec = (expectedRevision?: string | null): MeasureEditSpec => {
    const sameBaseline =
      hydratedBaseline &&
      hydratedBaseline.table_name.toLowerCase() === tableName.trim().toLowerCase() &&
      hydratedBaseline.name.toLowerCase() === measureName.trim().toLowerCase();
    // C02/H01: Omit untouched metadata fields on an existing hydrated measure so untouched TMDL lines stay verbatim
    const descField = sameBaseline && description.trim() === (hydratedBaseline.description || "").trim() ? undefined : description;
    const fmtField = sameBaseline && formatString.trim() === (hydratedBaseline.format_string || "").trim() ? undefined : formatString;
    const folderField = sameBaseline && displayFolder.trim() === (hydratedBaseline.display_folder || "").trim() ? undefined : displayFolder;
    const hiddenField = sameBaseline && isHidden === Boolean(hydratedBaseline.is_hidden) ? undefined : isHidden;
    return {
      table_name: tableName.trim(),
      measure_name: measureName.trim(),
      new_name: newName.trim() ? newName.trim() : null,
      expression,
      ...(descField !== undefined ? { description: descField } : {}),
      ...(fmtField !== undefined ? { format_string: fmtField } : {}),
      ...(folderField !== undefined ? { display_folder: folderField } : {}),
      ...(hiddenField !== undefined ? { is_hidden: hiddenField } : {}),
      expected_revision: expectedRevision ?? null,
    };
  };

  const handlePreview = async () => {
    if (loadingSchema) return;
    if (hydrationFailed && Boolean(initialMeasure)) {
      setError("Schema hydration failed — retry loading model metadata before previewing edits to an existing measure.");
      return;
    }
    setError(null);
    setBusy(true);
    const reqSeq = ++previewReqSeqRef.current;
    // H01: Freeze target & specification at preview dispatch time
    const snapTargetKind = targetKind;
    const snapProfile = snapTargetKind === "xmla" ? profile : null;
    const snapDatabase = snapTargetKind === "xmla" ? database || profile?.database || "" : null;
    const snapTmdlPath = snapTargetKind === "tmdl" ? tmdlPath.trim() : null;
    const snapSpec = buildSpec(null);
    try {
      const res = await invoke<MeasureEditPreview>("dax_preview_measure_edit", {
        profile: snapProfile,
        database: snapDatabase,
        tmdlPath: snapTmdlPath,
        spec: snapSpec,
      });
      if (previewReqSeqRef.current !== reqSeq) return;
      setPreview(res);
      setFrozenPreview({
        preview: res,
        targetKind: snapTargetKind,
        tmdlPath: snapTmdlPath,
        profile: snapProfile,
        database: snapDatabase,
        spec: snapSpec,
      });
    } catch (e) {
      if (previewReqSeqRef.current !== reqSeq) return;
      setError(String(e));
    } finally {
      if (previewReqSeqRef.current === reqSeq) setBusy(false);
    }
  };

  const handleApply = async () => {
    if (!frozenPreview || loadingSchema) return;
    setError(null);
    setApplying(true);
    try {
      // H01: Always apply the EXACT frozen target, spec, and base_revision that were previewed
      const res = await invoke<MeasureEditApplyResult>("dax_apply_measure_edit", {
        profile: frozenPreview.profile,
        database: frozenPreview.database,
        tmdlPath: frozenPreview.tmdlPath,
        spec: {
          ...frozenPreview.spec,
          expected_revision: frozenPreview.preview.base_revision || null,
        },
      });
      onToast(res.message);
      onSaved?.(res);
      onClose();
    } catch (e) {
      setError(String(e));
    } finally {
      setApplying(false);
    }
  };

  const bpaDelta = preview ? preview.bpa_after_score - preview.bpa_before_score : 0;

  return (
    <div
      className="modal-backdrop"
      onMouseDown={(e) => {
        if (e.target === e.currentTarget) onClose();
      }}
    >
      <div
        className="modal dax-select-text"
        style={{
          width: "min(1120px, 94vw)",
          maxHeight: "90vh",
          display: "flex",
          flexDirection: "column",
        }}
        onMouseDown={(e) => e.stopPropagation()}
      >
        <div
          className="modal-header"
          style={{
            display: "flex",
            alignItems: "center",
            justifyContent: "space-between",
            borderBottom: "1px solid var(--border)",
          }}
        >
          <div style={{ display: "flex", alignItems: "center", gap: 8 }}>
            <Pencil size={15} style={{ color: "var(--accent-power_bi)" }} />
            <span style={{ fontWeight: 700, fontSize: 13.5 }}>
              Cross-Platform DAX Measure Authoring Lite (TMDL &amp; Live XMLA)
            </span>
            <span className="badge badge-power_bi">macOS · Linux · Windows</span>
          </div>
          <button className="btn btn-ghost" onClick={onClose} style={{ padding: "0 6px" }} aria-label="Close">
            <X size={15} />
          </button>
        </div>

        <div
          className="modal-body"
          style={{
            flex: 1,
            overflow: "auto",
            display: "grid",
            gridTemplateColumns: "1fr 1fr",
            gap: 14,
            padding: 16,
          }}
        >
          {/* Left: Measure Form */}
          <div style={{ display: "flex", flexDirection: "column", gap: 10 }}>
            {/* Target mode switcher */}
            <div style={{ display: "flex", gap: 6, alignItems: "center", flexWrap: "wrap" }}>
              <button
                type="button"
                className={targetKind === "tmdl" ? "btn btn-primary" : "btn"}
                onClick={() => {
                  setTargetKind("tmdl");
                  invalidatePreview();
                }}
              >
                <FileCode2 size={12} /> Local PBIP / TMDL
              </button>
              <button
                type="button"
                className={targetKind === "xmla" ? "btn btn-primary" : "btn"}
                disabled={!profile}
                onClick={() => {
                  setTargetKind("xmla");
                  invalidatePreview();
                }}
              >
                <CloudUpload size={12} /> Live XMLA (TMSL)
              </button>
              {targetKind === "tmdl" && (
                <button type="button" className="btn" onClick={() => void handleBrowseTmdl()}>
                  Browse TMDL...
                </button>
              )}
              {loadingSchema && <RefreshCw size={12} className="spin" />}
            </div>

            {targetKind === "tmdl" && (
              <input
                className="text-input"
                value={tmdlPath}
                onChange={(e) => {
                  setTmdlPath(e.target.value);
                  invalidatePreview();
                }}
                placeholder="/path/to/MyProject.SemanticModel"
              />
            )}

            {measures.length > 0 && (
              <div style={{ display: "flex", flexDirection: "column", gap: 3 }}>
                <label style={{ fontSize: 11, fontWeight: 700, color: "var(--text-muted)" }}>
                  SELECT EXISTING MEASURE ({measures.length})
                </label>
                <select
                  className="select-input"
                  value={
                    measures.some((m) => m.table_name === tableName && m.name === measureName)
                      ? `${tableName}::${measureName}`
                      : "::"
                  }
                  onChange={(e) => {
                    const val = e.target.value;
                    if (val === "::") {
                      setMeasureName("");
                      setNewName("");
                      setExpression("");
                      setDescription("");
                      setFormatString("");
                      setDisplayFolder("");
                      setIsHidden(false);
                      setHydratedBaseline(null);
                      invalidatePreview();
                      setError(null);
                      return;
                    }
                    const sep = val.indexOf("::");
                    const t = sep >= 0 ? val.slice(0, sep) : "";
                    const n = sep >= 0 ? val.slice(sep + 2) : val;
                    const found = measures.find((m) => m.table_name === t && m.name === n);
                    if (found) selectMeasure(found);
                  }}
                >
                  <option value="::">(Custom / New Measure)</option>
                  {measures.map((m) => (
                    <option key={`${m.table_name}::${m.name}`} value={`${m.table_name}::${m.name}`}>
                      {m.table_name} · [{m.name}]
                    </option>
                  ))}
                </select>
              </div>
            )}

            <div style={{ display: "grid", gridTemplateColumns: "1fr 1fr", gap: 8 }}>
              <div>
                <label style={{ fontSize: 11, fontWeight: 700, color: "var(--text-muted)" }}>TABLE</label>
                <input
                  className="text-input"
                  style={{ width: "100%" }}
                  value={tableName}
                  onChange={(e) => {
                    setTableName(e.target.value);
                    invalidatePreview();
                  }}
                  placeholder="FactSales"
                />
              </div>
              <div>
                <label style={{ fontSize: 11, fontWeight: 700, color: "var(--text-muted)" }}>MEASURE NAME</label>
                <input
                  className="text-input"
                  style={{ width: "100%" }}
                  value={measureName}
                  onChange={(e) => {
                    setMeasureName(e.target.value);
                    invalidatePreview();
                  }}
                  placeholder="Gross Margin %"
                />
              </div>
            </div>

            <div style={{ display: "grid", gridTemplateColumns: "1fr 1fr", gap: 8 }}>
              <div>
                <label style={{ fontSize: 11, fontWeight: 700, color: "var(--text-muted)" }}>FORMAT STRING</label>
                <input
                  className="text-input"
                  style={{ width: "100%" }}
                  value={formatString}
                  onChange={(e) => {
                    setFormatString(e.target.value);
                    invalidatePreview();
                  }}
                  placeholder="$#,0;($#,0);$0  or  0.0%"
                />
              </div>
              <div>
                <label style={{ fontSize: 11, fontWeight: 700, color: "var(--text-muted)" }}>DISPLAY FOLDER</label>
                <input
                  className="text-input"
                  style={{ width: "100%" }}
                  value={displayFolder}
                  onChange={(e) => {
                    setDisplayFolder(e.target.value);
                    invalidatePreview();
                  }}
                  placeholder="KPIs\Profitability"
                />
              </div>
            </div>

            <div>
              <label style={{ fontSize: 11, fontWeight: 700, color: "var(--text-muted)" }}>DESCRIPTION</label>
              <input
                className="text-input"
                style={{ width: "100%" }}
                value={description}
                onChange={(e) => {
                  setDescription(e.target.value);
                  invalidatePreview();
                }}
                placeholder="Business definition shown in Power BI tooltips & E2E Lineage"
              />
            </div>

            <div style={{ display: "flex", alignItems: "center", justifyContent: "space-between" }}>
              <label style={{ fontSize: 11, fontWeight: 700, color: "var(--text-muted)" }}>
                DAX EXPRESSION
              </label>
              <div style={{ display: "flex", alignItems: "center", gap: 8 }}>
                <label style={{ fontSize: 11.5, display: "inline-flex", alignItems: "center", gap: 4 }}>
                  <input
                    type="checkbox"
                    checked={isHidden}
                    onChange={(e) => {
                      setIsHidden(e.target.checked);
                      invalidatePreview();
                    }}
                  />
                  Hidden
                </label>
                <button type="button" className="btn" style={{ height: 24, fontSize: 11 }} onClick={() => void handleFormatDax()}>
                  <Sparkles size={11} /> Format DAX
                </button>
              </div>
            </div>
            <textarea
              className="text-input"
              style={{
                width: "100%",
                minHeight: 165,
                fontFamily: "var(--font-mono)",
                fontSize: 12,
                lineHeight: 1.5,
                padding: 10,
                resize: "vertical",
              }}
              value={expression}
              onChange={(e) => {
                setExpression(e.target.value);
                invalidatePreview();
              }}
              placeholder="DIVIDE([Net Revenue] - [COGS], [Net Revenue])"
            />

            {error && (
              <div
                style={{
                  padding: "8px 10px",
                  borderRadius: 6,
                  border: "1px solid var(--accent-red)",
                  background: "rgba(220, 38, 38, 0.08)",
                  color: "var(--accent-red)",
                  fontSize: 12,
                  display: "flex",
                  alignItems: "center",
                  justifyContent: "space-between",
                  gap: 8,
                }}
              >
                <span>{error}</span>
                {hydrationFailed && (
                  <button
                    type="button"
                    className="btn"
                    style={{ height: 24, fontSize: 11, flexShrink: 0 }}
                    onClick={() => setSchemaReloadNonce((n) => n + 1)}
                  >
                    <RefreshCw size={11} /> Retry Load
                  </button>
                )}
              </div>
            )}

            <div style={{ display: "flex", gap: 8, marginTop: "auto" }}>
              <button
                type="button"
                className="btn btn-primary"
                onClick={() => void handlePreview()}
                disabled={
                  loadingSchema ||
                  busy ||
                  (hydrationFailed && Boolean(initialMeasure)) ||
                  !tableName.trim() ||
                  !measureName.trim() ||
                  !expression.trim()
                }
              >
                {busy || loadingSchema ? <RefreshCw size={12} className="spin" /> : <Eye size={12} />}
                {loadingSchema ? "Loading Schema..." : "Preview Diff & BPA Pre-Check"}
              </button>
              <button
                type="button"
                className="btn"
                style={{
                  borderColor: "var(--accent-green)",
                  color: "var(--accent-green)",
                  fontWeight: 700,
                }}
                onClick={() => void handleApply()}
                disabled={!frozenPreview || applying || loadingSchema}
                title="Preview diff & BPA pre-check before saving or deploying"
              >
                {applying ? <RefreshCw size={12} className="spin" /> : <CheckCircle2 size={12} />}
                {targetKind === "tmdl" ? "Save Atomically to TMDL" : "Deploy via TMSL (XMLA)"}
              </button>
            </div>
          </div>

          {/* Right: Visual Diff + Automatic 36-Rule BPA Pre-Check */}
          <div
            style={{
              border: "1px solid var(--border)",
              borderRadius: 8,
              background: "var(--bg-elevated)",
              padding: 12,
              display: "flex",
              flexDirection: "column",
              gap: 10,
              minHeight: 420,
            }}
          >
            {!preview ? (
              <div style={{ margin: "auto", textAlign: "center", color: "var(--text-secondary)", maxWidth: 340 }}>
                <ShieldCheck size={28} style={{ color: "var(--accent-sql)", marginBottom: 8 }} />
                <div style={{ fontWeight: 700, fontSize: 13, color: "var(--text-primary)" }}>
                  Safe Diff &amp; 36-Rule BPA Pre-Check
                </div>
                <div style={{ fontSize: 11.5, marginTop: 4, lineHeight: 1.5 }}>
                  Click <strong>Preview Diff &amp; BPA Pre-Check</strong> to inspect exact before/after changes,
                  verify Best Practice Analyzer health impact, and generate the TMSL <code>createOrReplace</code> payload
                  before writing to disk or deploying live.
                </div>
              </div>
            ) : (
              <>
                <div style={{ display: "flex", alignItems: "center", justifyContent: "space-between", flexWrap: "wrap", gap: 6 }}>
                  <div>
                    <div style={{ fontSize: 11, fontWeight: 700, color: "var(--text-muted)" }}>TARGET</div>
                    <div style={{ fontSize: 12, fontWeight: 600, wordBreak: "break-all" }}>
                      {preview.target_location}
                    </div>
                  </div>
                  <div
                    style={{
                      padding: "6px 10px",
                      borderRadius: 7,
                      border: "1px solid var(--border)",
                      background: "var(--bg-surface)",
                      fontSize: 12,
                      fontWeight: 700,
                    }}
                  >
                    BPA Health: {preview.bpa_before_score} →{" "}
                    <span
                      style={{
                        color:
                          bpaDelta > 0
                            ? "var(--accent-green)"
                            : bpaDelta < 0
                            ? "var(--accent-red)"
                            : "var(--text-primary)",
                      }}
                    >
                      {preview.bpa_after_score}/100
                    </span>
                  </div>
                </div>

                {preview.bpa_new_findings.length > 0 && (
                  <div
                    style={{
                      padding: 8,
                      borderRadius: 6,
                      border: "1px solid var(--accent-warn)",
                      background: "rgba(245, 158, 11, 0.08)",
                      fontSize: 11.5,
                    }}
                  >
                    <div style={{ fontWeight: 700, color: "var(--accent-warn)", display: "flex", alignItems: "center", gap: 4 }}>
                      <AlertTriangle size={12} /> {preview.bpa_new_findings.length} New BPA Finding(s) Introduced
                    </div>
                    {preview.bpa_new_findings.slice(0, 5).map((f, i) => (
                      <div key={i} style={{ marginTop: 3 }}>
                        <code>{f.rule_id}</code>: {f.message}
                      </div>
                    ))}
                  </div>
                )}

                {preview.bpa_resolved_findings.length > 0 && (
                  <div
                    style={{
                      padding: 8,
                      borderRadius: 6,
                      border: "1px solid var(--accent-green)",
                      background: "rgba(22, 163, 74, 0.08)",
                      fontSize: 11.5,
                      color: "var(--accent-green)",
                    }}
                  >
                    <strong>Resolved {preview.bpa_resolved_findings.length} BPA Finding(s):</strong>{" "}
                    {preview.bpa_resolved_findings.map((f) => f.rule_id).join(", ")}
                  </div>
                )}

                <div style={{ fontSize: 11, fontWeight: 700, color: "var(--text-muted)" }}>VISUAL DIFF</div>
                <pre
                  style={{
                    margin: 0,
                    padding: 10,
                    borderRadius: 6,
                    border: "1px solid var(--border)",
                    background: "var(--bg-surface)",
                    fontFamily: "var(--font-mono)",
                    fontSize: 11,
                    lineHeight: 1.5,
                    overflow: "auto",
                    maxHeight: preview.tmsl_payload ? 190 : 320,
                  }}
                >
                  {preview.unified_diff.split("\n").map((line, idx) => (
                    <div
                      key={idx}
                      style={{
                        color: line.startsWith("+")
                          ? "var(--accent-green)"
                          : line.startsWith("-")
                          ? "var(--accent-red)"
                          : "var(--text-primary)",
                      }}
                    >
                      {line}
                    </div>
                  ))}
                </pre>

                {preview.tmsl_payload && (
                  <>
                    <div style={{ fontSize: 11, fontWeight: 700, color: "var(--text-muted)" }}>
                      TMSL createOrReplace PAYLOAD
                    </div>
                    <pre
                      style={{
                        margin: 0,
                        padding: 10,
                        borderRadius: 6,
                        border: "1px solid var(--border)",
                        background: "var(--bg-surface)",
                        fontFamily: "var(--font-mono)",
                        fontSize: 10.5,
                        lineHeight: 1.45,
                        overflow: "auto",
                        maxHeight: 170,
                      }}
                    >
                      {preview.tmsl_payload}
                    </pre>
                  </>
                )}
              </>
            )}
          </div>
        </div>
      </div>
    </div>
  );
};
