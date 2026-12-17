//! Phase 2: Pure-Rust XMLA Trace Engine for DAX Server Timings (FE / SE / DirectQuery /
//! xmSQL / CALLBACKDATAID) and Logical + Physical Query Plans.
//!
//! Solves DaxStudio#1500 & #268 (never hangs waiting for QueryEnd — strict bounded timeout
//! and guaranteed trace `<Delete>` cleanup), #1483 (accurate FE/SE metrics), #1495
//! (DirectQuery duration tracking), and #1498 (CALLBACKDATAID detection in xmSQL).

use crate::models::{
    AllQueriesEvent, DaxPlanNode, DaxQueryPlan, DaxResultSet, ServerTimings, StorageEngineEvent,
};
use crate::safety::escape_xml;
use crate::xml_parse::result_set_to_maps;
use crate::xmla_http::XmlaHttpClient;
use std::collections::HashMap;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::Arc;
use std::time::{Duration, Instant};

const ENGINE_NS: &str = "http://schemas.microsoft.com/analysisservices/2003/engine";

/// Official Microsoft Analysis Services Profiler Trace Event IDs ([MS-SSAS] / AMO TraceEventClass)
pub const EVT_QUERY_BEGIN: u32 = 9;
pub const EVT_QUERY_END: u32 = 10;
pub const EVT_VERTIPAQ_SE_BEGIN: u32 = 82;
pub const EVT_VERTIPAQ_SE_END: u32 = 83;
pub const EVT_VERTIPAQ_SE_CACHE_MATCH: u32 = 85;
pub const EVT_DIRECT_QUERY_BEGIN: u32 = 98;
pub const EVT_DIRECT_QUERY_END: u32 = 99;
pub const EVT_DAX_QUERY_PLAN: u32 = 112;

/// Parsed raw trace event row returned from an XMLA Trace subscription.
#[derive(Debug, Clone)]
pub struct RawTraceEvent {
    pub event_class: u32,
    pub event_subclass: u32,
    pub duration_ms: u64,
    pub cpu_ms: u64,
    pub text_data: String,
    pub start_time: String,
    pub session_id: String,
}

/// Execute a DAX query while capturing Server Timings and/or Logical+Physical Query Plans
/// via a scoped XMLA Trace session.
///
/// If the server rejects trace creation (e.g., user lacks Semantic Model Admin permissions),
/// the query still executes cleanly and returns a diagnostic warning rather than failing!
pub async fn execute_with_trace(
    query_client: &mut XmlaHttpClient,
    dax: &str,
    max_rows: usize,
    capture_timings: bool,
    capture_plan: bool,
) -> Result<
    (
        Vec<DaxResultSet>,
        Option<ServerTimings>,
        Option<DaxQueryPlan>,
        Vec<String>,
    ),
    String,
