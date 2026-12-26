//! `streamline ci` PR Impact & Quality Gate Engine (v1.0.0).
//!
//! Combines in one fast pure-Rust offline pass:
//! 1. 36-Rule Best Practice Analyzer (BPA) health score & severity gate
//! 2. End-to-End Cross-Stack Lineage + Blast Radius (PBIP/TMDL + .Report/.pbix + local repo .ipynb/.py/.sql)
//! 3. Unused Measures & Orphan Columns Audit
//! 4. Optional `.vpax` Before vs. After Optimization / Memory Growth Diff
//! 5. Ready-to-post GitHub / Azure DevOps Pull Request Markdown Summary

use crate::bpa::run_bpa;
use crate::e2e_lineage::{build_e2e_lineage_v2, discover_and_parse_pbip_report};
use crate::models::{CiGateConfig, CiGateReport, CiGateViolation};
use crate::tmdl::{load_tmdl_expressions, load_tmdl_folder};
use crate::upstream_parser::scan_local_repo_upstream_with_runtime;
use crate::vpax_diff::diff_vpax_files;
use std::path::Path;

#[allow(clippy::too_many_arguments)]
pub fn evaluate_ci_gate(
    tmdl_path: &Path,
    report_path: Option<&Path>,
    repo_path: Option<&Path>,
    before_vpax: Option<&Path>,
    after_vpax: Option<&Path>,
    focus_node: Option<&str>,
    cfg: &CiGateConfig,
) -> Result<CiGateReport, String> {
    let (schema, offline_vp) = load_tmdl_folder(tmdl_path)?;
    let shared_exprs = load_tmdl_expressions(tmdl_path);
    let model_name = schema.database_name.clone();

    let bpa = run_bpa(Some(&schema), Some(&offline_vp), "tmdl", None);

    // Discover local PBIP/.pbix report (explicit or auto-discovered sibling *.Report)
    let rep_target = report_path.unwrap_or(tmdl_path);
    let parsed_report = discover_and_parse_pbip_report(rep_target)?;
    let reports: Vec<_> = parsed_report.into_iter().collect();

    // Optional local repo upstream notebooks / dbt manifest.json / OpenLineage / PySpark / SQL scripts (M07)
    let (up_nodes, up_edges, up_col_edges, runtime_sources) = match repo_path {
        Some(rp) => scan_local_repo_upstream_with_runtime(rp)?,
        None => (Vec::new(), Vec::new(), Vec::new(), Vec::new()),
    };

    let mut lineage = build_e2e_lineage_v2(
        std::slice::from_ref(&schema),
        None,
        &shared_exprs,
        &reports,
        &[],
        &[],
        &up_nodes,
        &up_edges,
        &up_col_edges,
        None,
        None,
        focus_node,
    );
    lineage.runtime_lineage_sources = runtime_sources;

    let vpax_diff = match (before_vpax, after_vpax) {
        (Some(b), Some(a)) => Some(diff_vpax_files(b, a)?),
        (Some(_), None) | (None, Some(_)) => {
            return Err(
                "Both --before-vpax and --after-vpax must be supplied together to evaluate VPAX memory drift."
                    .to_string(),
            );
        }
        (None, None) => None,
    };

    let mut violations: Vec<CiGateViolation> = Vec::new();
    if bpa.error_count > cfg.max_bpa_errors {
        violations.push(CiGateViolation {
            gate: "bpa_errors".to_string(),
            message: format!(
                "BPA error count {} exceeds threshold {}.",
                bpa.error_count, cfg.max_bpa_errors
            ),
        });
    }
    if bpa.warning_count > cfg.max_bpa_warnings {
        violations.push(CiGateViolation {
            gate: "bpa_warnings".to_string(),
            message: format!(
                "BPA warning count {} exceeds threshold {}.",
                bpa.warning_count, cfg.max_bpa_warnings
            ),
        });
    }
    if bpa.health_score < cfg.min_health_score {
        violations.push(CiGateViolation {
            gate: "bpa_health_score".to_string(),
            message: format!(
                "BPA health score {}/100 is below minimum {}/100.",
                bpa.health_score, cfg.min_health_score
            ),
        });
    }
    if let Some(ref diff) = vpax_diff {
        if diff.summary.storage_metrics_incomplete {
            lineage.warnings.push(
                "VPAX memory growth gate skipped: before or after capture has incomplete storage DMV metrics."
                    .to_string(),
            );
        } else if diff.summary.size_delta_pct > cfg.max_size_growth_pct {
            violations.push(CiGateViolation {
                gate: "vpax_memory_growth".to_string(),
                message: format!(
                    "Model memory grew by +{:.1}% (threshold +{:.1}%).",
                    diff.summary.size_delta_pct, cfg.max_size_growth_pct
                ),
            });
        }
    }
    if cfg.fail_on_unused_measures {
        if let Some(ref audit) = lineage.unused_audit {
            if audit.reports_scanned == 0 {
                // H19: Without scanned reports we cannot prove a leaf KPI is unused by visuals.
                lineage.warnings.push(
                    "Unused-measure CI gate skipped: 0 reports scanned. Pass --report <PBIP .Report | .pbix> to verify visual bindings."
                        .to_string(),
                );
            } else if !audit.unused_measures.is_empty() {
                violations.push(CiGateViolation {
                    gate: "unused_measures".to_string(),
                    message: format!(
                        "Found {} unused DAX measure(s) across {} scanned report(s).",
                        audit.unused_measures.len(),
                        audit.reports_scanned
                    ),
                });
            }
        }
    }

    let passed = violations.is_empty();
    let evaluated_at_utc = chrono::Utc::now().to_rfc3339();
    let markdown_summary = render_ci_markdown(
        passed,
        &model_name,
        &violations,
        &bpa,
        &lineage,
        vpax_diff.as_ref(),
    );

    Ok(CiGateReport {
        passed,
        model_name,
        evaluated_at_utc,
        violations,
        bpa,
        lineage: Some(lineage),
        vpax_diff,
        markdown_summary,
    })
}

