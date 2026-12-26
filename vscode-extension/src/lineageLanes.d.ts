interface LaneNode {
  id: string;
  stage: string;
  sql_origin?: { database: string };
  sql_database?: string;
}
interface LaneEdge {
  from_id: string;
  to_id: string;
  edge_type: string;
}
export function dependencyRanks(nodes: readonly LaneNode[], edges: readonly LaneEdge[]): Map<string, number>;
export function lineageLanes<T extends LaneNode>(nodes: readonly T[], edges: readonly LaneEdge[]): {
  key: string;
  stage: "sql_table" | "upstream_code";
  label: string;
  nodes: T[];
}[];