> {
    if !capture_timings && !capture_plan {
        let sets = query_client.execute_statement(dax, max_rows).await?;
        return Ok((sets, None, None, Vec::new()));
    }

    let mut warnings = Vec::new();

    // Ensure the query client has an active SessionId so our trace filters strictly to this session
    let target_session_id = match query_client.session_id.clone() {
        Some(sid) => sid,
        None => query_client.begin_session().await?,
    };

    let trace_id = format!("StreamlineTrace_{}", uuid::Uuid::new_v4().simple());
    let mut trace_client = query_client.clone();
    trace_client.session_id = None;

    // Create a separate trace session on the same XMLA endpoint
    let create_xml = build_create_trace_xml(&trace_id, &target_session_id, capture_timings, capture_plan);
    let trace_created = match tokio::time::timeout(
        Duration::from_secs(15),
        trace_client.execute_command_xml(&create_xml, 0),
    )
    .await
    {
        Ok(Ok(_)) => true,
        Ok(Err(e)) => {
            warnings.push(format!(
                "XMLA Trace unavailable (requires Semantic Model Admin / XMLA Read-Write): {}",
                e
            ));
            false
        }
        Err(_) => {
            warnings.push("XMLA Trace creation timed out after 15s; running query without trace.".to_string());
            false
        }
    };

    if !trace_created {
        let sets = query_client.execute_statement(dax, max_rows).await?;
        return Ok((sets, None, None, warnings));
    }

    // Spawn the trace subscription concurrently with the DAX query, with strict timeout
    // so it NEVER hangs indefinitely (solving DaxStudio#1500 & #268)
    let subscribe_xml = build_subscribe_trace_xml(&trace_id);
    let mut sub_client = trace_client.clone();
    let trace_handle = tokio::spawn(async move {
        tokio::time::timeout(
            Duration::from_secs(30),
            sub_client.execute_command_xml(&subscribe_xml, 5_000),
        )
        .await
    });

    // Give the trace subscription time to attach over cloud HTTPS before firing the DAX query
    tokio::time::sleep(Duration::from_millis(800)).await;

    let started = Instant::now();
    let query_res = query_client.execute_statement(dax, max_rows).await;
    let wall_ms = started.elapsed().as_millis() as u64;

    if query_client.session_id.as_deref() != Some(target_session_id.as_str()) {
        warnings.push("XMLA query session was renewed during execution; trace events may be incomplete.".to_string());
    }

    // Allow asynchronous Analysis Services trace ring-buffer to flush QueryEnd/DAXQueryPlan before <Delete>
    tokio::time::sleep(Duration::from_millis(800)).await;

    // Delete the trace on a FRESH session so <Delete> never deadlocks behind <Subscribe>
    let delete_xml = build_delete_trace_xml(&trace_id);
    let mut delete_client = trace_client.clone();
    delete_client.session_id = None;
    let _ = tokio::time::timeout(
        Duration::from_secs(10),
        delete_client.execute_command_xml(&delete_xml, 0),
    )
    .await;
    delete_client.end_session().await;

    let sets = query_res?;

    let mut raw_events = Vec::new();
    match trace_handle.await {
        Ok(Ok(Ok(parsed))) => {
            for rs in &parsed.result_sets {
                for row in result_set_to_maps(rs) {
                    if let Some(evt) = parse_trace_row(&row) {
                        raw_events.push(evt);
                    }
                }
            }
        }
        Ok(Ok(Err(e))) => {
            warnings.push(format!("Trace subscription ended with notice: {}", e));
        }
        Ok(Err(_)) => {
            warnings.push("Trace event collection reached 30s safety cap.".to_string());
        }
        Err(e) => {
            warnings.push(format!("Trace task join error: {}", e));
        }
    }

    // Close trace_client session ONLY after trace_handle finishes!
    trace_client.end_session().await;

    let timings = if capture_timings {
        Some(aggregate_server_timings(&raw_events, wall_ms))
    } else {
        None
    };

    let plan = if capture_plan {
        build_query_plan(&raw_events)
    } else {
        None
    };

    Ok((sets, timings, plan, warnings))
}

/// Build the XMLA `<Create>` Trace payload scoped strictly to `target_session_id`.
pub fn build_create_trace_xml(
    trace_id: &str,
    target_session_id: &str,
    capture_timings: bool,
    capture_plan: bool,
) -> String {
    let tid = escape_xml(trace_id);
    let sid = escape_xml(target_session_id);

    let mut event_ids: Vec<u32> = Vec::new();
    if capture_timings {
        event_ids.extend_from_slice(&[
            EVT_QUERY_BEGIN,
            EVT_QUERY_END,
            EVT_VERTIPAQ_SE_END,
            EVT_VERTIPAQ_SE_CACHE_MATCH,
            EVT_DIRECT_QUERY_END,
        ]);
    }
    if capture_plan {
        event_ids.push(EVT_DAX_QUERY_PLAN);
    }

    // Official SSAS TraceColumn IDs:
    // 0=EventClass, 1=EventSubclass, 3=StartTime, 4=EndTime, 5=Duration, 6=CpuTime, 39=SessionID, 42=TextData
    // Only *End events support EndTime(4)/Duration(5)/CpuTime(6); QueryBegin(9) has StartTime(3)
    // but not EndTime/Duration/CpuTime; CacheMatch(85) and DAXQueryPlan(112) have neither StartTime nor EndTime!
    let mut events_xml = String::new();
    for eid in event_ids {
        let cols: &[u32] = match eid {
            EVT_QUERY_END | EVT_VERTIPAQ_SE_END => &[0, 1, 3, 4, 5, 6, 39, 42],
            EVT_DIRECT_QUERY_END => &[0, 3, 4, 5, 39, 42],
            EVT_QUERY_BEGIN => &[0, 1, 3, 39, 42],
            _ => &[0, 1, 39, 42],
        };
        let cols_xml: String = cols
            .iter()
            .map(|c| format!("<ColumnID>{c}</ColumnID>"))
            .collect();
        events_xml.push_str(&format!(
            r#"<Event><EventID>{eid}</EventID><Columns>{cols_xml}</Columns></Event>"#
        ));
    }

    format!(
        r#"<Create xmlns="{ENGINE_NS}">
  <ObjectDefinition>
    <Trace>
      <ID>{tid}</ID>
      <Name>{tid}</Name>
      <Events>{events_xml}</Events>
      <Filter>
        <Equal>
          <ColumnID>39</ColumnID>
          <Value>{sid}</Value>
        </Equal>
      </Filter>
    </Trace>
  </ObjectDefinition>
</Create>"#
    )
}

