import React, { useState } from "react";
import { invoke } from "@tauri-apps/api/core";
import { open } from "@tauri-apps/plugin-dialog";
import { ConnectionProfile, EngineKind, AuthMode, LocalPbiInstance } from "../types";

interface Props {
  initial?: ConnectionProfile | null;
  existingGroups?: string[];
  existingConnections?: ConnectionProfile[];
  onSave: (profile: ConnectionProfile, clearSecrets?: boolean) => Promise<void>;
  onSaveMany?: (profiles: ConnectionProfile[]) => Promise<void>;
  onClose: () => void;
}

function defaultAuthForEngine(engine: EngineKind): AuthMode {
  switch (engine) {
    case "fabric":
    case "power_bi":
      return "entra_sso";
    case "athena":
      return "aws_profile";
    case "snowflake":
    case "databricks":
      return "pat";
    case "bigquery":
      return "gcloud_cli";
    case "duckdb":
    case "sqlite":
      return "local_file";
    case "trino":
      return "none";
    default:
      return "sql_auth";
  }
}

function defaultPortForEngine(engine: EngineKind): number {
  switch (engine) {
    case "postgres":
      return 5432;
    case "mysql":
      return 3306;
    case "clickhouse":
      return 8443;
    case "trino":
      return 8080;
    case "bigquery":
    case "power_bi":
      return 443;
    case "duckdb":
    case "sqlite":
      return 0;
    default:
      return 1433;
  }
}

interface PbiWorkspaceOption {
  id: string;
  name: string;
  is_on_dedicated_capacity: boolean;
  tenant_id?: string;
  user_principal_name?: string;
}

interface FabricWorkspaceChoice {
  id: string;
  display_name: string;
}

const workspaceId = /^[0-9a-f]{8}-(?:[0-9a-f]{4}-){3}[0-9a-f]{12}$/i;

function normalizePbiHost(raw: string): string {
  const trimmed = raw.trim();
  const prefix = /^powerbi:\/\/api\.powerbi\.com\/v1\.0\/myorg\//i;
  const stripped = trimmed.replace(prefix, "").replace(/\/+$/, "");
  try {
    return decodeURIComponent(stripped).trim().toLowerCase();
  } catch {
    return stripped.trim().toLowerCase();
  }
}

function newProfileId(): string {
  if (typeof crypto !== "undefined" && typeof crypto.randomUUID === "function") {
    return crypto.randomUUID();
  }
  return `conn-${Date.now()}-${Math.random().toString(36).slice(2, 10)}`;
}

function emptyProfile(engine: EngineKind = "fabric"): ConnectionProfile {
  return {
    id: newProfileId(),
    name: "",
    group: "",
    engine,
    auth_mode: defaultAuthForEngine(engine),
    host: engine === "postgres" || engine === "mysql" || engine === "clickhouse" || engine === "trino" ? "localhost" : "",
    port: defaultPortForEngine(engine),
    database:
      engine === "athena"
        ? "default"
        : engine === "postgres"
        ? "postgres"
        : engine === "clickhouse"
        ? "default"
        : "",
    username: engine === "postgres" ? "postgres" : engine === "mysql" ? "root" : engine === "clickhouse" ? "default" : "",
    password: "",
    access_token: "",
    trust_server_certificate: engine === "sql_server",
    aws_profile: "default",
    aws_region: "ap-southeast-2",
    catalog:
      engine === "athena"
        ? "AwsDataCatalog"
        : engine === "databricks"
        ? "main"
        : engine === "trino"
        ? "memory"
        : "",
    workgroup: "primary",
    s3_output_location: "",
    result_fetcher: "Auto",
    account: "",
    warehouse: "",
    role: "",
    schema_name: engine === "snowflake" ? "PUBLIC" : engine === "databricks" ? "default" : "",
    http_path: "",
    tenant_id: "",
    aws_sso_start_url: "",
    aws_sso_region: "ap-southeast-2",
    aws_sso_account_id: "",
    aws_sso_role_name: "",
    file_path: engine === "duckdb" || engine === "sqlite" ? ":memory:" : "",
    project_id: "",
    location: "",
    service_account_json: "",
    google_client_id: "",
    google_client_secret: "",
    ssl_mode: "prefer",
    ssh_enabled: false,
    ssh_host: "",
    ssh_port: 22,
    ssh_user: "",
    ssh_password: "",
    ssh_key_path: "",
    ssh_passphrase: "",
  };
}

