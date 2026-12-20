//! Concurrent Load Tester (Fabric / Power BI Capacity Stress Test).
//!
//! Spawns a bounded Tokio virtual-user pool (`1..=32` users, max `500` total executions, max `180s`)
//! executing a single DAX query or a multi-visual playlist (e.g., imported from All Queries Trace),
//! reporting throughput (`queries/sec`), Min/p50/p90/p95/p99/Max latencies, latency histogram,
//! per-query latency breakdown, and `429`/throttling/timeout error classification.

use crate::models::{
    DaxTarget, LoadTestConfig, LoadTestLatencyBucket, LoadTestQuerySummary, LoadTestReport,
};
use crate::safety::validate_read_only_dax;
use std::collections::HashMap;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::Arc;
use std::time::{Duration, Instant};
use tokio::task::JoinSet;

const MAX_VIRTUAL_USERS: usize = 32;
const MAX_ITERATIONS_PER_USER: usize = 100;
const MAX_TOTAL_EXECUTIONS: usize = 500;
const MAX_PLAYLIST_QUERIES: usize = 200;
const MAX_DURATION_SECS: u64 = 180;
const MAX_RAMP_MS: u64 = 5_000;
const MAX_ROWS_PER_QUERY: usize = 5_000;

#[derive(Debug, Clone)]
pub struct LoadTestSample {
    pub query_name: String,
    pub latency_ms: u64,
    pub ok: bool,
    pub error: Option<String>,
}