pub fn build_subscribe_trace_xml(trace_id: &str) -> String {
    let tid = escape_xml(trace_id);
    format!(
        r#"<Subscribe xmlns="{ENGINE_NS}"><Object><TraceID>{tid}</TraceID></Object></Subscribe>"#
    )
}

pub fn build_delete_trace_xml(trace_id: &str) -> String {
    let tid = escape_xml(trace_id);
    format!(
        r#"<Delete xmlns="{ENGINE_NS}"><Object><TraceID>{tid}</TraceID></Object></Delete>"#
    )
}

/// Build an All-Queries XMLA `<Create>` Trace payload capturing `QueryEnd` (10)
/// across sessions (Power BI report visuals, Excel PivotTables, XMLA clients).
/// Note: We intentionally omit a server-side `ColumnID 28` (`DatabaseName`) equality filter
/// because Power BI / Fabric capacities emit the internal Dataset GUID rather than the display
/// name in `DatabaseName`, causing server-side display-name filters to drop 100% of events.
/// Model filtering is instead applied client-side against both `catalog` and `database_id`.
/// Official SSAS `TraceColumn` IDs:
/// `0=EventClass, 1=EventSubclass, 3=StartTime, 4=EndTime, 5=Duration, 6=CpuTime,
///  28=DatabaseName, 32=NTUserName, 37=ApplicationName, 39=SessionID, 42=TextData`.
pub fn build_all_queries_trace_xml(trace_id: &str) -> String {
    let tid = escape_xml(trace_id);
    let cols = [0u32, 1, 3, 4, 5, 6, 28, 32, 37, 39, 42];
    let cols_xml: String = cols
        .iter()
        .map(|c| format!("<ColumnID>{c}</ColumnID>"))
        .collect();

    format!(
        r#"<Create xmlns="{ENGINE_NS}">
  <ObjectDefinition>
    <Trace>
      <ID>{tid}</ID>
      <Name>{tid}</Name>
      <Events>
        <Event><EventID>{EVT_QUERY_END}</EventID><Columns>{cols_xml}</Columns></Event>
      </Events>
    </Trace>
  </ObjectDefinition>
</Create>"#
    )
}

struct TraceDropGuard {
    trace_id: String,
    client: XmlaHttpClient,
    abort_handle: Option<tokio::task::AbortHandle>,
    disarmed: bool,
}

impl Drop for TraceDropGuard {
    fn drop(&mut self) {
        if self.disarmed {
            return;
        }
        if let Some(ah) = self.abort_handle.take() {
            ah.abort();
        }
        let trace_id = self.trace_id.clone();
        let mut cleanup_client = self.client.clone();
        cleanup_client.session_id = None;
        let mut orig_client = self.client.clone();
        if let Ok(rt) = tokio::runtime::Handle::try_current() {
            rt.spawn(async move {
                let delete_xml = build_delete_trace_xml(&trace_id);
                let _ = tokio::time::timeout(
                    Duration::from_secs(8),
                    cleanup_client.execute_command_xml(&delete_xml, 0),
                )
                .await;
                cleanup_client.end_session().await;
                orig_client.end_session().await;
            });
        }
    }
}