fn sanitize_md_inline(s: &str) -> String {
    s.replace('\r', " ")
        .replace('\n', " ")
        .replace('`', "'")
        .replace('|', "\\|")
        .replace('<', "&lt;")
        .replace('>', "&gt;")
}

fn render_ci_markdown(
    passed: bool,
    model_name: &str,
    violations: &[CiGateViolation],
    bpa: &crate::models::BpaReport,
    lineage: &crate::models::E2eLineageGraph,
    vpax_diff: Option<&crate::models::VpaxDiffReport>,
) -> String {
    let badge = if passed { "PASS" } else { "FAILED" };
    let mut md = format!(
        "## Streamline Studio CI Quality Gate — **{}**\n\n**Model:** `{}` | **BPA Health:** `{}/100` (`{} errors`, `{} warnings`, `{} info`)\n\n",
        badge,
        sanitize_md_inline(model_name),
        bpa.health_score,
        bpa.error_count,
        bpa.warning_count,
        bpa.info_count
    );

    if !violations.is_empty() {
        md.push_str("### Gate Violations\n");
        for v in violations {
            md.push_str(&format!(
                "- **[{}]** {}\n",
                sanitize_md_inline(&v.gate),
                sanitize_md_inline(&v.message)
            ));
        }
        md.push('\n');
    }

    md.push_str("### End-to-End Lineage & Blast Radius\n");
    md.push_str(&format!(
        "- **Total Objects Traced:** {} ({} links)\n",
        lineage.total_nodes,
        lineage.edges.len()
    ));
    if let Some(ref focus) = lineage.focus_node {
        md.push_str(&format!(
            "- **Focus Target:** `{}` (**{}** upstream, **{}** downstream impacted)\n",
            sanitize_md_inline(focus),
            lineage.upstream_count,
            lineage.downstream_count
        ));
    }
    if let Some(ref audit) = lineage.unused_audit {
        md.push_str(&format!(
            "- **Unused Audit ({} report(s)):** {} unused measure(s) / {} total; {} orphan column(s) / {} total\n",
            audit.reports_scanned,
            audit.unused_measures.len(),
            audit.total_measures,
            audit.unused_columns.len(),
            audit.total_columns
        ));
    }
    md.push('\n');

    if let Some(diff) = vpax_diff {
        md.push_str("### VertiPaq Memory & Schema Diff (`.vpax`)\n");
        md.push_str(&format!(
            "| Metric | Before | After | Delta |\n|---|---:|---:|---:|\n| Model Size (bytes) | {} | {} | {:+} ({:+.1}%) |\n| Tables | {} | {} | {:+} |\n| Columns | {} | {} | {:+} |\n| Measures | {} | {} | {:+} |\n\n",
            diff.summary.before_size_bytes,
            diff.summary.after_size_bytes,
            diff.summary.size_delta_bytes,
            diff.summary.size_delta_pct,
            diff.summary.before_table_count,
            diff.summary.after_table_count,
            diff.summary.table_count_delta,
            diff.summary.before_column_count,
            diff.summary.after_column_count,
            diff.summary.column_count_delta,
            diff.summary.before_measure_count,
            diff.summary.after_measure_count,
            diff.summary.measure_count_delta
        ));
    }

    if !bpa.findings.is_empty() {
        md.push_str("### Top BPA Findings\n| Severity | Rule | Object | Message |\n|---|---|---|---|\n");
        for f in bpa.findings.iter().take(15) {
            md.push_str(&format!(
                "| {} | `{}` | `{}` | {} |\n",
                sanitize_md_inline(&f.severity.to_uppercase()),
                sanitize_md_inline(&f.rule_id),
                sanitize_md_inline(&f.object_name),
                sanitize_md_inline(&f.message)
            ));
        }
        md.push('\n');
    }

    md
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn evaluates_ci_gate_and_generates_pr_markdown() {
        let dir = std::env::temp_dir().join(format!("streamline_ci_{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        let tables_dir = dir.join("Finance.SemanticModel").join("definition").join("tables");
        std::fs::create_dir_all(&tables_dir).unwrap();
        std::fs::write(
            dir.join("Finance.SemanticModel").join("definition").join("model.tmdl"),
            "model Finance\n",
        )
        .unwrap();
        std::fs::write(
            tables_dir.join("FactGL.tmdl"),
            "table FactGL\n\tcolumn Amount\n\t\tdataType: double\n\tmeasure 'Net Profit' = SUM('FactGL'[Amount])\n\t\tformatString: $#,0\n",
        )
        .unwrap();

        let rep = evaluate_ci_gate(
            &dir.join("Finance.SemanticModel"),
            None,
            None,
            None,
            None,
            None,
            &CiGateConfig::default(),
        )
        .unwrap();
        assert!(rep.passed, "violations: {:?}", rep.violations);
        assert!(rep.markdown_summary.contains("Streamline Studio CI Quality Gate"));
        assert!(rep.markdown_summary.contains("PASS"));

        // H19: With fail_on_unused_measures=true and 0 reports scanned, valid leaf KPIs must NOT fail the gate!
        let strict_cfg = CiGateConfig {
            fail_on_unused_measures: true,
            ..CiGateConfig::default()
        };
        let rep_strict = evaluate_ci_gate(
            &dir.join("Finance.SemanticModel"),
            None,
            None,
            None,
            None,
            None,
            &strict_cfg,
        )
        .unwrap();
        assert!(
            rep_strict.passed,
            "H19: Zero-report CI run must not fail leaf KPIs as unused: {:?}",
            rep_strict.violations
        );
        assert!(
            rep_strict
                .lineage
                .as_ref()
                .unwrap()
                .warnings
                .iter()
                .any(|w| w.contains("0 reports scanned")),
            "Expected informational warning explaining report coverage is needed"
        );

        let _ = std::fs::remove_dir_all(&dir);
    }
}