/// Run a bounded, immediately-cancellable concurrent load test against `target`.
///
/// Resolves workspace/dataset context ONCE before spawning virtual users so REST discovery
/// calls are never repeated inside the query latency timer, and aborts all in-flight worker
/// tasks immediately when `cancel` flips true.
pub async fn run_load_test(
    target: &DaxTarget,
    token: Option<&str>,
    model_label: &str,
    cfg: &LoadTestConfig,
    cancel: Arc<AtomicBool>,
) -> Result<LoadTestReport, String> {
    if cfg.queries.is_empty() {
        return Err("Load test requires at least one DAX query.".to_string());
    }
    if cfg.queries.len() > MAX_PLAYLIST_QUERIES {
        return Err(format!(
            "Load test playlist contains {} queries (max {}).",
            cfg.queries.len(),
            MAX_PLAYLIST_QUERIES
        ));
    }
    for q in &cfg.queries {
        validate_read_only_dax(&q.query)?;
    }

    let users = cfg.virtual_users.clamp(1, MAX_VIRTUAL_USERS);
    let max_iters_for_cap = (MAX_TOTAL_EXECUTIONS / users).max(1);
    let iters = cfg
        .iterations_per_user
        .clamp(1, MAX_ITERATIONS_PER_USER)
        .min(max_iters_for_cap);
    let max_dur = Duration::from_secs(cfg.max_duration_secs.clamp(5, MAX_DURATION_SECS));
    let ramp_ms = cfg.ramp_up_ms.min(MAX_RAMP_MS);
    let max_rows = cfg.max_rows.clamp(1, MAX_ROWS_PER_QUERY);

    // Pre-resolve Power BI workspace/dataset ONCE before spawning workers to avoid firing
    // 2x REST discovery requests per virtual-user query inside the latency timer.
    let mut pre_errors: Vec<String> = Vec::new();
    let effective_target: DaxTarget = match target {
        DaxTarget::PowerBiXmla {
            endpoint,
            workspace_id,
            model,
            dataset_id,
        } => {
            if let Some(tok) = token {
                if let Some(ctx) = crate::resolve_pbi_context(
                    tok,
                    endpoint,
                    workspace_id.as_deref(),
                    model,
                    dataset_id.as_deref(),
                )
                .await
                {
                    if !ctx.is_on_dedicated_capacity {
                        if let Some(did) = ctx.dataset_id {
                            DaxTarget::PowerBiRest {
                                workspace_id: ctx.workspace_id,
                                dataset_id: did,
                                model: ctx.model_name.unwrap_or_else(|| model.clone()),
                            }
                        } else {
                            target.clone()
                        }
                    } else {
                        DaxTarget::PowerBiXmla {
                            endpoint: endpoint.clone(),
                            workspace_id: Some(ctx.workspace_id),
                            model: ctx.model_name.unwrap_or_else(|| model.clone()),
                            dataset_id: ctx.dataset_id,
                        }
                    }
                } else {
                    target.clone()
                }
            } else {
                target.clone()
            }
        }
        _ => target.clone(),
    };

    // Optional ClearCache warmup (default OFF — safe for Prod)
    if cfg.clear_cache_before && !cancel.load(Ordering::Acquire) {
        let cc_target = match &effective_target {
            DaxTarget::PowerBiXmla { endpoint, model, .. } => Some((endpoint.as_str(), model.as_str())),
            DaxTarget::AzureAs { server, database } => Some((server.as_str(), database.as_str())),
            _ => None,
        };
        if let (Some((ep, cat)), Some(tok)) = (cc_target, token) {
            match tokio::time::timeout(
                Duration::from_secs(20),
                crate::xmla_http::XmlaHttpClient::connect(ep, cat, tok),
            )
            .await
            {
                Ok(Ok(mut client)) => {
                    if let Err(e) = client.clear_cache(None).await {
                        pre_errors.push(format!("ClearCache warning: {}", e));
                    }
                    client.end_session().await;
                }
                Ok(Err(e)) => pre_errors.push(format!("ClearCache connection failed: {}", e)),
                Err(_) => pre_errors.push("ClearCache timed out after 20s.".to_string()),
            }
        }
    }

    let started = Instant::now();
    let deadline = started + max_dur;
    let queries = Arc::new(cfg.queries.clone());
    let target_arc = Arc::new(effective_target);
    let token_arc = token.map(|s| Arc::new(s.to_string()));

    let mut set: JoinSet<Vec<LoadTestSample>> = JoinSet::new();

    for user_idx in 0..users {
        let q_list = Arc::clone(&queries);
        let tgt = Arc::clone(&target_arc);
        let tok = token_arc.clone();
        let cancel_flag = Arc::clone(&cancel);
        let stagger = Duration::from_millis(ramp_ms.saturating_mul(user_idx as u64));

        set.spawn(async move {
            let mut local_samples = Vec::with_capacity(iters);

            if !stagger.is_zero() {
                let ramp_end = Instant::now() + stagger;
                while Instant::now() < ramp_end && Instant::now() < deadline {
                    if cancel_flag.load(Ordering::Acquire) {
                        return local_samples;
                    }
                    tokio::time::sleep(Duration::from_millis(40)).await;
                }
            }

            // For XMLA/AzureAS targets, establish ONE session per virtual user before timing queries
            let mut xmla_session = match tgt.as_ref() {
                DaxTarget::PowerBiXmla { endpoint, model, .. } => {
                    if let Some(ref t) = tok {
                        crate::xmla_http::XmlaHttpClient::connect(endpoint, model, t).await.ok()
                    } else {
                        None
                    }
                }
                DaxTarget::AzureAs { server, database } => {
                    if let Some(ref t) = tok {
                        crate::xmla_http::XmlaHttpClient::connect(server, database, t).await.ok()
                    } else {
                        None
                    }
                }
                _ => None,
            };

            for iter_idx in 0..iters {
                if cancel_flag.load(Ordering::Acquire) || Instant::now() >= deadline {
                    break;
                }
                let item = &q_list[(user_idx + iter_idx) % q_list.len()];
                let q_start = Instant::now();
                let remaining = deadline.saturating_duration_since(Instant::now());
                if remaining.is_zero() {
                    break;
                }

                let outcome: Result<Result<(), String>, _> = if let Some(ref mut client) = xmla_session {
                    tokio::time::timeout(remaining, async {
                        client.execute_statement(&item.query, max_rows).await.map(|_| ())
                    })
                    .await
                } else {
                    tokio::time::timeout(remaining, async {
                        crate::DaxEngine::execute_query(
                            &tgt,
                            tok.as_deref().map(String::as_str),
                            &item.query,
                            max_rows,
                            false,
                            false,
                            false,
                        )
                        .await
                        .map(|_| ())
                    })
                    .await
                };

                match outcome {
                    Ok(Ok(())) => {
                        local_samples.push(LoadTestSample {
                            query_name: item.name.clone(),
                            latency_ms: q_start.elapsed().as_millis() as u64,
                            ok: true,
                            error: None,
                        });
                    }
                    Ok(Err(e)) => {
                        local_samples.push(LoadTestSample {
                            query_name: item.name.clone(),
                            latency_ms: q_start.elapsed().as_millis() as u64,
                            ok: false,
                            error: Some(e),
                        });
                    }
                    Err(_) => {
                        local_samples.push(LoadTestSample {
                            query_name: item.name.clone(),
                            latency_ms: q_start.elapsed().as_millis() as u64,
                            ok: false,
                            error: Some("Query execution timed out (load test duration limit reached).".to_string()),
                        });
                        break;
                    }
                }
            }

            if let Some(mut client) = xmla_session {
                client.end_session().await;
            }
            local_samples
        });
    }

    // Supervisor loop: immediately abort all in-flight virtual users if `cancel` flips true
    let mut all_samples: Vec<LoadTestSample> = Vec::new();
    let mut aborted = false;
    while !set.is_empty() {
        if cancel.load(Ordering::Acquire) {
            aborted = true;
            set.abort_all();
            break;
        }
        tokio::select! {
            res = set.join_next() => {
                match res {
                    Some(Ok(mut batch)) => all_samples.append(&mut batch),
                    Some(Err(_)) => {}
                    None => break,
                }
            }
            _ = tokio::time::sleep(Duration::from_millis(60)) => {}
        }
    }
    if aborted {
        while set.join_next().await.is_some() {}
    }

    let elapsed_ms = started.elapsed().as_millis().max(1) as u64;
    let was_cancelled = aborted || cancel.load(Ordering::Acquire);
    let mut rep = aggregate_load_test_samples(
        model_label,
        users,
        elapsed_ms,
        was_cancelled,
        &all_samples,
    );
    for pe in pre_errors {
        if rep.sample_errors.len() < 10 {
            rep.sample_errors.push(pe);
        }
    }
    Ok(rep)
}