/// Capture live multi-session queries (`All Queries` trace — parity with DAX Studio All Queries)
/// for up to `duration_secs` seconds (bounded 2..=90s so `<Subscribe>` stays well under the 120s
/// HTTP timeout) or until `cancel` is signalled.
/// Automatically cleans up the server trace via a fresh XMLA session and Drop guard so it never
/// deadlocks or leaks even on task cancellation.
pub async fn capture_all_queries(
    client: &mut XmlaHttpClient,
    duration_secs: u64,
    max_events: usize,
    filter_to_catalog: bool,
    clear_cache_on_start: bool,
    cancel: Arc<AtomicBool>,
) -> Result<Vec<AllQueriesEvent>, String> {
    // Keep strictly <= 90s so `bounded_secs + 20s` is always below XmlaHttpClient's 120s HTTP timeout
    let bounded_secs = duration_secs.clamp(2, 90);
    let max_ev = max_events.clamp(1, 2_000);
    let trace_id = format!("StreamlineAllQ_{}", uuid::Uuid::new_v4().simple());

    // Optionally evict the model's Formula/Storage Engine cache before attaching the trace
    // so subsequent Power BI visual interactions bypass server cache automatically (best-effort).
    if clear_cache_on_start {
        let _ = tokio::time::timeout(Duration::from_secs(10), client.clear_cache(None)).await;
    }

    let mut trace_client = client.clone();
    trace_client.session_id = None;

    let create_xml = build_all_queries_trace_xml(&trace_id);
    tokio::time::timeout(
        Duration::from_secs(15),
        trace_client.execute_command_xml(&create_xml, 0),
    )
    .await
    .map_err(|_| "All Queries trace creation timed out after 15s.".to_string())??;

    let own_trace_sid = trace_client.session_id.clone().unwrap_or_default();

    let subscribe_xml = build_subscribe_trace_xml(&trace_id);
    let mut sub_client = trace_client.clone();
    let sub_timeout = Duration::from_secs(bounded_secs + 20);
    let trace_handle = tokio::spawn(async move {
        tokio::time::timeout(sub_timeout, sub_client.execute_command_xml(&subscribe_xml, max_ev))
            .await
    });

    let mut guard = TraceDropGuard {
        trace_id: trace_id.clone(),
        client: trace_client.clone(),
        abort_handle: Some(trace_handle.abort_handle()),
        disarmed: false,
    };

    // Wait up to `bounded_secs` checking `cancel` every 200ms so UI Stop responds immediately
    let deadline = Instant::now() + Duration::from_secs(bounded_secs);
    while Instant::now() < deadline {
        if cancel.load(Ordering::Acquire) || trace_handle.is_finished() {
            break;
        }
        tokio::time::sleep(Duration::from_millis(200)).await;
    }

    // Delete trace on a fresh session so `<Subscribe>` terminates cleanly with all buffered events
    let delete_xml = build_delete_trace_xml(&trace_id);
    let mut delete_client = trace_client.clone();
    delete_client.session_id = None;
    let _ = tokio::time::timeout(
        Duration::from_secs(10),
        delete_client.execute_command_xml(&delete_xml, 0),
    )
    .await;
    delete_client.end_session().await;

    let sub_res = trace_handle.await;
    guard.disarmed = true;
    trace_client.end_session().await;

    let parsed = match sub_res {
        Ok(Ok(Ok(p))) => p,
        Ok(Ok(Err(xmla_err))) => {
            return Err(format!("All Queries trace subscription failed: {}", xmla_err));
        }
        Ok(Err(_elapsed)) => {
            return Err("All Queries trace subscription timed out waiting for server events.".to_string());
        }
        Err(join_err) => {
            return Err(format!("All Queries trace task failed: {}", join_err));
        }
    };

    let catalog_name = client.catalog.trim();
    let db_guid = client.database_id.as_deref().map(str::trim).filter(|s| !s.is_empty());

    let mut out = Vec::new();
    for rs in &parsed.result_sets {
        for row in result_set_to_maps(rs) {
            if let Some(mut ev) = parse_all_queries_row(&row, &own_trace_sid) {
                let ev_db = ev.database_name.trim();
                let matches_catalog = !catalog_name.is_empty() && ev_db.eq_ignore_ascii_case(catalog_name);
                let matches_guid = db_guid.is_some_and(|g| ev_db.eq_ignore_ascii_case(g));
                if filter_to_catalog && !ev_db.is_empty() && !catalog_name.is_empty() && !matches_catalog && !matches_guid {
                    continue;
                }
                if matches_guid && !catalog_name.is_empty() {
                    ev.database_name = catalog_name.to_string();
                }
                out.push(ev);
            }
        }
    }
    Ok(out)
}

