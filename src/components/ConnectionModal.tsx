import React, { useState } from "react";
import { invoke } from "@tauri-apps/api/core";
import { ConnectionProfile, EngineKind, AuthMode } from "../types";

interface Props {
  initial?: ConnectionProfile | null;
  onSave: (profile: ConnectionProfile) => Promise<void>;
  onClose: () => void;
}

function defaultAuthForEngine(engine: EngineKind): AuthMode {
  switch (engine) {
    case "fabric":
      return "entra_sso";
    case "athena":
      return "aws_profile";
    case "snowflake":
      return "pat";
    case "databricks":
      return "pat";
    default:
      return "sql_auth";
  }
}

function emptyProfile(engine: EngineKind = "fabric"): ConnectionProfile {
  return {
    id: "",
    name: "",
    engine,
    auth_mode: defaultAuthForEngine(engine),
    host: "",
    port: 1433,
    database: engine === "athena" ? "default" : "",
    username: "",
    password: "",
    access_token: "",
    trust_server_certificate: engine === "sql_server",
    aws_profile: "default",
    aws_region: "ap-southeast-2",
    catalog: engine === "athena" ? "AwsDataCatalog" : engine === "databricks" ? "main" : "",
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
  };
}

export const ConnectionModal: React.FC<Props> = ({ initial, onSave, onClose }) => {
  const [form, setForm] = useState<ConnectionProfile>(
    initial ? { ...emptyProfile(initial.engine), ...initial } : emptyProfile("fabric")
  );
  const [testing, setTesting] = useState(false);
  const [testMsg, setTestMsg] = useState<{ ok: boolean; text: string } | null>(null);
  const [saving, setSaving] = useState(false);

  const setEngine = (engine: EngineKind) => {
    setForm((f) => ({
      ...f,
      engine,
      auth_mode: defaultAuthForEngine(engine),
      trust_server_certificate: engine === "sql_server",
      catalog:
        engine === "athena"
          ? f.catalog || "AwsDataCatalog"
          : engine === "databricks"
          ? f.catalog || "main"
          : f.catalog,
      schema_name:
        engine === "snowflake"
          ? f.schema_name || "PUBLIC"
          : engine === "databricks"
          ? f.schema_name || "default"
          : f.schema_name,
    }));
    setTestMsg(null);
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

  const handleSave = async () => {
    if (!form.name.trim()) {
      setTestMsg({ ok: false, text: "Please enter a connection name." });
      return;
    }
    setSaving(true);
    try {
      await onSave(form);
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
          <div className="form-field full">
            <label>Connection Name</label>
            <input
              className="text-input"
              placeholder="e.g. Prod Fabric, Athena Silver, Snowflake Analytics, Databricks SQL"
              value={form.name}
              onChange={(e) => setForm({ ...form, name: e.target.value })}
            />
          </div>

          <div className="form-field">
            <label>Engine</label>
            <select
              className="select-input"
              value={form.engine}
              onChange={(e) => setEngine(e.target.value as EngineKind)}
            >
              <option value="fabric">Microsoft Fabric Lakehouse / DW</option>
              <option value="sql_server">SQL Server / Azure SQL</option>
              <option value="athena">Amazon Athena (Rust Arrow/S3)</option>
              <option value="snowflake">Snowflake (SQL REST + SSO)</option>
              <option value="databricks">Databricks SQL (Unity Catalog)</option>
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

          {isMssql && (
            <>
              <div className="form-field full">
                <label>Server Hostname</label>
                <input
                  className="text-input"
                  placeholder="xxxx.datawarehouse.fabric.microsoft.com or localhost"
                  value={form.host}
                  onChange={(e) => setForm({ ...form, host: e.target.value })}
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

              {form.auth_mode === "entra_sso" && (
                <>
                  <div className="form-field">
                    <label>Email / Login Hint (optional)</label>
                    <input
                      className="text-input"
                      placeholder="you@company.com"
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
                </>
              ) : form.auth_mode === "aws_profile" ? (
                <div className="form-field full">
                  <label>AWS CLI Profile Name</label>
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
                  <label>Snowflake Username / Email (opens browser SSO)</label>
                  <input
                    className="text-input"
                    placeholder="you@company.com"
                    value={form.username}
                    onChange={(e) => setForm({ ...form, username: e.target.value })}
                  />
                </div>
              )}

              {form.auth_mode === "entra_sso" && (
                <>
                  <div className="form-field">
                    <label>Email / Login Hint (optional)</label>
                    <input
                      className="text-input"
                      placeholder="you@company.com"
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

              {form.auth_mode === "entra_sso" && (
                <>
                  <div className="form-field">
                    <label>Email / Login Hint (optional)</label>
                    <input
                      className="text-input"
                      placeholder="you@company.com"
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
        </div>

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