/// Pure, deterministic aggregation of concurrent load-test samples into percentiles,
/// histogram buckets, throttling/timeout counts, and per-query summaries.
pub fn aggregate_load_test_samples(
    model: &str,
    virtual_users: usize,
    elapsed_ms: u64,
    cancelled: bool,
    samples: &[LoadTestSample],
) -> LoadTestReport {
    let total = samples.len();
    let mut succeeded = 0usize;
    let mut failed = 0usize;
    let mut throttled_429 = 0usize;
    let mut timeouts = 0usize;
    let mut sample_errors: Vec<String> = Vec::new();

    let mut all_latencies: Vec<u64> = Vec::with_capacity(total);
    let mut per_q_map: HashMap<String, Vec<&LoadTestSample>> = HashMap::new();

    for s in samples {
        all_latencies.push(s.latency_ms);
        per_q_map.entry(s.query_name.clone()).or_default().push(s);
        if s.ok {
            succeeded += 1;
        } else {
            failed += 1;
            if let Some(ref err) = s.error {
                let low = err.to_ascii_lowercase();
                if low.contains("429")
                    || low.contains("throttl")
                    || low.contains("capacity")
                    || low.contains("too many requests")
                {
                    throttled_429 += 1;
                }
                if low.contains("timed out") || low.contains("timeout") {
                    timeouts += 1;
                }
                if sample_errors.len() < 10 && !sample_errors.contains(err) {
                    sample_errors.push(err.clone());
                }
            }
        }
    }

    all_latencies.sort_unstable();
    let min_ms = all_latencies.first().copied().unwrap_or(0);
    let max_ms = all_latencies.last().copied().unwrap_or(0);
    let avg_ms = if all_latencies.is_empty() {
        0.0
    } else {
        round2(all_latencies.iter().map(|&v| v as f64).sum::<f64>() / all_latencies.len() as f64)
    };
    let p50_ms = percentile(&all_latencies, 50.0);
    let p90_ms = percentile(&all_latencies, 90.0);
    let p95_ms = percentile(&all_latencies, 95.0);
    let p99_ms = percentile(&all_latencies, 99.0);
    let qps = if elapsed_ms > 0 {
        round2((total as f64) / (elapsed_ms as f64 / 1000.0))
    } else {
        0.0
    };

    let histogram = build_histogram(&all_latencies);

    let mut per_query: Vec<LoadTestQuerySummary> = per_q_map
        .into_iter()
        .map(|(name, list)| {
            let mut lats: Vec<u64> = list.iter().map(|s| s.latency_ms).collect();
            lats.sort_unstable();
            let ok_cnt = list.iter().filter(|s| s.ok).count();
            LoadTestQuerySummary {
                query_name: name,
                executions: list.len(),
                successes: ok_cnt,
                errors: list.len().saturating_sub(ok_cnt),
                min_ms: lats.first().copied().unwrap_or(0),
                p50_ms: percentile(&lats, 50.0),
                p95_ms: percentile(&lats, 95.0),
                max_ms: lats.last().copied().unwrap_or(0),
            }
        })
        .collect();
    per_query.sort_by(|a, b| a.query_name.cmp(&b.query_name));

    LoadTestReport {
        model: model.to_string(),
        executed_at_utc: chrono::Utc::now().to_rfc3339(),
        virtual_users,
        total_executions: total,
        succeeded,
        failed,
        throttled_429,
        timeouts,
        cancelled,
        elapsed_ms,
        queries_per_sec: qps,
        min_ms,
        p50_ms,
        p90_ms,
        p95_ms,
        p99_ms,
        max_ms,
        avg_ms,
        histogram,
        per_query,
        sample_errors,
    }
}