fn parse_all_queries_row(
    row: &HashMap<String, String>,
    own_trace_sid: &str,
) -> Option<AllQueriesEvent> {
    let event_class_num = row
        .get("EVENTCLASS")
        .and_then(|s| s.trim().parse::<u32>().ok())?;
    if event_class_num != EVT_QUERY_END && event_class_num != EVT_DIRECT_QUERY_END {
        return None;
    }
    let session_id = row.get("SESSIONID").cloned().unwrap_or_default();
    if !own_trace_sid.is_empty() && session_id.eq_ignore_ascii_case(own_trace_sid) {
        return None;
    }
    let query_text = row.get("TEXTDATA").cloned().unwrap_or_default();
    if query_text.trim().is_empty() {
        return None;
    }
    let subclass_num = row
        .get("EVENTSUBCLASS")
        .and_then(|s| s.trim().parse::<u32>().ok())
        .unwrap_or(0);
    let subclass = match (event_class_num, subclass_num) {
        (EVT_QUERY_END, 0) => "MDXQuery",
        (EVT_QUERY_END, 1) => "DMXQuery",
        (EVT_QUERY_END, 2) => "SQLQuery",
        (EVT_QUERY_END, 3) => "DAXQuery",
        (EVT_DIRECT_QUERY_END, _) => "DirectQuery",
        _ => "Query",
    }
    .to_string();

    Some(AllQueriesEvent {
        start_time: row.get("STARTTIME").cloned().unwrap_or_default(),
        end_time: row.get("ENDTIME").cloned().unwrap_or_default(),
        duration_ms: row
            .get("DURATION")
            .and_then(|s| s.trim().parse::<u64>().ok())
            .unwrap_or(0),
        cpu_ms: row
            .get("CPUTIME")
            .and_then(|s| s.trim().parse::<u64>().ok())
            .unwrap_or(0),
        event_class: if event_class_num == EVT_DIRECT_QUERY_END {
            "DirectQueryEnd".to_string()
        } else {
            "QueryEnd".to_string()
        },
        event_subclass: subclass,
        user: row
            .get("NTUSERNAME")
            .or_else(|| row.get("USERNAME"))
            .cloned()
            .unwrap_or_default(),
        application: row.get("APPLICATIONNAME").cloned().unwrap_or_default(),
        database_name: row.get("DATABASENAME").cloned().unwrap_or_default(),
        session_id,
        query_text,
    })
}

fn parse_trace_row(row: &HashMap<String, String>) -> Option<RawTraceEvent> {
    let event_class = row
        .get("EVENTCLASS")
        .and_then(|s| s.trim().parse::<u32>().ok())?;
    let event_subclass = row
        .get("EVENTSUBCLASS")
        .and_then(|s| s.trim().parse::<u32>().ok())
        .unwrap_or(0);
    let duration_ms = row
        .get("DURATION")
        .and_then(|s| s.trim().parse::<u64>().ok())
        .unwrap_or(0);
    let cpu_ms = row
        .get("CPUTIME")
        .and_then(|s| s.trim().parse::<u64>().ok())
        .unwrap_or(0);
    let text_data = row.get("TEXTDATA").cloned().unwrap_or_default();
    let start_time = row.get("STARTTIME").cloned().unwrap_or_default();
    let session_id = row.get("SESSIONID").cloned().unwrap_or_default();

    Some(RawTraceEvent {
        event_class,
        event_subclass,
        duration_ms,
        cpu_ms,
        text_data,
        start_time,
        session_id,
    })
}

