//! Cold/Warm Cache & Query-Group Benchmark Runner.
//!
//! Solves DaxStudio#1483 (accurate FE/SE reporting in CLI), #1495 (TotalDirectQueryDurationMs),
//! #1498 (CALLBACKDATAID tracking), and #1510 (Query-Group multi-query benchmark mode).

use crate::models::{
    BenchmarkConfig, BenchmarkReport, BenchmarkRunSample, QueryGroupBenchmarkReport,
    QueryGroupItem, TimingSummaryStats,
};
use crate::trace;
use crate::xmla_http::XmlaHttpClient;
use std::time::Instant;

/// Run a cold/warm benchmark for a single DAX query on an XMLA connection.
/// Clears the model cache (`<ClearCache>`) before every cold iteration.
pub async fn run_benchmark(
    client: &mut XmlaHttpClient,
    query_name: &str,
    dax: &str,
    cfg: &BenchmarkConfig,
) -> Result<BenchmarkReport, String> {
    let cold_runs = cfg.cold_runs.min(50);
    let warm_runs = cfg.warm_runs.min(50);
    let mut samples = Vec::with_capacity(cold_runs.saturating_add(warm_runs));
    let mut warnings = Vec::new();
    let mut cache_cleared = false;

    // Cold runs (ClearCache before each run)
    for i in 0..cold_runs {
        match client.clear_cache(None).await {
            Ok(()) => cache_cleared = true,
            Err(e) => {
                if i == 0 {
                    warnings.push(format!(
                        "ClearCache failed (may require Semantic Model Admin / XMLA Read-Write): {}",
                        e
                    ));
                }
            }
        }
        let sample = execute_single_run(client, dax, i + 1, "cold", cfg, &mut warnings).await?;
        samples.push(sample);
    }

    // Warm runs (reuse warmed VertiPaq / FE cache)
    for i in 0..warm_runs {
        let sample = execute_single_run(client, dax, i + 1, "warm", cfg, &mut warnings).await?;
        samples.push(sample);
    }

    let cold_samples: Vec<&BenchmarkRunSample> =
        samples.iter().filter(|s| s.cache_state == "cold").collect();
    let warm_samples: Vec<&BenchmarkRunSample> =
        samples.iter().filter(|s| s.cache_state == "warm").collect();

    Ok(BenchmarkReport {
        query_name: query_name.to_string(),
        model: client.catalog.clone(),
        cache_cleared,
        cold_stats: compute_stats(&cold_samples),
        warm_stats: compute_stats(&warm_samples),
        samples,
        warnings,
    })
}

/// Run a multi-query benchmark suite (Query-Group execution mode — solves DaxStudio#1510).
pub async fn run_query_group_benchmark(
    client: &mut XmlaHttpClient,
    queries: &[QueryGroupItem],
    cfg: &BenchmarkConfig,
) -> Result<QueryGroupBenchmarkReport, String> {
    let mut results = Vec::with_capacity(queries.len());
    for item in queries {
        let rep = run_benchmark(client, &item.name, &item.query, cfg).await?;
        results.push(rep);
    }
    Ok(QueryGroupBenchmarkReport {
        model: client.catalog.clone(),
        executed_at_utc: chrono::Utc::now().to_rfc3339(),
        total_queries: results.len(),
        results,
    })
}

async fn execute_single_run(
    client: &mut XmlaHttpClient,
    dax: &str,
    iteration: usize,
    cache_state: &str,
    cfg: &BenchmarkConfig,
    warnings: &mut Vec<String>,
) -> Result<BenchmarkRunSample, String> {
    if cfg.collect_server_timings {
        let started = Instant::now();
        match trace::execute_with_trace(client, dax, cfg.max_rows, true, false).await {
            Ok((sets, timings_opt, _plan_opt, trace_warns)) => {
                let wall_ms = started.elapsed().as_millis() as u64;
                for w in trace_warns {
                    if !warnings.contains(&w) {
                        warnings.push(w);
                    }
                }
                let rows_returned = sets.first().map(|r| r.total_rows_read).unwrap_or(0);
                if let Some(t) = timings_opt {
                    return Ok(BenchmarkRunSample {
                        iteration,
                        cache_state: cache_state.to_string(),
                        total_ms: t.total_ms,
                        fe_ms: Some(t.fe_ms),
                        se_ms: Some(t.se_ms),
                        se_cpu_ms: Some(t.se_cpu_ms),
                        se_queries: Some(t.se_queries),
                        se_cache_hits: Some(t.se_cache_hits),
                        dq_ms: Some(t.dq_ms),
                        callback_data_id_count: Some(t.callback_data_id_count),
                        rows_returned,
                    });
                }
                // Query already ran once inside execute_with_trace — return immediately so we never double-execute a cold run!
                return Ok(BenchmarkRunSample {
                    iteration,
                    cache_state: cache_state.to_string(),
                    total_ms: wall_ms,
                    fe_ms: None,
                    se_ms: None,
                    se_cpu_ms: None,
                    se_queries: None,
                    se_cache_hits: None,
                    dq_ms: None,
                    callback_data_id_count: None,
                    rows_returned,
                });
            }
            Err(e) => {
                let msg = format!(
                    "Server Timings trace unavailable, falling back to wall-clock timing: {}",
                    e
                );
                if !warnings.contains(&msg) {
                    warnings.push(msg);
                }
            }
        }
    }

    let started = Instant::now();
    let sets = client.execute_statement(dax, cfg.max_rows).await?;
    let elapsed = started.elapsed().as_millis() as u64;
    let rows_returned = sets.first().map(|r| r.total_rows_read).unwrap_or(0);

    Ok(BenchmarkRunSample {
        iteration,
        cache_state: cache_state.to_string(),
        total_ms: elapsed,
        fe_ms: None,
        se_ms: None,
        se_cpu_ms: None,
        se_queries: None,
        se_cache_hits: None,
        dq_ms: None,
        callback_data_id_count: None,
        rows_returned,
    })
}

