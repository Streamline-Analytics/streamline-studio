// Shared by the desktop, VS Code and the self-contained HTML export.
// Keep this file dependency-free. The offline pack embeds it as a classic script.
const nonOrderingEdges = new Set(["sql_inferred", "sql_fk", "code_maintains_table", "visual_binding"]);

// Iterative Kosaraju. An actual feedback loop occupies one step, regardless of
// graph size, source order, or the number of times around the loop.
function components(nodes, edges) {
  const byId = new Map(nodes.map(n => [n.id, { node: n, next: [], prev: [] }]));
  for (const edge of edges) {
    if (nonOrderingEdges.has(edge.edge_type)) continue;
    const a = byId.get(edge.from_id);
    const b = byId.get(edge.to_id);
    if (!a || !b || a === b) continue;
    a.next.push(b);
    b.prev.push(a);
  }
  const finished = [];
  const seen = new Set();
  for (const root of byId.values()) {
    if (seen.has(root)) continue;
    seen.add(root);
    const stack = [{ v: root, i: 0 }];
    while (stack.length) {
      const top = stack[stack.length - 1];
      if (top.i === top.v.next.length) {
        finished.push(top.v);
        stack.pop();
      } else {
        const next = top.v.next[top.i++];
        if (!seen.has(next)) {
          seen.add(next);
          stack.push({ v: next, i: 0 });
        }
      }
    }
  }
  const groups = [];
  for (const root of finished.reverse()) {
    if (root.group) continue;
    const group = { nodes: [], next: new Set(), pending: 0 };
    groups.push(group);
    root.group = group;
    const stack = [root];
    while (stack.length) {
      const v = stack.pop();
      group.nodes.push(v.node);
      for (const prev of v.prev) {
        if (prev.group) continue;
        prev.group = group;
        stack.push(prev);
      }
    }
  }
  for (const v of byId.values()) {
    for (const w of v.next) {
      if (v.group !== w.group) v.group.next.add(w.group);
    }
  }
  for (const group of groups) for (const next of group.next) next.pending++;
  return groups;
}

// Emit one frontier at a time. Only already-ready groups participate in a
// tie-break, so a real Silver -> Bronze dependency always wins over naming.
function* orderedBatches(nodes, edges, priority) {
  const ready = new Map();
  function enqueue(group) {
    const key = priority(group);
    if (!ready.has(key)) ready.set(key, []);
    ready.get(key).push(group);
  }
  for (const group of components(nodes, edges)) if (!group.pending) enqueue(group);
  while (ready.size) {
    const key = Math.min(...ready.keys());
    const batch = ready.get(key);
    ready.delete(key);
    yield batch.flatMap(g => g.nodes);
    for (const group of batch) {
      for (const next of group.next) if (--next.pending === 0) enqueue(next);
    }
  }
}

export function dependencyRanks(nodes, edges) {
  const ranks = new Map();
  let rank = 0;
  for (const batch of orderedBatches(nodes, edges, () => 0)) {
    for (const node of batch) ranks.set(node.id, rank);
    rank++;
  }
  return ranks;
}

function database(node) {
  return node.sql_origin?.database?.trim() || node.sql_database?.trim() || "";
}

function priority(group) {
  let order = 5;
  for (const node of group.nodes) {
    if (node.stage === "upstream_code") return 0;
    const db = database(node);
    if (!db) continue;
    const tier = /bronze|(?:^|[_. -])(?:raw|landing)(?:$|[_. -])/i.test(db) ? 1
      : /silver/i.test(db) ? 3 : /gold/i.test(db) ? 4 : 2;
    order = Math.min(order, tier);
  }
  return order;
}

export function lineageLanes(nodes, edges) {
  const upstream = nodes.filter(n => n.stage === "upstream_code" || n.stage === "sql_table");
  const lanes = [];
  const counts = new Map();
  for (const batch of orderedBatches(upstream, edges, priority)) {
    const byDatabase = new Map();
    for (const node of batch) {
      const db = database(node);
      const key = node.stage + ":" + db.toLowerCase();
      if (!byDatabase.has(key)) {
        const label = node.stage === "upstream_code" ? "UPSTREAM CODE"
          : db ? db.toUpperCase() + " · TABLES" : "TABLES · DB UNSPECIFIED";
        byDatabase.set(key, { key, stage: node.stage, label, nodes: [] });
      }
      byDatabase.get(key).nodes.push(node);
    }
    for (const lane of [...byDatabase.values()].sort((a, b) => a.key.localeCompare(b.key))) {
      counts.set(lane.key, (counts.get(lane.key) ?? 0) + 1);
      lanes.push(lane);
    }
  }
  const seen = new Map();
  for (const lane of lanes) {
    const total = counts.get(lane.key);
    const index = (seen.get(lane.key) ?? 0) + 1;
    seen.set(lane.key, index);
    if (total > 1) lane.label += " " + index + "/" + total;
    lane.key += ":" + index;
  }
  return lanes;
}