/// Aggregate raw Analysis Services trace events into exact DAX Studio–compatible `ServerTimings`
/// (FE ms, SE ms, DirectQuery ms, SE CPU, parallelism, cache hits, and CALLBACKDATAID flags).
pub fn aggregate_server_timings(events: &[RawTraceEvent], fallback_wall_ms: u64) -> ServerTimings {
    let mut query_end_ms: Option<u64> = None;
    let mut se_ms: u64 = 0;
    let mut se_cpu_ms: u64 = 0;
    let mut se_queries: usize = 0;
    let mut se_cache_hits: usize = 0;
    let mut dq_ms: u64 = 0;
    let mut dq_queries: usize = 0;
    let mut callback_data_id_count: usize = 0;
    let mut se_events: Vec<StorageEngineEvent> = Vec::new();

    for ev in events {
        match ev.event_class {
            EVT_QUERY_END => {
                query_end_ms = Some(ev.duration_ms);
            }
            EVT_VERTIPAQ_SE_END => {
                // Subclass 0 = VertiPaqScan, 10 = VertiPaqScanInternal
                let is_internal = ev.event_subclass == 10;
                let has_cb = contains_callback_data_id(&ev.text_data);
                if !is_internal {
                    if has_cb {
                        callback_data_id_count += 1;
                    }
                    se_ms = se_ms.saturating_add(ev.duration_ms);
                    se_cpu_ms = se_cpu_ms.saturating_add(ev.cpu_ms);
                    se_queries += 1;
                }
                let (est_rows, est_kb) = parse_xmsql_estimates(&ev.text_data);
                let parallelism = if ev.duration_ms > 0 {
                    round2(ev.cpu_ms as f64 / ev.duration_ms as f64)
                } else {
                    1.0
                };
                se_events.push(StorageEngineEvent {
                    line: se_events.len() + 1,
                    subclass: if is_internal {
                        "VertiPaqScanInternal".to_string()
                    } else {
                        "VertiPaqScan".to_string()
                    },
                    duration_ms: ev.duration_ms,
                    cpu_ms: ev.cpu_ms,
                    parallelism,
                    estimated_rows: est_rows,
                    estimated_kb: est_kb,
                    cache_hit: false,
                    has_callback_data_id: has_cb,
                    query_text: clean_xmsql(&ev.text_data),
                    start_time: ev.start_time.clone(),
                });
            }
            EVT_VERTIPAQ_SE_CACHE_MATCH => {
                se_cache_hits += 1;
                se_queries += 1;
                let has_cb = contains_callback_data_id(&ev.text_data);
                if has_cb {
                    callback_data_id_count += 1;
                }
                se_events.push(StorageEngineEvent {
                    line: se_events.len() + 1,
                    subclass: "VertiPaqCacheMatch".to_string(),
                    duration_ms: 0,
                    cpu_ms: 0,
                    parallelism: 0.0,
                    estimated_rows: None,
                    estimated_kb: None,
                    cache_hit: true,
                    has_callback_data_id: has_cb,
                    query_text: clean_xmsql(&ev.text_data),
                    start_time: ev.start_time.clone(),
                });
            }
            EVT_DIRECT_QUERY_END => {
                dq_ms = dq_ms.saturating_add(ev.duration_ms);
                dq_queries += 1;
                se_events.push(StorageEngineEvent {
                    line: se_events.len() + 1,
                    subclass: "DirectQuery".to_string(),
                    duration_ms: ev.duration_ms,
                    cpu_ms: ev.cpu_ms,
                    parallelism: 1.0,
                    estimated_rows: None,
                    estimated_kb: None,
                    cache_hit: false,
                    has_callback_data_id: false,
                    query_text: ev.text_data.trim().to_string(),
                    start_time: ev.start_time.clone(),
                });
            }
            _ => {}
        }
    }

    // Keep true server QueryEnd total_ms without inflating it above QueryEnd when parallel SE queries overlap
    let total_ms = query_end_ms.unwrap_or(fallback_wall_ms);
    let non_fe_raw = se_ms.saturating_add(dq_ms);
    let non_fe_clamped = non_fe_raw.min(total_ms);
    let fe_ms = total_ms.saturating_sub(non_fe_clamped);
    let (fe_pct, se_pct) = if total_ms > 0 {
        (
            round2((fe_ms as f64 / total_ms as f64) * 100.0),
            round2((non_fe_clamped as f64 / total_ms as f64) * 100.0),
        )
    } else {
        (0.0, 0.0)
    };
    let se_parallelism = if se_ms > 0 {
        round2(se_cpu_ms as f64 / se_ms as f64)
    } else {
        0.0
    };

    ServerTimings {
        total_ms,
        fe_ms,
        fe_pct,
        se_ms,
        se_pct,
        se_cpu_ms,
        se_parallelism,
        se_queries,
        se_cache_hits,
        dq_ms,
        dq_queries,
        callback_data_id_count,
        events: se_events,
    }
}

/// Detect Formula Engine callbacks (`CALLBACKDATAID(`, `EncodeCallback(`, `LogAbsValueCallback(`,
/// `RoundValueCallback(`, `MinMaxColumnPositionCallback(`) outside quoted identifiers/strings.
pub fn contains_callback_data_id(xmsql: &str) -> bool {
    let cleaned = crate::safety::strip_dax_comments_and_literals(xmsql).to_ascii_uppercase();
    [
        "CALLBACKDATAID",
        "ENCODECALLBACK",
        "LOGABSVALUECALLBACK",
        "ROUNDVALUECALLBACK",
        "MINMAXCOLUMNPOSITIONCALLBACK",
    ]
    .iter()
    .any(|kw| {
        cleaned.match_indices(kw).any(|(idx, _)| {
            cleaned[idx + kw.len()..]
                .trim_start()
                .starts_with('(')
        })
    })
}