pub fn compute_stats(samples: &[&BenchmarkRunSample]) -> Option<TimingSummaryStats> {
    if samples.is_empty() {
        return None;
    }

    let mut totals: Vec<u64> = samples.iter().map(|s| s.total_ms).collect();
    totals.sort_unstable();
    let count = totals.len();
    let min_ms = totals[0];
    let max_ms = totals[count - 1];
    let avg_ms = round2(totals.iter().sum::<u64>() as f64 / count as f64);
    let median_ms = if count % 2 == 1 {
        totals[count / 2] as f64
    } else {
        (totals[count / 2 - 1] + totals[count / 2]) as f64 / 2.0
    };
    let p95_idx = (((count as f64) * 0.95).ceil() as usize)
        .saturating_sub(1)
        .min(count - 1);
    let p95_ms = totals[p95_idx] as f64;

    let avg_opt = |vals: Vec<u64>| -> Option<f64> {
        if vals.is_empty() {
            None
        } else {
            Some(round2(vals.iter().sum::<u64>() as f64 / vals.len() as f64))
        }
    };

    let avg_fe_ms = avg_opt(samples.iter().filter_map(|s| s.fe_ms).collect());
    let avg_se_ms = avg_opt(samples.iter().filter_map(|s| s.se_ms).collect());
    let avg_dq_ms = avg_opt(samples.iter().filter_map(|s| s.dq_ms).collect());
    let avg_se_queries = avg_opt(
        samples
            .iter()
            .filter_map(|s| s.se_queries.map(|v| v as u64))
            .collect(),
    );
    let callback_data_id_runs = samples
        .iter()
        .filter(|s| s.callback_data_id_count.unwrap_or(0) > 0)
        .count();

    Some(TimingSummaryStats {
        count,
        min_ms,
        median_ms,
        avg_ms,
        p95_ms,
        max_ms,
        avg_fe_ms,
        avg_se_ms,
        avg_dq_ms,
        avg_se_queries,
        callback_data_id_runs,
    })
}

fn round2(v: f64) -> f64 {
    (v * 100.0).round() / 100.0
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn computes_accurate_benchmark_percentiles_and_fe_se_averages() {
        let s1 = BenchmarkRunSample {
            iteration: 1,
            cache_state: "cold".into(),
            total_ms: 120,
            fe_ms: Some(30),
            se_ms: Some(90),
            se_cpu_ms: Some(180),
            se_queries: Some(4),
            se_cache_hits: Some(0),
            dq_ms: Some(0),
            callback_data_id_count: Some(1),
            rows_returned: 50,
        };
        let s2 = BenchmarkRunSample {
            iteration: 2,
            cache_state: "cold".into(),
            total_ms: 100,
            fe_ms: Some(20),
            se_ms: Some(80),
            se_cpu_ms: Some(160),
            se_queries: Some(4),
            se_cache_hits: Some(0),
            dq_ms: Some(0),
            callback_data_id_count: Some(0),
            rows_returned: 50,
        };
        let s3 = BenchmarkRunSample {
            iteration: 3,
            cache_state: "cold".into(),
            total_ms: 140,
            fe_ms: Some(40),
            se_ms: Some(100),
            se_cpu_ms: Some(200),
            se_queries: Some(4),
            se_cache_hits: Some(0),
            dq_ms: Some(0),
            callback_data_id_count: Some(1),
            rows_returned: 50,
        };
        let stats = compute_stats(&[&s1, &s2, &s3]).unwrap();
        assert_eq!(stats.min_ms, 100);
        assert_eq!(stats.median_ms, 120.0);
        assert_eq!(stats.max_ms, 140);
        assert_eq!(stats.avg_fe_ms, Some(30.0));
        assert_eq!(stats.avg_se_ms, Some(90.0));
        assert_eq!(stats.callback_data_id_runs, 2);
    }
}
