const guid = /^[\da-f]{8}-(?:[\da-f]{4}-){3}[\da-f]{12}$/i;
interface FabricParent {
  id: string;
  name: string;
  engine: string;
  auth_mode: string;
  warehouse?: string;
  group?: string;
  tenant_id?: string;
  username?: string;
}

function modelTarget(parent: FabricParent, workspace: string, id: string, name: string) {
  return {
    id: `${parent.id}:model:${workspace}:${id}`,
    name: parent.name,
    engine: "power_bi",
    host: workspace,
    warehouse: workspace,
    catalog: id,
    database: name,
    port: 0,
    group: parent.group,
    auth_mode: parent.auth_mode === "azure_cli" ? "azure_cli" : "entra_sso",
    tenant_id: parent.tenant_id ?? "",
    username: parent.auth_mode === "entra_sso" || parent.auth_mode === "azure_cli" ? parent.username ?? "" : "",
    password: "", access_token: "", trust_server_certificate: false,
    aws_profile: "", aws_region: "", workgroup: "", s3_output_location: "", result_fetcher: "",
    account: "", role: "", schema_name: "", http_path: "", aws_sso_start_url: "",
    aws_sso_region: "", aws_sso_account_id: "", aws_sso_role_name: "",
  } as const;
}

export type FabricModels = ReadonlyMap<string, ReturnType<typeof modelTarget>>;

// These targets live only in memory. The Fabric SQL host is
// unrelated to the Power BI endpoint. Address the workspace and model by ID
// even if another tenant or SQL database uses the exact same display name.
export function fabricModelProfiles(
  parent: FabricParent,
  workspaceId: string | null | undefined,
  items: readonly { kind: string; item_id?: string; item_type?: string; name: string }[],
  identity?: { tenant_id: string; username: string },
): FabricModels {
  const models = new Map<string, ReturnType<typeof modelTarget>>();
  const workspace = (workspaceId || parent.warehouse || "").trim();
  if (parent.engine !== "fabric" || !guid.test(workspace)) return models;
  // A guest can open Fabric through an unscoped SQL connection. Request a
  // separate Power BI token in the tenant that actually returned the items.
  const source = parent.auth_mode === "entra_sso" && identity && guid.test(identity.tenant_id) && identity.username.trim()
    ? { ...parent, tenant_id: identity.tenant_id, username: identity.username }
    : parent;
  for (const item of items) {
    const id = item.item_id;
    if (item.kind !== "FABRIC_ITEM" || !/^(semanticmodel|dataset)$/i.test(item.item_type ?? "")
      || !id || !guid.test(id) || !item.name.trim()) continue;
    // Power BI must acquire its own scoped token. Never forward SQL credentials,
    // an SSH tunnel or a pasted Fabric access token.
    models.set(id, modelTarget(source, workspace, id, item.name));
  }
  return models;
}

export function modelForDatabase<T extends { engine: string; catalog?: string; database: string }>(
  profile: T, database: string,
): T {
  if (profile.engine !== "power_bi" || !profile.catalog || database === profile.database) return profile;
  // A pinned dataset ID is authoritative in Power BI. Never send it for a
  // different model or an all-models request.
  return { ...profile, database, catalog: "" };
}