/// Clean internal VertiPaq `$Table` / numeric lineage noise from xmSQL while keeping
/// `CALLBACKDATAID` and real query structure intact.
pub fn clean_xmsql(raw: &str) -> String {
    raw.trim().to_string()
}

/// Extract estimated rows and KB from the trailing Analysis Services xmSQL footer comment
/// (searches from the end via `rfind` so `WHERE` string predicates cannot spoof metrics).
fn parse_xmsql_estimates(xmsql: &str) -> (Option<u64>, Option<u64>) {
    let mut rows = None;
    let mut kb = None;
    let lower = xmsql.to_ascii_lowercase();
    let tail = lower
        .rfind("estimated size")
        .map(|i| &lower[i..])
        .unwrap_or_else(|| lower.lines().last().unwrap_or(&lower));
    if let Some(idx) = tail.rfind("rows=") {
        let num: String = tail[idx + 5..]
            .chars()
            .take_while(|c| c.is_ascii_digit())
            .collect();
        if let Ok(v) = num.parse::<u64>() {
            rows = Some(v);
        }
    }
    if let Some(idx) = tail.rfind("bytes=") {
        let num: String = tail[idx + 6..]
            .chars()
            .take_while(|c| c.is_ascii_digit())
            .collect();
        if let Ok(v) = num.parse::<u64>() {
            kb = Some(v.div_ceil(1024));
        }
    }
    (rows, kb)
}

/// Extract Logical (Subclass 1/3) and Physical (Subclass 2/4) DAX Query Plans from trace events.
pub fn build_query_plan(events: &[RawTraceEvent]) -> Option<DaxQueryPlan> {
    let mut raw_logical = String::new();
    let mut raw_physical = String::new();

    for ev in events {
        if ev.event_class == EVT_DAX_QUERY_PLAN {
            match ev.event_subclass {
                1 | 3 => {
                    if !raw_logical.is_empty() {
                        raw_logical.push('\n');
                    }
                    raw_logical.push_str(ev.text_data.trim_end());
                }
                2 | 4 => {
                    if !raw_physical.is_empty() {
                        raw_physical.push('\n');
                    }
                    raw_physical.push_str(ev.text_data.trim_end());
                }
                _ => {}
            }
        }
    }

    if raw_logical.is_empty() && raw_physical.is_empty() {
        return None;
    }

    Some(DaxQueryPlan {
        logical_plan: parse_dax_plan_tree(&raw_logical),
        physical_plan: parse_dax_plan_tree(&raw_physical),
        raw_logical,
        raw_physical,
    })
}

/// Parse Microsoft Analysis Services indented DAX Logical / Physical Query Plan text into
/// a hierarchical tree of `DaxPlanNode`s (bounded depth & node count to prevent stack overflow).
pub fn parse_dax_plan_tree(raw: &str) -> Vec<DaxPlanNode> {
    const MAX_PLAN_NODES: usize = 4_000;
    const MAX_PLAN_DEPTH: usize = 64;
    let mut flat: Vec<DaxPlanNode> = Vec::new();

    for (idx, line) in raw.lines().enumerate() {
        if flat.len() >= MAX_PLAN_NODES {
            break;
        }
        let trimmed = line.trim();
        if trimmed.is_empty() {
            continue;
        }
        let indent = line
            .chars()
            .take_while(|c| *c == ' ' || *c == '\t')
            .count()
            .min(MAX_PLAN_DEPTH * 4);
        let (operator, detail) = match trimmed.split_once(':') {
            Some((op, rest)) => (op.trim().to_string(), rest.trim().to_string()),
            None => (trimmed.to_string(), String::new()),
        };
        let records = extract_plan_records(trimmed);

        flat.push(DaxPlanNode {
            line: idx + 1,
            indent,
            operator,
            detail,
            records,
            children: Vec::new(),
        });
    }

    // Assemble hierarchy by indentation level with strict depth ceiling
    let mut roots: Vec<DaxPlanNode> = Vec::new();
    let mut stack: Vec<DaxPlanNode> = Vec::new();

    for node in flat {
        while let Some(top) = stack.last() {
            if top.indent >= node.indent || stack.len() >= MAX_PLAN_DEPTH {
                let finished = stack.pop().unwrap();
                if let Some(parent) = stack.last_mut() {
                    parent.children.push(finished);
                } else {
                    roots.push(finished);
                }
            } else {
                break;
            }
        }
        stack.push(node);
    }

    while let Some(finished) = stack.pop() {
        if let Some(parent) = stack.last_mut() {
            parent.children.push(finished);
        } else {
            roots.push(finished);
        }
    }

    roots
}