fn percentile(sorted: &[u64], pct: f64) -> f64 {
    if sorted.is_empty() {
        return 0.0;
    }
    if sorted.len() == 1 {
        return sorted[0] as f64;
    }
    let rank = (pct / 100.0) * (sorted.len() - 1) as f64;
    let lo = rank.floor() as usize;
    let hi = rank.ceil() as usize;
    let frac = rank - lo as f64;
    let val = sorted[lo] as f64 + frac * (sorted[hi] as f64 - sorted[lo] as f64);
    round2(val)
}

fn build_histogram(sorted: &[u64]) -> Vec<LoadTestLatencyBucket> {
    if sorted.is_empty() {
        return vec![];
    }
    let min_v = sorted[0];
    let max_v = sorted[sorted.len() - 1];
    if min_v == max_v {
        return vec![LoadTestLatencyBucket {
            label: format!("{} ms", min_v),
            min_ms: min_v,
            max_ms: max_v,
            count: sorted.len(),
        }];
    }

    let bucket_count = 6usize;
    let span = (max_v - min_v).max(1);
    let step = ((span as f64) / (bucket_count as f64)).ceil().max(1.0) as u64;
    let mut buckets = Vec::with_capacity(bucket_count);

    for i in 0..bucket_count {
        let lo = min_v + step * (i as u64);
        let hi = if i == bucket_count - 1 {
            max_v
        } else {
            (lo + step - 1).min(max_v)
        };
        if lo > max_v {
            break;
        }
        let cnt = sorted
            .iter()
            .filter(|&&v| v >= lo && (v <= hi || i == bucket_count - 1))
            .count();
        buckets.push(LoadTestLatencyBucket {
            label: format!("{}–{} ms", lo, hi),
            min_ms: lo,
            max_ms: hi,
            count: cnt,
        });
    }
    buckets
}

fn round2(v: f64) -> f64 {
    (v * 100.0).round() / 100.0
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn aggregates_percentiles_histogram_and_throttling_errors() {
        let samples = vec![
            LoadTestSample { query_name: "Visual 1".into(), latency_ms: 100, ok: true, error: None },
            LoadTestSample { query_name: "Visual 1".into(), latency_ms: 150, ok: true, error: None },
            LoadTestSample { query_name: "Visual 1".into(), latency_ms: 200, ok: true, error: None },
            LoadTestSample { query_name: "Visual 2".into(), latency_ms: 400, ok: true, error: None },
            LoadTestSample {
                query_name: "Visual 2".into(),
                latency_ms: 1200,
                ok: false,
                error: Some("HTTP 429 Too Many Requests: capacity throttled".into()),
            },
        ];

        let rep = aggregate_load_test_samples("Sales", 4, 2000, false, &samples);
        assert_eq!(rep.total_executions, 5);
        assert_eq!(rep.succeeded, 4);
        assert_eq!(rep.failed, 1);
        assert_eq!(rep.throttled_429, 1);
        assert_eq!(rep.min_ms, 100);
        assert_eq!(rep.p50_ms, 200.0);
        assert_eq!(rep.max_ms, 1200);
        assert_eq!(rep.queries_per_sec, 2.5);
        assert_eq!(rep.per_query.len(), 2);
        assert!(!rep.histogram.is_empty());
    }
}