export const ConnectionModal: React.FC<Props> = ({
  initial,
  existingGroups = [],
  existingConnections = [],
  onSave,
  onSaveMany,
  onClose,
}) => {
  const [form, setForm] = useState<ConnectionProfile>(
    initial ? { ...emptyProfile(initial.engine), ...initial } : emptyProfile("fabric")
  );
  const [testing, setTesting] = useState(false);
  const [testMsg, setTestMsg] = useState<{ ok: boolean; text: string } | null>(null);
  const [saving, setSaving] = useState(false);
  const [clearSecrets, setClearSecrets] = useState(false);
  const [localInstances, setLocalInstances] = useState<LocalPbiInstance[]>([]);
  const [pbiWorkspaces, setPbiWorkspaces] = useState<PbiWorkspaceOption[]>([]);
  const [selectedWsIds, setSelectedWsIds] = useState<Set<string>>(new Set());
  const [wsSearch, setWsSearch] = useState("");
  const [pbiModels, setPbiModels] = useState<string[]>([]);
  const [browsingPbi, setBrowsingPbi] = useState(false);
  const [fabricChoices, setFabricChoices] = useState<{ account: string; rows: FabricWorkspaceChoice[] }>();
  const [loadingFabric, setLoadingFabric] = useState(false);
  const account = JSON.stringify([form.engine, form.auth_mode, form.group, form.username, form.tenant_id]);
  const choices = fabricChoices?.account === account ? fabricChoices.rows : [];
  const browseFabric = async () => {
    setLoadingFabric(true);
    setTestMsg(null);
    try {
      const rows = await invoke<FabricWorkspaceChoice[]>("list_fabric_workspace_choices", { profile: form });
      setFabricChoices({ account, rows });
      if (!rows.length) setTestMsg({ ok: false, text: "No Fabric workspaces are visible to this account." });
    } catch (e) {
      setTestMsg({ ok: false, text: String(e) });
    } finally {
      setLoadingFabric(false);
    }
  };
  const [signingIn, setSigningIn] = useState(false);

  const handleBrowserSignIn = async () => {
    setSigningIn(true);
    setTestMsg(null);
    try {
      let msg: string;
      if (form.auth_mode === "entra_sso") {
        msg = await invoke<string>("entra_sso_login", { profile: form });
      } else if (form.auth_mode === "azure_cli") {
        msg = await invoke<string>("azure_cli_login");
      } else if (form.auth_mode === "aws_sso") {
        msg = await invoke<string>("aws_native_sso_login", { profile: form });
      } else if (form.auth_mode === "aws_profile") {
        msg = await invoke<string>("aws_sso_login", { awsProfile: form.aws_profile || "default" });
      } else if (form.auth_mode === "google_sso") {
        msg = await invoke<string>("google_sso_login", { profile: form });
      } else if (form.auth_mode === "external_browser") {
        msg = await invoke<string>("test_connection", { profile: form });
      } else {
        return;
      }
      setTestMsg({ ok: true, text: msg });
    } catch (e) {
      setTestMsg({ ok: false, text: String(e) });
    } finally {
      setSigningIn(false);
    }
  };

  const handleBrowsePbiWorkspaces = async () => {
    setBrowsingPbi(true);
    setTestMsg(null);
    try {
      const probeProfile: ConnectionProfile = {
        ...form,
        id: initial ? form.id : "",
      };
      const list = await invoke<PbiWorkspaceOption[]>("dax_list_workspaces", { profile: probeProfile });
      setPbiWorkspaces(list);
      setSelectedWsIds(new Set());
      setWsSearch("");
      const discoveredTid = list.find((w) => w.tenant_id)?.tenant_id || "";
      const discoveredUpn = list.find((w) => w.user_principal_name)?.user_principal_name || "";
      if (discoveredTid || discoveredUpn) {
        setForm((f) => ({
          ...f,
          tenant_id: f.tenant_id.trim() ? f.tenant_id : discoveredTid,
          username: f.username.trim() ? f.username : discoveredUpn,
        }));
      }
      if (list.length === 0) {
        setTestMsg({
          ok: false,
          text: "Signed in, but no Power BI / Fabric workspaces were returned for this account.",
        });
      } else {
        const capCount = list.filter((w) => w.is_on_dedicated_capacity).length;
        setTestMsg({
          ok: true,
          text: `Signed in! Found ${list.length} workspace(s) (${capCount} Fabric/Premium XMLA, ${list.length - capCount} Power BI Pro). Click one or tick multiple to connect all at once.`,
        });
      }
    } catch (e) {
      setTestMsg({ ok: false, text: String(e) });
    } finally {
      setBrowsingPbi(false);
    }
  };

  const handleSelectPbiWorkspace = async (workspace: PbiWorkspaceOption) => {
    const wsName = workspace.name;
    const changed = form.warehouse ? form.warehouse !== workspace.id : normalizePbiHost(form.host) !== normalizePbiHost(wsName);
    const nextForm: ConnectionProfile = {
      ...form,
      host: wsName,
      warehouse: workspace.id,
      database: changed ? "" : form.database,
      catalog: changed ? "" : form.catalog,
      name: form.name.trim() ? form.name : wsName,
    };
    setForm(nextForm);
    setPbiModels([]);
    if (!wsName) return;
    setBrowsingPbi(true);
    try {
      const models = await invoke<string[]>("list_databases", { profile: nextForm });
      setPbiModels(models);
      if (models.length === 1 && !nextForm.database.trim()) {
        setForm((f) => f.warehouse === workspace.id && !f.database ? { ...f, database: models[0] } : f);
      }
    } catch (e) {
      setTestMsg({ ok: false, text: String(e) });
    } finally {
      setBrowsingPbi(false);
    }
  };

  const setEngine = (engine: EngineKind) => {
    const fresh = emptyProfile(engine);
    setForm((f) => ({
      ...fresh,
      id: f.id,
      name: f.name,
      group: f.group || "",
    }));
    setTestMsg(null);
  };

  const handleBrowseDbFile = async (ext: string[]) => {
    const picked = await open({
      multiple: false,
      filters: [{ name: "Database Files", extensions: ext }],
    });
    if (picked && typeof picked === "string") {
      setForm((f) => ({ ...f, file_path: picked }));
    }
  };

  const handleTest = async () => {
    setTesting(true);
    setTestMsg(null);
    try {
      const msg = await invoke<string>("test_connection", { profile: form });
      setTestMsg({ ok: true, text: msg });
    } catch (e) {
      setTestMsg({ ok: false, text: String(e) });
    } finally {
      setTesting(false);
    }
  };

  const handleBulkSavePbiWorkspaces = async () => {
    if (!onSaveMany || selectedWsIds.size === 0) return;
    setSaving(true);
    setTestMsg(null);
    try {
      const existingByKey = new Map<string, ConnectionProfile>();
      for (const c of existingConnections) {
        if (c.engine !== "power_bi") continue;
        const nh = normalizePbiHost(c.host);
        if (nh) existingByKey.set(nh, c);
        const wid = (c.warehouse || "").trim().toLowerCase();
        if (wid) existingByKey.set(wid, c);
      }
      const chosen = pbiWorkspaces.filter((w) => selectedWsIds.has(w.id));
      const batch: ConnectionProfile[] = chosen.map((w) => {
        const prev =
          existingByKey.get(w.id.trim().toLowerCase()) ||
          existingByKey.get(normalizePbiHost(w.name));
        const grp = form.group?.trim() || prev?.group || "";
        return {
          ...emptyProfile("power_bi"),
          ...(prev || {}),
          id: prev ? prev.id : newProfileId(),
          name: prev ? prev.name : w.name,
          group: grp,
          engine: "power_bi",
          auth_mode: form.auth_mode,
          host: w.name,
          warehouse: w.id || prev?.warehouse || "",
          username: form.username.trim() || w.user_principal_name || prev?.username || "",
          tenant_id: form.tenant_id.trim() || w.tenant_id || prev?.tenant_id || "",
          access_token: form.access_token.trim() || prev?.access_token || "",
        };
      });
      await onSaveMany(batch);
      onClose();
    } catch (e) {
      setTestMsg({ ok: false, text: String(e) });
    } finally {
      setSaving(false);
    }
  };

  const handleSave = async () => {
    if (form.engine === "fabric" && form.warehouse.trim() && !workspaceId.test(form.warehouse.trim())) {
      setTestMsg({ ok: false, text: "Choose a Fabric workspace, enter its GUID or leave the field blank for automatic matching." });
      return;
    }
    if (!form.name.trim()) {
      setTestMsg({ ok: false, text: "Please enter a connection name." });
      return;
    }
    setSaving(true);
    try {
      await onSave(form.engine === "fabric" ? { ...form, warehouse: form.warehouse.trim() } : form, clearSecrets);
      onClose();
    } catch (e) {
      setTestMsg({ ok: false, text: String(e) });
    } finally {
      setSaving(false);
    }
  };

  const isMssql = form.engine === "fabric" || form.engine === "sql_server";

  return (
    <div className="modal-backdrop" onClick={onClose}>
      <div className="modal" onClick={(e) => e.stopPropagation()}>
        <h3>{initial ? "Edit Connection" : "New Connection"}</h3>

        <div className="form-grid">
          <div className="form-field">
            <label>Connection Name</label>
            <input
              className="text-input"
              placeholder="e.g. Prod Fabric, Local DuckDB, Analytics Postgres"
              value={form.name}
              onChange={(e) => setForm({ ...form, name: e.target.value })}
            />
          </div>

          <div className="form-field">
            <label>Folder / Client Group (optional)</label>
            <input
              className="text-input"
              list="conn-groups-list"
              placeholder="e.g. Contoso, Production, Internal"
              value={form.group || ""}
              onChange={(e) => setForm({ ...form, group: e.target.value })}
            />
            {existingGroups.length > 0 && (
              <datalist id="conn-groups-list">
                {existingGroups.map((g) => (
                  <option key={g} value={g} />
                ))}
              </datalist>
            )}
          </div>

          <div className="form-field">
            <label>Engine (13 Native Engines — SQL + DAX)</label>
            <select
              className="select-input"
              value={form.engine}
              onChange={(e) => setEngine(e.target.value as EngineKind)}
            >
              <optgroup label="Semantic Models &amp; DAX">
                <option value="power_bi">Power BI / Fabric Semantic Model (DAX · XMLA · VertiPaq)</option>
              </optgroup>
              <optgroup label="Cloud Data Warehouses & Lakehouses">
                <option value="fabric">Microsoft Fabric Lakehouse / DW</option>
                <option value="athena">Amazon Athena (Rust Arrow/S3)</option>
                <option value="snowflake">Snowflake (SQL REST + SSO)</option>
                <option value="databricks">Databricks SQL (Unity Catalog)</option>
                <option value="bigquery">Google BigQuery</option>
                <option value="trino">Trino / Starburst</option>
                <option value="clickhouse">ClickHouse</option>
              </optgroup>
              <optgroup label="Relational Databases">
                <option value="sql_server">SQL Server / Azure SQL</option>
                <option value="postgres">PostgreSQL / Redshift / Supabase</option>
                <option value="mysql">MySQL / MariaDB / Aurora</option>
              </optgroup>
              <optgroup label="Embedded / Local Analytics">
                <option value="duckdb">DuckDB / MotherDuck (Parquet, CSV, .duckdb)</option>
                <option value="sqlite">SQLite (.sqlite / .db)</option>
              </optgroup>
            </select>
          </div>

          <div className="form-field">
            <label>Authentication</label>
            {form.engine === "athena" ? (
              <select
                className="select-input"
                value={form.auth_mode}
                onChange={(e) => setForm({ ...form, auth_mode: e.target.value as AuthMode })}
              >
                <option value="aws_sso">AWS IAM Identity Center — Native Browser SSO</option>
                <option value="aws_profile">AWS CLI Profile (~/.aws / SSO)</option>
                <option value="aws_keys">Explicit Access Key &amp; Secret</option>
              </select>
            ) : form.engine === "snowflake" ? (
              <select
                className="select-input"
                value={form.auth_mode}
                onChange={(e) => setForm({ ...form, auth_mode: e.target.value as AuthMode })}
              >
                <option value="pat">Programmatic Access Token (PAT)</option>
                <option value="external_browser">External Browser SSO (Okta / Entra)</option>
                <option value="access_token">OAuth Bearer Token</option>
                <option value="sql_auth">Username &amp; Password</option>
              </select>
            ) : form.engine === "databricks" ? (
              <select
                className="select-input"
                value={form.auth_mode}
                onChange={(e) => setForm({ ...form, auth_mode: e.target.value as AuthMode })}
              >
                <option value="pat">Personal Access Token (PAT)</option>
                <option value="entra_sso">Microsoft Entra ID — Browser SSO (MFA)</option>
                <option value="databricks_cli">Databricks CLI OAuth (`databricks auth login`)</option>
                <option value="azure_cli">Azure CLI (`az login`)</option>
              </select>
            ) : form.engine === "bigquery" ? (
              <select
                className="select-input"
                value={form.auth_mode}
                onChange={(e) => setForm({ ...form, auth_mode: e.target.value as AuthMode })}
              >
                <option value="gcloud_cli">Google Cloud CLI (ADC / `gcloud auth`)</option>
                <option value="service_account">Service Account JSON Key (Keychain)</option>
                <option value="google_sso">Google OAuth2 Browser SSO (PKCE)</option>
                <option value="access_token">Raw OAuth Bearer Token</option>
              </select>
            ) : form.engine === "duckdb" ? (
              <select
                className="select-input"
                value={form.auth_mode}
                onChange={(e) => setForm({ ...form, auth_mode: e.target.value as AuthMode })}
              >
                <option value="local_file">Local File (.duckdb / :memory: / Parquet)</option>
                <option value="mother_duck">MotherDuck Cloud (Token)</option>
              </select>
            ) : form.engine === "sqlite" ? (
              <select
                className="select-input"
                value={form.auth_mode}
                onChange={(e) => setForm({ ...form, auth_mode: e.target.value as AuthMode })}
              >
                <option value="local_file">Local SQLite File (.sqlite / .db / :memory:)</option>
              </select>
            ) : form.engine === "postgres" || form.engine === "mysql" || form.engine === "clickhouse" ? (
              <select
                className="select-input"
                value={form.auth_mode}
                onChange={(e) => setForm({ ...form, auth_mode: e.target.value as AuthMode })}
              >
                <option value="sql_auth">Username &amp; Password (Keychain)</option>
                <option value="access_token">Token / API Key</option>
              </select>
            ) : form.engine === "trino" ? (
              <select
                className="select-input"
                value={form.auth_mode}
                onChange={(e) => setForm({ ...form, auth_mode: e.target.value as AuthMode })}
              >
                <option value="none">No Auth / X-Trino-User (Local / Internal)</option>
                <option value="sql_auth">Basic Auth (Username &amp; Password)</option>
                <option value="access_token">OAuth / JWT Bearer Token</option>
              </select>
            ) : form.engine === "power_bi" ? (
              <select
                className="select-input"
                value={form.auth_mode}
                onChange={(e) => {
                  const nextAuth = e.target.value as AuthMode;
                  setForm((f) => ({
                    ...f,
                    auth_mode: nextAuth,
                    port: nextAuth === "local_desktop" ? 0 : 443,
                  }));
                }}
              >
                <option value="entra_sso">Microsoft Entra ID — Browser SSO (MFA)</option>
                <option value="azure_cli">Azure CLI (az login)</option>
                <option value="access_token">Raw Power BI / XMLA Bearer Token</option>
                <option value="local_desktop">Local Power BI Desktop (msmdsrv.exe TCP · Windows)</option>
              </select>
            ) : (
              <select
                className="select-input"
                value={form.auth_mode}
                onChange={(e) => setForm({ ...form, auth_mode: e.target.value as AuthMode })}
              >
                <option value="entra_sso">Microsoft Entra ID — Browser SSO (MFA)</option>
                <option value="azure_cli">Microsoft Entra ID (Azure CLI `az login`)</option>
                <option value="sql_auth">SQL Server Login (User / Password)</option>
                <option value="access_token">Raw Entra ID Access Token</option>
              </select>
            )}
          </div>

          {form.engine === "power_bi" && (
            <>
              <div
                className="form-field full"
                style={{
                  display: "block",
                  padding: "9px 11px",
                  borderRadius: 6,
                  background: "var(--bg-elevated)",
                  border: "1px solid var(--border)",
                  fontSize: 11.5,
                  color: "var(--text-secondary)",
                  lineHeight: 1.5,
                }}
              >
                <div>
                  <strong style={{ color: "var(--text-primary)" }}>Fabric / Premium / PPU:</strong> Full XMLA endpoint
                  (Server Timings, Query Plans, VertiPaq byte metrics &amp; ClearCache).
                </div>
                <div style={{ marginTop: 3 }}>
                  <strong style={{ color: "var(--text-primary)" }}>Power BI Pro:</strong> Automatically routes to Power BI REST (
                  <code>executeQueries</code> + <code>INFO.VIEW.*()</code>) — no XMLA endpoint required.
                </div>
              </div>
              {form.auth_mode === "local_desktop" ? (
                <>
                  <div className="form-field full">
                    <div style={{ display: "flex", justifyContent: "space-between", alignItems: "center" }}>
                      <label>Local Power BI Desktop Host &amp; Port (Windows only)</label>
                      <button
                        type="button"
                        className="btn"
                        style={{ height: 24, fontSize: 11 }}
                        onClick={async () => {
                          try {
                            const found = await invoke<LocalPbiInstance[]>("dax_discover_local");
                            setLocalInstances(found);
                            if (found.length > 0) {
                              setForm((f) => ({
                                ...f,
                                host: `127.0.0.1:${found[0].port}`,
                                port: found[0].port,
                                database: found[0].database_name || f.database,
                              }));
                              setTestMsg({
                                ok: true,
                                text: `Detected ${found.length} running local Power BI Desktop instance(s).`,
                              });
                            } else {
                              setTestMsg({
                                ok: false,
                                text: "No local Power BI Desktop instances detected. Open a .pbix/.pbip on Windows first or enter 127.0.0.1:<port>.",
                              });
                            }
                          } catch (e) {
                            setTestMsg({ ok: false, text: String(e) });
                          }
                        }}
                      >
                        Detect Local PBI Desktop
                      </button>
                    </div>
                    <input
                      className="text-input"
                      placeholder="127.0.0.1:54321"
                      value={form.host}
                      onChange={(e) => setForm({ ...form, host: e.target.value })}
                    />
                    {localInstances.length > 1 && (
                      <select
                        className="select-input"
                        style={{ marginTop: 6 }}
                        value={form.port}
                        onChange={(e) => {
                          const p = Number(e.target.value);
                          const chosen = localInstances.find((x) => x.port === p);
                          if (p > 0) {
                            setForm((f) => ({
                              ...f,
                              host: `127.0.0.1:${p}`,
                              port: p,
                              database: chosen?.database_name || f.database,
                            }));
                          }
                        }}
                      >
                        {localInstances.map((inst) => (
                          <option key={inst.port} value={inst.port}>
                            {inst.instance_name}
                          </option>
                        ))}
                      </select>
                    )}
                  </div>
                </>
              ) : (
                <>
                  <div className="form-field full">
                    <div style={{ display: "flex", justifyContent: "space-between", alignItems: "center", gap: 8 }}>
                      <label>Workspace Name, GUID, or XMLA Endpoint (powerbi://... or asazure://...)</label>
                      <button
                        type="button"
                        className="btn"
                        style={{ height: 24, fontSize: 11, flexShrink: 0 }}
                        disabled={browsingPbi}
                        onClick={() => void handleBrowsePbiWorkspaces()}
                        title="Sign in via Entra SSO / Azure CLI and list your Power BI & Fabric workspaces"
                      >
                        {browsingPbi
                          ? "Signing in..."
                          : form.auth_mode === "entra_sso"
                          ? "Sign in & Browse Workspaces"
                          : "Browse Workspaces"}
                      </button>
                    </div>
                    <input
                      className="text-input"
                      placeholder="powerbi://api.powerbi.com/v1.0/myorg/MyWorkspace  or  My Workspace"
                      value={form.host}
                      onChange={(e) => {
                        setPbiModels([]);
                        setForm({ ...form, host: e.target.value, warehouse: "", catalog: "" });
                      }}
                    />
                    {pbiWorkspaces.length > 0 && (() => {
                      const existingHosts = new Set<string>();
                      for (const c of existingConnections) {
                        if (c.engine !== "power_bi") continue;
                        const nh = normalizePbiHost(c.host);
                        if (nh) existingHosts.add(nh);
                        const wid = (c.warehouse || "").trim().toLowerCase();
                        if (wid) existingHosts.add(wid);
                      }
                      const q = wsSearch.trim().toLowerCase();
                      const filteredWs = q
                        ? pbiWorkspaces.filter((w) => w.name.toLowerCase().includes(q))
                        : pbiWorkspaces;
                      const capWs = pbiWorkspaces.filter((w) => w.is_on_dedicated_capacity);
                      return (
                        <div
                          style={{
                            marginTop: 8,
                            border: "1px solid var(--border-strong)",
                            borderRadius: 7,
                            background: "var(--bg-surface)",
                            padding: 8,
                            display: "flex",
                            flexDirection: "column",
                            gap: 6,
                          }}
                        >
                          <div style={{ display: "flex", alignItems: "center", justifyContent: "space-between", gap: 6, flexWrap: "wrap" }}>
                            <span style={{ fontSize: 11, fontWeight: 700, color: "var(--text-primary)" }}>
                              Discovered Workspaces ({pbiWorkspaces.length})
                            </span>
                            {onSaveMany && !initial && (
                              <div style={{ display: "flex", alignItems: "center", gap: 4, flexWrap: "wrap" }}>
                                <button
                                  type="button"
                                  className="btn"
                                  style={{ height: 22, fontSize: 10.5, padding: "0 7px" }}
                                  onClick={() => setSelectedWsIds(new Set(pbiWorkspaces.map((w) => w.id)))}
                                >
                                  Select All ({pbiWorkspaces.length})
                                </button>
                                {capWs.length > 0 && capWs.length < pbiWorkspaces.length && (
                                  <button
                                    type="button"
                                    className="btn"
                                    style={{ height: 22, fontSize: 10.5, padding: "0 7px" }}
                                    onClick={() => setSelectedWsIds(new Set(capWs.map((w) => w.id)))}
                                    title="Select only Fabric / Premium XMLA-enabled workspaces"
                                  >
                                    Fabric/Premium ({capWs.length})
                                  </button>
                                )}
                                {selectedWsIds.size > 0 && (
                                  <button
                                    type="button"
                                    className="btn btn-ghost"
                                    style={{ height: 22, fontSize: 10.5, padding: "0 6px" }}
                                    onClick={() => setSelectedWsIds(new Set())}
                                  >
                                    Clear
                                  </button>
                                )}
                              </div>
                            )}
                          </div>
                          {pbiWorkspaces.length >= 6 && (
                            <input
                              className="text-input"
                              style={{ height: 26, fontSize: 11.5 }}
                              placeholder={`Filter ${pbiWorkspaces.length} workspaces...`}
                              value={wsSearch}
                              onChange={(e) => setWsSearch(e.target.value)}
                            />
                          )}
                          <div style={{ maxHeight: 175, overflowY: "auto", display: "flex", flexDirection: "column", gap: 3 }}>
                            {filteredWs.map((w) => {
                              const checked = selectedWsIds.has(w.id);
                              const alreadySaved =
                                existingHosts.has(w.id.trim().toLowerCase()) ||
                                existingHosts.has(normalizePbiHost(w.name));
                              const isCurrent = form.warehouse ? form.warehouse === w.id : form.host === w.name;
                              return (
                                <div
                                  key={w.id}
                                  style={{
                                    display: "flex",
                                    alignItems: "center",
                                    gap: 7,
                                    padding: "4px 6px",
                                    borderRadius: 5,
                                    background: isCurrent || checked ? "var(--bg-hover)" : "transparent",
                                    fontSize: 11.5,
                                  }}
                                >
                                  {onSaveMany && !initial && (
                                    <input
                                      type="checkbox"
                                      checked={checked}
                                      onChange={(e) => {
                                        setSelectedWsIds((prev) => {
                                          const next = new Set(prev);
                                          if (e.target.checked) next.add(w.id);
                                          else next.delete(w.id);
                                          return next;
                                        });
                                      }}
                                      style={{ cursor: "pointer", flexShrink: 0 }}
                                    />
                                  )}
                                  <button
                                    type="button"
                                    onClick={() => void handleSelectPbiWorkspace(w)}
                                    style={{
                                      border: "none",
                                      background: "transparent",
                                      color: "var(--text-primary)",
                                      fontWeight: isCurrent ? 700 : 500,
                                      textAlign: "left",
                                      cursor: "pointer",
                                      padding: 0,
                                      flex: 1,
                                      minWidth: 0,
                                      overflow: "hidden",
                                      textOverflow: "ellipsis",
                                      whiteSpace: "nowrap",
                                    }}
                                    title={`Use "${w.name}" for single connection`}
                                  >
                                    {w.name}
                                  </button>
                                  {alreadySaved && (
                                    <span style={{ fontSize: 10, color: "var(--accent-green)", flexShrink: 0 }}>
                                      saved
                                    </span>
                                  )}
                                  <span
                                    style={{
                                      fontSize: 10,
                                      padding: "1px 5px",
                                      borderRadius: 4,
                                      border: "1px solid var(--border)",
                                      color: w.is_on_dedicated_capacity ? "var(--accent-fabric)" : "var(--text-muted)",
                                      flexShrink: 0,
                                    }}
                                  >
                                    {w.is_on_dedicated_capacity ? "XMLA" : "Pro"}
                                  </span>
                                </div>
                              );
                            })}
                          </div>
                          {onSaveMany && !initial && selectedWsIds.size > 0 && (
                            <div style={{ display: "flex", alignItems: "center", justifyContent: "space-between", gap: 8, paddingTop: 4, borderTop: "1px solid var(--border)" }}>
                              <span style={{ fontSize: 11, color: "var(--text-secondary)" }}>
                                {form.group?.trim()
                                  ? `Will add ${selectedWsIds.size} workspace(s) into folder "${form.group.trim()}"`
                                  : `Tip: set "Folder / Client Group" above to group all ${selectedWsIds.size} workspaces together`}
                              </span>
                              <button
                                type="button"
                                className="btn btn-primary"
                                style={{ height: 26, fontSize: 11.5, flexShrink: 0 }}
                                disabled={saving}
                                onClick={() => void handleBulkSavePbiWorkspaces()}
                              >
                                {saving ? "Connecting..." : `Connect Selected (${selectedWsIds.size})`}
                              </button>
                            </div>
                          )}
                        </div>
                      );
                    })()}
                  </div>
                  <div className="form-field">
                    <label>Semantic Model (Dataset Name)</label>
                    <input
                      className="text-input"
                      placeholder="Sales Semantic Model"
                      value={form.database}
                      onChange={(e) => setForm({ ...form, database: e.target.value })}
                    />
                    {pbiModels.length > 0 && (
                      <select
                        className="select-input"
                        style={{ marginTop: 6 }}
                        value={pbiModels.includes(form.database) ? form.database : ""}
                        onChange={(e) => setForm({ ...form, database: e.target.value })}
                      >
                        <option value="">Select semantic model ({pbiModels.length})...</option>
                        {pbiModels.map((m) => (
                          <option key={m} value={m}>
                            {m}
                          </option>
                        ))}
                      </select>
                    )}
                  </div>
                  <div className="form-field">
                    <label title="Optional dataset GUID to disambiguate duplicate semantic model names">
                      Dataset GUID (optional)
                    </label>
                    <input
                      className="text-input"
                      placeholder="xxxxxxxx-xxxx-xxxx-xxxx-xxxxxxxxxxxx"
                      value={form.catalog}
                      onChange={(e) => setForm({ ...form, catalog: e.target.value })}
                    />
                  </div>
                  {form.auth_mode === "entra_sso" && (
                    <>
                      <div className="form-field">
                        <label>Work Email / Login Hint (optional)</label>
                        <input
                          className="text-input"
                          placeholder="you@example.com"
                          value={form.username}
                          onChange={(e) => setForm({ ...form, username: e.target.value })}
                        />
                      </div>
                      <div className="form-field">
                        <label>Entra Tenant ID (optional)</label>
                        <input
                          className="text-input"
                          placeholder="organizations (auto) or tenant GUID"
                          value={form.tenant_id}
                          onChange={(e) => setForm({ ...form, tenant_id: e.target.value })}
                        />
                      </div>
                    </>
                  )}
                  {form.auth_mode === "access_token" && (
                    <div className="form-field full">
                      <label>Power BI / XMLA Bearer Token</label>
                      <input
                        className="text-input"
                        type="password"
                        value={form.access_token}
                        onChange={(e) => setForm({ ...form, access_token: e.target.value })}
                      />
                    </div>
                  )}
                </>
              )}
            </>
          )}

          {isMssql && (
            <>
              <div className="form-field full">
                <label>Server Hostname</label>
                <input
                  className="text-input"
                  placeholder="xxxx.datawarehouse.fabric.microsoft.com or localhost"
                  value={form.host}
                  onChange={(e) => setForm({ ...form, host: e.target.value, warehouse: "" })}
                />
              </div>

              <div className="form-field">
                <label>Database / Lakehouse</label>
                <input
                  className="text-input"
                  placeholder="AnalyticsLakehouse"
                  value={form.database}
                  onChange={(e) => setForm({ ...form, database: e.target.value })}
                />
              </div>

              <div className="form-field">
                <label>Port</label>
                <input
                  className="text-input"
                  type="number"
                  value={form.port}
                  onChange={(e) => setForm({ ...form, port: Number(e.target.value) || 1433 })}
                />
              </div>

              {form.engine === "fabric" && (
                <div className="form-field full">
                  <label htmlFor="fabric-workspace-id">Fabric workspace ID (optional)</label>
                  <div style={{ display: "flex", gap: 6 }}>
                    <input
                      id="fabric-workspace-id"
                      className="text-input"
                      value={form.warehouse}
                      placeholder="Automatic matching by SQL server and database"
                      onChange={(event) => setForm({ ...form, warehouse: event.target.value })}
                    />
                    {(form.auth_mode === "entra_sso" || form.auth_mode === "azure_cli" || form.auth_mode === "access_token") &&
                      <button type="button" className="btn" disabled={loadingFabric}
                        onClick={() => void browseFabric()}>
                        {loadingFabric ? "Loading…" : "Browse workspaces"}
                      </button>}
                  </div>
                  {choices.length > 0 && (
                    <select aria-label="Choose Fabric workspace" className="select-input"
                      value={form.warehouse}
                      onChange={(event) => setForm({ ...form, warehouse: event.target.value })}>
                      <option value="">Automatic matching</option>
                      {form.warehouse && !choices.some(ws => ws.id === form.warehouse) &&
                        <option disabled value={form.warehouse}>Current ID is absent from this account</option>}
                      {choices.map(ws => <option key={ws.id} value={ws.id}>{ws.display_name} · {ws.id}</option>)}
                    </select>
                  )}
                </div>
              )}

              {(form.auth_mode === "entra_sso" || form.auth_mode === "azure_cli") && (
                <div className="form-field full" style={{ display: "flex", flexDirection: "row", alignItems: "center", justifyContent: "space-between", gap: 8, padding: "8px 10px", borderRadius: 6, background: "var(--bg-elevated)", border: "1px solid var(--border)" }}>
                  <span style={{ fontSize: 11.5, color: "var(--text-secondary)" }}>
                    {form.auth_mode === "entra_sso"
                      ? "Opens your system browser for Microsoft Entra ID MFA sign-in (works before entering hostname)."
                      : "Opens your system browser via Azure CLI (`az login`) to refresh local Entra credentials."}
                  </span>
                  <button
                    type="button"
                    className="btn btn-primary"
                    style={{ height: 26, fontSize: 11.5, flexShrink: 0 }}
                    disabled={signingIn}
                    onClick={() => void handleBrowserSignIn()}
                  >
                    {signingIn
                      ? "Waiting for browser..."
                      : form.auth_mode === "entra_sso"
                      ? "Sign in with Microsoft"
                      : "Sign in via az login"}
                  </button>
                </div>
              )}

              {form.auth_mode === "entra_sso" && (
                <>
                  <div className="form-field">
                    <label>Email / Login Hint (optional)</label>
                    <input
                      className="text-input"
                      placeholder="you@example.com"
                      value={form.username}
                      onChange={(e) => setForm({ ...form, username: e.target.value })}
                    />
                  </div>
                  <div className="form-field">
                    <label>Entra Tenant ID (optional)</label>
                    <input
                      className="text-input"
                      placeholder="organizations (auto) or tenant GUID"
                      value={form.tenant_id}
                      onChange={(e) => setForm({ ...form, tenant_id: e.target.value })}
                    />
                  </div>
                </>
              )}

              {form.auth_mode === "sql_auth" && (
                <>
                  <div className="form-field">
                    <label>Username</label>
                    <input
                      className="text-input"
                      value={form.username}
                      onChange={(e) => setForm({ ...form, username: e.target.value })}
                    />
                  </div>
                  <div className="form-field">
                    <label>Password</label>
                    <input
                      className="text-input"
                      type="password"
                      value={form.password}
                      onChange={(e) => setForm({ ...form, password: e.target.value })}
                    />
                  </div>
                </>
              )}

              {form.auth_mode === "access_token" && (
                <div className="form-field full">
                  <label>Entra ID Bearer Token</label>
                  <input
                    className="text-input"
                    type="password"
                    value={form.access_token}
                    onChange={(e) => setForm({ ...form, access_token: e.target.value })}
                  />
                </div>
              )}

              <div className="form-field full" style={{ flexDirection: "row", alignItems: "center", gap: 8, marginTop: 4 }}>
                <input
                  id="trust-cert"
                  type="checkbox"
                  checked={form.trust_server_certificate}
                  onChange={(e) => setForm({ ...form, trust_server_certificate: e.target.checked })}
                />
                <label htmlFor="trust-cert" style={{ margin: 0, cursor: "pointer" }}>
                  Trust Server Certificate (useful for local/Docker SQL Server)
                </label>
              </div>
            </>
          )}

          {form.engine === "athena" && (
            <>
              <div className="form-field">
                <label>AWS Region</label>
                <input
                  className="text-input"
                  placeholder="ap-southeast-2"
                  value={form.aws_region}
                  onChange={(e) => setForm({ ...form, aws_region: e.target.value })}
                />
              </div>
              <div className="form-field">
                <label>Database / Schema</label>
                <input
                  className="text-input"
                  placeholder="default"
                  value={form.database}
                  onChange={(e) => setForm({ ...form, database: e.target.value })}
                />
              </div>
              <div className="form-field">
                <label>Workgroup</label>
                <input
                  className="text-input"
                  placeholder="primary"
                  value={form.workgroup}
                  onChange={(e) => setForm({ ...form, workgroup: e.target.value })}
                />
              </div>
              <div className="form-field">
                <label>Result Fetcher</label>
                <select
                  className="select-input"
                  value={form.result_fetcher}
                  onChange={(e) => setForm({ ...form, result_fetcher: e.target.value })}
                >
                  <option value="Auto">Auto (Fast Hybrid)</option>
                  <option value="S3">S3 CSV Stream</option>
                  <option value="Parquet">Parquet UNLOAD (Arrow)</option>
                  <option value="Api">GetQueryResults API</option>
                </select>
              </div>
              <div className="form-field full">
                <label>S3 Output Location</label>
                <input
                  className="text-input"
                  placeholder="s3://my-athena-results-bucket/prefix/"
                  value={form.s3_output_location}
                  onChange={(e) => setForm({ ...form, s3_output_location: e.target.value })}
                />
              </div>
              {form.auth_mode === "aws_sso" ? (
                <>
                  <div className="form-field full">
                    <label>AWS SSO Start URL</label>
                    <input
                      className="text-input"
                      placeholder="https://d-xxxxxxxxxx.awsapps.com/start"
                      value={form.aws_sso_start_url}
                      onChange={(e) => setForm({ ...form, aws_sso_start_url: e.target.value })}
                    />
                  </div>
                  <div className="form-field">
                    <label>SSO Region</label>
                    <input
                      className="text-input"
                      placeholder="ap-southeast-2"
                      value={form.aws_sso_region}
                      onChange={(e) => setForm({ ...form, aws_sso_region: e.target.value })}
                    />
                  </div>
                  <div className="form-field">
                    <label>AWS Account ID</label>
                    <input
                      className="text-input"
                      placeholder="123456789012"
                      value={form.aws_sso_account_id}
                      onChange={(e) => setForm({ ...form, aws_sso_account_id: e.target.value })}
                    />
                  </div>
                  <div className="form-field full">
                    <label>IAM Identity Center Role Name</label>
                    <input
                      className="text-input"
                      placeholder="PowerUserAccess or DataAnalyst"
                      value={form.aws_sso_role_name}
                      onChange={(e) => setForm({ ...form, aws_sso_role_name: e.target.value })}
                    />
                  </div>
                  <div className="form-field full" style={{ display: "flex", flexDirection: "row", alignItems: "center", justifyContent: "space-between", gap: 8, padding: "8px 10px", borderRadius: 6, background: "var(--bg-elevated)", border: "1px solid var(--border)" }}>
                    <span style={{ fontSize: 11.5, color: "var(--text-secondary)" }}>
                      Opens your system browser for AWS IAM Identity Center sign-in (token cached in OS Keychain).
                    </span>
                    <button
                      type="button"
                      className="btn btn-primary"
                      style={{ height: 26, fontSize: 11.5, flexShrink: 0 }}
                      disabled={signingIn}
                      onClick={() => void handleBrowserSignIn()}
                    >
                      {signingIn ? "Waiting for browser..." : "Sign in with AWS SSO"}
                    </button>
                  </div>
                </>
              ) : form.auth_mode === "aws_profile" ? (
                <div className="form-field full">
                  <div style={{ display: "flex", justifyContent: "space-between", alignItems: "center", gap: 8 }}>
                    <label>AWS CLI Profile Name</label>
                    <button
                      type="button"
                      className="btn"
                      style={{ height: 24, fontSize: 11 }}
                      disabled={signingIn}
                      onClick={() => void handleBrowserSignIn()}
                    >
                      {signingIn ? "Waiting for browser..." : "Sign in via AWS SSO CLI"}
                    </button>
                  </div>
                  <input
                    className="text-input"
                    placeholder="default"
                    value={form.aws_profile}
                    onChange={(e) => setForm({ ...form, aws_profile: e.target.value })}
                  />
                </div>
              ) : (
                <>
                  <div className="form-field">
                    <label>AWS Access Key ID</label>
                    <input
                      className="text-input"
                      value={form.username}
                      onChange={(e) => setForm({ ...form, username: e.target.value })}
                    />
                  </div>
                  <div className="form-field">
                    <label>AWS Secret Access Key</label>
                    <input
                      className="text-input"
                      type="password"
                      value={form.password}
                      onChange={(e) => setForm({ ...form, password: e.target.value })}
                    />
                  </div>
                </>
              )}
            </>
          )}

          {form.engine === "snowflake" && (
            <>
              <div className="form-field full">
                <label>Account Identifier or Hostname</label>
                <input
                  className="text-input"
                  placeholder="orgname-accountname or xy12345.ap-southeast-2.snowflakecomputing.com"
                  value={form.account || form.host}
                  onChange={(e) => setForm({ ...form, account: e.target.value, host: e.target.value })}
                />
              </div>
              <div className="form-field">
                <label>Warehouse</label>
                <input
                  className="text-input"
                  placeholder="COMPUTE_WH"
                  value={form.warehouse}
                  onChange={(e) => setForm({ ...form, warehouse: e.target.value })}
                />
              </div>
              <div className="form-field">
                <label>Role</label>
                <input
                  className="text-input"
                  placeholder="SYSADMIN"
                  value={form.role}
                  onChange={(e) => setForm({ ...form, role: e.target.value })}
                />
              </div>
              <div className="form-field">
                <label>Database</label>
                <input
                  className="text-input"
                  placeholder="ANALYTICS_PROD"
                  value={form.database}
                  onChange={(e) => setForm({ ...form, database: e.target.value })}
                />
              </div>
              <div className="form-field">
                <label>Default Schema</label>
                <input
                  className="text-input"
                  placeholder="PUBLIC"
                  value={form.schema_name}
                  onChange={(e) => setForm({ ...form, schema_name: e.target.value })}
                />
              </div>
              {(form.auth_mode === "pat" || form.auth_mode === "access_token") && (
                <div className="form-field full">
                  <label>
                    {form.auth_mode === "pat" ? "Programmatic Access Token (stored in Keychain)" : "OAuth Bearer Token"}
                  </label>
                  <input
                    className="text-input"
                    type="password"
                    value={form.access_token}
                    onChange={(e) => setForm({ ...form, access_token: e.target.value })}
                  />
                </div>
              )}
              {form.auth_mode === "external_browser" && (
                <div className="form-field full">
                  <div style={{ display: "flex", justifyContent: "space-between", alignItems: "center", gap: 8 }}>
                    <label>Snowflake Username / Email (opens browser SSO)</label>
                    <button
                      type="button"
                      className="btn btn-primary"
                      style={{ height: 24, fontSize: 11 }}
                      disabled={signingIn}
                      onClick={() => void handleBrowserSignIn()}
                    >
                      {signingIn ? "Waiting for browser..." : "Sign in with Browser SSO"}
                    </button>
                  </div>
                  <input
                    className="text-input"
                    placeholder="you@example.com"
                    value={form.username}
                    onChange={(e) => setForm({ ...form, username: e.target.value })}
                  />
                </div>
              )}
              {form.auth_mode === "sql_auth" && (
                <>
                  <div className="form-field">
                    <label>Username</label>
                    <input
                      className="text-input"
                      value={form.username}
                      onChange={(e) => setForm({ ...form, username: e.target.value })}
                    />
                  </div>
                  <div className="form-field">
                    <label>Password (stored in Keychain)</label>
                    <input
                      className="text-input"
                      type="password"
                      value={form.password}
                      onChange={(e) => setForm({ ...form, password: e.target.value })}
                    />
                  </div>
                </>
              )}
            </>
          )}

          {form.engine === "databricks" && (
            <>
              <div className="form-field full">
                <label>Workspace Hostname</label>
                <input
                  className="text-input"
                  placeholder="adb-1234567890123456.7.azuredatabricks.net"
                  value={form.host}
                  onChange={(e) => setForm({ ...form, host: e.target.value })}
                />
              </div>
              <div className="form-field full">
                <label>SQL Warehouse ID or HTTP Path</label>
                <input
                  className="text-input"
                  placeholder="/sql/1.0/warehouses/a1b2c3d4e5f67890 or a1b2c3d4e5f67890"
                  value={form.http_path || form.warehouse}
                  onChange={(e) => setForm({ ...form, http_path: e.target.value, warehouse: "" })}
                />
              </div>
              <div className="form-field">
                <label>Unity Catalog</label>
                <input
                  className="text-input"
                  placeholder="main"
                  value={form.catalog}
                  onChange={(e) => setForm({ ...form, catalog: e.target.value })}
                />
              </div>
              <div className="form-field">
                <label>Default Schema</label>
                <input
                  className="text-input"
                  placeholder="default"
                  value={form.database}
                  onChange={(e) => setForm({ ...form, database: e.target.value, schema_name: e.target.value })}
                />
              </div>
              {form.auth_mode === "pat" && (
                <div className="form-field full">
                  <label>Personal Access Token (dapi..., stored in Keychain)</label>
                  <input
                    className="text-input"
                    type="password"
                    placeholder="dapi..."
                    value={form.access_token}
                    onChange={(e) => setForm({ ...form, access_token: e.target.value })}
                  />
                </div>
              )}
              {(form.auth_mode === "entra_sso" || form.auth_mode === "azure_cli") && (
                <div className="form-field full" style={{ display: "flex", flexDirection: "row", alignItems: "center", justifyContent: "space-between", gap: 8, padding: "8px 10px", borderRadius: 6, background: "var(--bg-elevated)", border: "1px solid var(--border)" }}>
                  <span style={{ fontSize: 11.5, color: "var(--text-secondary)" }}>
                    {form.auth_mode === "entra_sso"
                      ? "Opens your system browser for Azure Databricks Microsoft Entra ID MFA sign-in."
                      : "Opens your system browser via Azure CLI (`az login`)."}
                  </span>
                  <button
                    type="button"
                    className="btn btn-primary"
                    style={{ height: 26, fontSize: 11.5, flexShrink: 0 }}
                    disabled={signingIn}
                    onClick={() => void handleBrowserSignIn()}
                  >
                    {signingIn
                      ? "Waiting for browser..."
                      : form.auth_mode === "entra_sso"
                      ? "Sign in with Microsoft"
                      : "Sign in via az login"}
                  </button>
                </div>
              )}
              {form.auth_mode === "entra_sso" && (
                <>
                  <div className="form-field">
                    <label>Email / Login Hint (optional)</label>
                    <input
                      className="text-input"
                      placeholder="you@example.com"
                      value={form.username}
                      onChange={(e) => setForm({ ...form, username: e.target.value })}
                    />
                  </div>
                  <div className="form-field">
                    <label>Entra Tenant ID (optional)</label>
                    <input
                      className="text-input"
                      placeholder="organizations (auto) or tenant GUID"
                      value={form.tenant_id}
                      onChange={(e) => setForm({ ...form, tenant_id: e.target.value })}
                    />
                  </div>
                </>
              )}
            </>
          )}

          {form.engine === "bigquery" && (
            <>
              <div className="form-field">
                <label>GCP Project ID</label>
                <input
                  className="text-input"
                  placeholder="my-gcp-project-id"
                  value={form.project_id || ""}
                  onChange={(e) => setForm({ ...form, project_id: e.target.value })}
                />
              </div>
              <div className="form-field">
                <label>Location / Region (optional)</label>
                <input
                  className="text-input"
                  placeholder="US, EU, australia-southeast1"
                  value={form.location || ""}
                  onChange={(e) => setForm({ ...form, location: e.target.value })}
                />
              </div>
              <div className="form-field full">
                <label>Default Dataset (optional)</label>
                <input
                  className="text-input"
                  placeholder="analytics"
                  value={form.database}
                  onChange={(e) => setForm({ ...form, database: e.target.value })}
                />
              </div>
              {form.auth_mode === "service_account" && (
                <div className="form-field full">
                  <label>Service Account JSON Key (stored in OS Keychain)</label>
                  <textarea
                    className="ai-textarea"
                    rows={4}
                    placeholder='{"type":"service_account","client_email":"...","private_key":"-----BEGIN PRIVATE KEY-----..."}'
                    value={form.service_account_json || ""}
                    onChange={(e) => setForm({ ...form, service_account_json: e.target.value })}
                  />
                </div>
              )}
              {form.auth_mode === "google_sso" && (
                <>
                  <div className="form-field full">
                    <label>Google OAuth Desktop Client ID</label>
                    <input
                      className="text-input"
                      placeholder="xxxx.apps.googleusercontent.com"
                      value={form.google_client_id || ""}
                      onChange={(e) => setForm({ ...form, google_client_id: e.target.value })}
                    />
                  </div>
                  <div className="form-field full">
                    <label>Google OAuth Client Secret (optional, Keychain)</label>
                    <input
                      className="text-input"
                      type="password"
                      value={form.google_client_secret || ""}
                      onChange={(e) => setForm({ ...form, google_client_secret: e.target.value })}
                    />
                  </div>
                  <div className="form-field full" style={{ display: "flex", flexDirection: "row", alignItems: "center", justifyContent: "space-between", gap: 8, padding: "8px 10px", borderRadius: 6, background: "var(--bg-elevated)", border: "1px solid var(--border)" }}>
                    <span style={{ fontSize: 11.5, color: "var(--text-secondary)" }}>
                      Opens your system browser for Google OAuth2 PKCE sign-in (BigQuery scope).
                    </span>
                    <button
                      type="button"
                      className="btn btn-primary"
                      style={{ height: 26, fontSize: 11.5, flexShrink: 0 }}
                      disabled={signingIn}
                      onClick={() => void handleBrowserSignIn()}
                    >
                      {signingIn ? "Waiting for browser..." : "Sign in with Google"}
                    </button>
                  </div>
                </>
              )}
              {form.auth_mode === "access_token" && (
                <div className="form-field full">
                  <label>Google OAuth Bearer Access Token</label>
                  <input
                    className="text-input"
                    type="password"
                    value={form.access_token}
                    onChange={(e) => setForm({ ...form, access_token: e.target.value })}
                  />
                </div>
              )}
            </>
          )}

          {(form.engine === "duckdb" || form.engine === "sqlite") && (
            <>
              {form.engine === "duckdb" && form.auth_mode === "mother_duck" ? (
                <>
                  <div className="form-field full">
                    <label>MotherDuck Database (optional, e.g. my_db)</label>
                    <input
                      className="text-input"
                      placeholder="my_db (or blank for default md:)"
                      value={form.database}
                      onChange={(e) => setForm({ ...form, database: e.target.value })}
                    />
                  </div>
                  <div className="form-field full">
                    <label>MotherDuck Token (stored in Keychain)</label>
                    <input
                      className="text-input"
                      type="password"
                      placeholder="eyJ..."
                      value={form.access_token}
                      onChange={(e) => setForm({ ...form, access_token: e.target.value })}
                    />
                  </div>
                </>
              ) : (
                <div className="form-field full">
                  <label>
                    Database File Path (or <code>:memory:</code> for scratchpad / Parquet queries)
                  </label>
                  <div style={{ display: "flex", gap: 6 }}>
                    <input
                      className="text-input"
                      style={{ flex: 1 }}
                      placeholder=":memory: or /path/to/analytics.duckdb"
                      value={form.file_path || ""}
                      onChange={(e) => setForm({ ...form, file_path: e.target.value })}
                    />
                    <button
                      type="button"
                      className="btn"
                      onClick={() =>
                        void handleBrowseDbFile(
                          form.engine === "duckdb" ? ["duckdb", "ddb", "db"] : ["sqlite", "sqlite3", "db"]
                        )
                      }
                    >
                      Browse...
                    </button>
                  </div>
                </div>
              )}
            </>
          )}

          {(form.engine === "postgres" ||
            form.engine === "mysql" ||
            form.engine === "clickhouse" ||
            form.engine === "trino") && (
            <>
              <div className="form-field">
                <label>Host / URL</label>
                <input
                  className="text-input"
                  placeholder={
                    form.engine === "postgres"
                      ? "localhost or db.xxx.supabase.co"
                      : form.engine === "mysql"
                      ? "localhost or mydb.rds.amazonaws.com"
                      : form.engine === "clickhouse"
                      ? "localhost or xxx.clickhouse.cloud"
                      : "localhost or trino.company.com"
                  }
                  value={form.host}
                  onChange={(e) => setForm({ ...form, host: e.target.value })}
                />
              </div>
              <div className="form-field">
                <label>Port</label>
                <input
                  className="text-input"
                  type="number"
                  value={form.port}
                  onChange={(e) => setForm({ ...form, port: Number(e.target.value) || defaultPortForEngine(form.engine) })}
                />
              </div>

              {form.engine === "trino" && (
                <div className="form-field">
                  <label>Catalog</label>
                  <input
                    className="text-input"
                    placeholder="iceberg / hive / memory"
                    value={form.catalog}
                    onChange={(e) => setForm({ ...form, catalog: e.target.value })}
                  />
                </div>
              )}

              <div className="form-field">
                <label>{form.engine === "trino" ? "Default Schema" : "Database"}</label>
                <input
                  className="text-input"
                  placeholder={form.engine === "postgres" ? "postgres" : "default"}
                  value={form.database}
                  onChange={(e) => setForm({ ...form, database: e.target.value })}
                />
              </div>

              <div className="form-field">
                <label>TLS / SSL Mode</label>
                <select
                  className="select-input"
                  value={form.ssl_mode || "prefer"}
                  onChange={(e) => setForm({ ...form, ssl_mode: e.target.value })}
                >
                  <option value="prefer">Prefer TLS (auto)</option>
                  <option value="require">Require TLS</option>
                  <option value="disable">Disable (local/dev)</option>
                </select>
              </div>

              {form.auth_mode === "access_token" ? (
                <>
                  <div className="form-field">
                    <label>Username (optional)</label>
                    <input
                      className="text-input"
                      value={form.username}
                      onChange={(e) => setForm({ ...form, username: e.target.value })}
                    />
                  </div>
                  <div className="form-field">
                    <label>Token / API Key (Keychain)</label>
                    <input
                      className="text-input"
                      type="password"
                      value={form.access_token}
                      onChange={(e) => setForm({ ...form, access_token: e.target.value })}
                    />
                  </div>
                </>
              ) : (
                <>
                  <div className="form-field">
                    <label>Username</label>
                    <input
                      className="text-input"
                      value={form.username}
                      onChange={(e) => setForm({ ...form, username: e.target.value })}
                    />
                  </div>
                  {form.auth_mode !== "none" && (
                    <div className="form-field">
                      <label>Password (stored in Keychain)</label>
                      <input
                        className="text-input"
                        type="password"
                        value={form.password}
                        onChange={(e) => setForm({ ...form, password: e.target.value })}
                      />
                    </div>
                  )}
                </>
              )}
            </>
          )}

          {(isMssql ||
            form.engine === "postgres" ||
            form.engine === "mysql" ||
            form.engine === "clickhouse" ||
            form.engine === "trino") && (
            <div className="form-field full" style={{ marginTop: 6, paddingTop: 10, borderTop: "1px solid var(--border)" }}>
              <label style={{ display: "flex", alignItems: "center", gap: 8, cursor: "pointer", color: "var(--text-primary)" }}>
                <input
                  type="checkbox"
                  checked={!!form.ssh_enabled}
                  onChange={(e) => setForm({ ...form, ssh_enabled: e.target.checked })}
                />
                <strong>SSH Bastion Tunnel (Pure-Rust Jump Host)</strong>
              </label>
              {form.ssh_enabled && (
                <div className="form-grid" style={{ marginTop: 8 }}>
                  <div className="form-field">
                    <label>Bastion Host</label>
                    <input
                      className="text-input"
                      placeholder="bastion.company.com"
                      value={form.ssh_host || ""}
                      onChange={(e) => setForm({ ...form, ssh_host: e.target.value })}
                    />
                  </div>
                  <div className="form-field">
                    <label>SSH Port</label>
                    <input
                      className="text-input"
                      type="number"
                      value={form.ssh_port || 22}
                      onChange={(e) => setForm({ ...form, ssh_port: Number(e.target.value) || 22 })}
                    />
                  </div>
                  <div className="form-field">
                    <label>SSH Username</label>
                    <input
                      className="text-input"
                      placeholder="ec2-user / ubuntu"
                      value={form.ssh_user || ""}
                      onChange={(e) => setForm({ ...form, ssh_user: e.target.value })}
                    />
                  </div>
                  <div className="form-field">
                    <label>SSH Password (optional, Keychain)</label>
                    <input
                      className="text-input"
                      type="password"
                      value={form.ssh_password || ""}
                      onChange={(e) => setForm({ ...form, ssh_password: e.target.value })}
                    />
                  </div>
                  <div className="form-field full">
                    <label>SSH Private Key Path (optional, e.g. ~/.ssh/id_ed25519)</label>
                    <div style={{ display: "flex", gap: 6 }}>
                      <input
                        className="text-input"
                        style={{ flex: 1 }}
                        placeholder="/Users/you/.ssh/id_ed25519"
                        value={form.ssh_key_path || ""}
                        onChange={(e) => setForm({ ...form, ssh_key_path: e.target.value })}
                      />
                      <button
                        type="button"
                        className="btn"
                        onClick={async () => {
                          const picked = await open({ multiple: false });
                          if (picked && typeof picked === "string") {
                            setForm((f) => ({ ...f, ssh_key_path: picked }));
                          }
                        }}
                      >
                        Browse...
                      </button>
                    </div>
                  </div>
                  <div className="form-field full">
                    <label>Private Key Passphrase (optional, Keychain)</label>
                    <input
                      className="text-input"
                      type="password"
                      value={form.ssh_passphrase || ""}
                      onChange={(e) => setForm({ ...form, ssh_passphrase: e.target.value })}
                    />
                  </div>
                </div>
              )}
            </div>
          )}
        </div>

        {initial && (initial.ssh_enabled || ["sql_auth", "access_token", "pat", "aws_keys", "mother_duck", "google_sso", "service_account"].includes(initial.auth_mode)) && (
          <div style={{ fontSize: 12, color: "var(--text-secondary)", margin: "8px 0" }}>
            Leave credential fields blank to keep saved values for the same account and endpoint.
            <label style={{ display: "flex", gap: 6, alignItems: "center", marginTop: 4 }}>
              <input type="checkbox" checked={clearSecrets} onChange={(e) => setClearSecrets(e.target.checked)} />
              Clear saved credentials for this connection on save. New values will replace them.
            </label>
          </div>
        )}
        {testMsg && (
          <div
            style={{
              marginTop: 12,
              padding: "8px 10px",
              borderRadius: 6,
              fontSize: 12,
              fontFamily: "var(--font-mono)",
              background: testMsg.ok ? "rgba(34,197,94,0.12)" : "rgba(248,113,113,0.12)",
              border: `1px solid ${testMsg.ok ? "rgba(34,197,94,0.4)" : "rgba(248,113,113,0.4)"}`,
              color: testMsg.ok ? "var(--accent-green)" : "var(--accent-red)",
              wordBreak: "break-word",
            }}
          >
            {testMsg.text}
          </div>
        )}

        <div className="modal-footer">
          <button className="btn" onClick={handleTest} disabled={testing}>
            {testing ? "Testing..." : "Test Connection"}
          </button>
          <div style={{ display: "flex", gap: 8 }}>
            <button className="btn btn-ghost" onClick={onClose}>
              Cancel
            </button>
            <button className="btn btn-primary" onClick={handleSave} disabled={saving}>
              {saving ? "Saving..." : "Save Connection"}
            </button>
          </div>
        </div>
      </div>
    </div>
  );
};