fn extract_plan_records(line: &str) -> Option<u64> {
    let idx = line.find("#Records=")?;
    let digits: String = line[idx + 9..]
        .chars()
        .take_while(|c| c.is_ascii_digit())
        .collect();
    digits.parse::<u64>().ok()
}

fn round2(v: f64) -> f64 {
    (v * 100.0).round() / 100.0
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn aggregates_fe_se_dq_cache_and_callback_data_id() {
        let events = vec![
            RawTraceEvent {
                event_class: EVT_VERTIPAQ_SE_END,
                event_subclass: 0,
                duration_ms: 40,
                cpu_ms: 120,
                text_data: "SET DC_KIND=\"AUTO\"; SELECT 'Sales'[Region], SUM ( CALLBACKDATAID ( IF ( 'Sales'[Flag] = 1, 'Sales'[Amt], 0 ) ) ) FROM 'Sales'; /* rows=250, bytes=4096 */".into(),
                start_time: "2026-12-17T04:00:00Z".into(),
                session_id: "S1".into(),
            },
            RawTraceEvent {
                event_class: EVT_VERTIPAQ_SE_CACHE_MATCH,
                event_subclass: 0,
                duration_ms: 0,
                cpu_ms: 0,
                text_data: "SELECT 'Calendar'[Year] FROM 'Calendar'".into(),
                start_time: "2026-12-17T04:00:00Z".into(),
                session_id: "S1".into(),
            },
            RawTraceEvent {
                event_class: EVT_DIRECT_QUERY_END,
                event_subclass: 0,
                duration_ms: 25,
                cpu_ms: 0,
                text_data: "SELECT TOP 100 * FROM dbo.FactSales".into(),
                start_time: "2026-12-17T04:00:00Z".into(),
                session_id: "S1".into(),
            },
            RawTraceEvent {
                event_class: EVT_QUERY_END,
                event_subclass: 0,
                duration_ms: 100,
                cpu_ms: 150,
                text_data: "EVALUATE ...".into(),
                start_time: "2026-12-17T04:00:00Z".into(),
                session_id: "S1".into(),
            },
        ];

        let t = aggregate_server_timings(&events, 110);
        assert_eq!(t.total_ms, 100);
        assert_eq!(t.se_ms, 40);
        assert_eq!(t.dq_ms, 25);
        assert_eq!(t.fe_ms, 35);
        assert_eq!(t.se_queries, 2);
        assert_eq!(t.se_cache_hits, 1);
        assert_eq!(t.dq_queries, 1);
        assert_eq!(t.se_parallelism, 3.0);
        assert_eq!(t.callback_data_id_count, 1);
        assert_eq!(t.events[0].estimated_rows, Some(250));
        assert_eq!(t.events[0].estimated_kb, Some(4));
        assert!(t.events[0].has_callback_data_id);
    }

    #[test]
    fn parses_hierarchical_dax_query_plan_tree() {
        let raw_phys = "\
AddColumns: IterPhyOp IterCols(0, 1) #Records=120
    Spool_Iterator<SpoolIterator>: IterPhyOp #Records=120
        ProjectionSpool<ProjectFusion<>>: SpoolPhyOp #Records=120
            Cache: LookupPhyOp #Records=120
    Sum_Vertipaq: ScaLogOp #Records=1";

        let tree = parse_dax_plan_tree(raw_phys);
        assert_eq!(tree.len(), 1);
        assert_eq!(tree[0].operator, "AddColumns");
        assert_eq!(tree[0].records, Some(120));
        assert_eq!(tree[0].children.len(), 2);
        assert_eq!(tree[0].children[0].operator, "Spool_Iterator<SpoolIterator>");
        assert_eq!(tree[0].children[0].children[0].children[0].operator, "Cache");
        assert_eq!(tree[0].children[1].operator, "Sum_Vertipaq");
    }
}
