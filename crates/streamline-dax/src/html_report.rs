//! Unified Executive HTML Client Health Report (Print-to-PDF Ready).
//!
//! Pure-Rust, zero-CDN, zero-JavaScript self-contained HTML audit pack combining:
//! - Executive KPI Summary + BPA Health Score SVG gauge ring
//! - Optional `.vpax` Before vs. After Optimization Diff
//! - VertiPaq Memory Breakdown with inline SVG bar charts
//! - Best Practice Analyzer Findings grouped by severity & category
//!
//! Every untrusted string is strictly HTML-escaped (`&`, `<`, `>`, `"`, `'`) to eliminate XSS.

use crate::models::{AuditHtmlReportInput, BpaReport, VertiPaqReport, VpaxDiffReport};
use crate::safety::validate_html_output_path;
use std::path::Path;

/// Strict HTML entity escaping for every text node and attribute value.
pub fn escape_html(s: &str) -> String {
    let mut out = String::with_capacity(s.len() + 16);
    for ch in s.chars() {
        match ch {
            '&' => out.push_str("&amp;"),
            '<' => out.push_str("&lt;"),
            '>' => out.push_str("&gt;"),
            '"' => out.push_str("&quot;"),
            '\'' => out.push_str("&#39;"),
            _ => out.push(ch),
        }
    }
    out
}

/// Write a self-contained HTML audit report safely to disk (validated extension, no symlinks/traversal).
pub fn write_audit_html_report(input: &AuditHtmlReportInput, path: &Path) -> Result<u64, String> {
    validate_html_output_path(path)?;
    let html = generate_audit_html_report(input);
    std::fs::write(path, html.as_bytes())
        .map_err(|e| format!("Failed writing HTML report '{}': {}", path.display(), e))?;
    Ok(html.len() as u64)
}

/// Generate a complete, self-contained, print-to-PDF-ready HTML Semantic Model Health Report.
pub fn generate_audit_html_report(input: &AuditHtmlReportInput) -> String {
    let title = escape_html(if input.title.trim().is_empty() {
        "Semantic Model Health Report"
    } else {
        input.title.trim()
    });
    let model_name = escape_html(if input.model_name.trim().is_empty() {
        "Semantic Model"
    } else {
        input.model_name.trim()
    });
    let generated = escape_html(&input.generated_at_utc);

    let mut body = String::with_capacity(32 * 1024);

    // Header
    body.push_str(&format!(
        r#"<header class="header">
  <div class="header-left">
    <div class="brand-badge">STREAMLINE STUDIO &middot; SEMANTIC MODEL AUDIT</div>
    <h1>{title}</h1>
    <div class="meta">Model: <strong>{model_name}</strong> &nbsp;&bull;&nbsp; Generated: {generated}</div>
  </div>
  <div class="header-right">"#
    ));

    if let Some(ref bpa) = input.bpa {
        body.push_str(&render_health_gauge_svg(bpa.health_score));
    }
    body.push_str("</div></header>");

    // Executive KPI Row
    body.push_str(r#"<section class="kpi-grid">"#);
    if let Some(ref vp) = input.vertipaq {
        body.push_str(&kpi_card(
            "Total Model Memory",
            &format_bytes(vp.summary.total_size_bytes),
            &[
                format!("{} tables", vp.summary.table_count),
                format!("{} cols", vp.summary.column_count),
                format!("{} measures", vp.summary.measure_count),
            ],
            "#2563eb",
        ));
        body.push_str(&kpi_card(
            "Largest Table",
            &format_number(vp.summary.max_table_rows),
            &["rows in largest table".to_string()],
            "#0ea5e9",
        ));
    }
    if let Some(ref bpa) = input.bpa {
        let color = if bpa.health_score >= 85 {
            "#16a34a"
        } else if bpa.health_score >= 65 {
            "#d97706"
        } else {
            "#dc2626"
        };
        body.push_str(&kpi_card(
            "BPA Health Score",
            &format!("{}/100", bpa.health_score),
            &[
                format!("{} errors", bpa.error_count),
                format!("{} warnings", bpa.warning_count),
                format!("{} info", bpa.info_count),
            ],
            color,
        ));
    }
    if let Some(ref diff) = input.vpax_diff {
        let delta_bytes = diff.summary.size_delta_bytes;
        let sign = if delta_bytes > 0 { "+" } else { "" };
        let color = if delta_bytes <= 0 { "#16a34a" } else { "#dc2626" };
        body.push_str(&kpi_card(
            "Optimization Delta",
            &format!("{}{}", sign, format_signed_bytes(delta_bytes)),
            &[
                format!(
                    "{}{:.1}% size",
                    if diff.summary.size_delta_pct > 0.0 { "+" } else { "" },
                    diff.summary.size_delta_pct
                ),
                format!("{} diagnostics resolved", diff.summary.diagnostics_resolved),
            ],
            color,
        ));
    }
    body.push_str("</section>");

    // Section 1: .vpax Diff (if included)
    if let Some(ref diff) = input.vpax_diff {
        body.push_str(&render_vpax_diff_section(diff));
    }

    // Section 2: VertiPaq Memory Breakdown (if included)
    if let Some(ref vp) = input.vertipaq {
        body.push_str(&render_vertipaq_section(vp));
    }

    // Section 3: Best Practice Analyzer Findings (if included)
    if let Some(ref bpa) = input.bpa {
        body.push_str(&render_bpa_section(bpa));
    }

    body.push_str(
        r#"<footer class="footer">
  Generated offline by <strong>Streamline Studio</strong> (pure-Rust VertiPaq &amp; BPA Engine) &middot; Zero external telemetry &middot; Print-to-PDF ready.
</footer>"#,
    );

    format!(
        r#"<!DOCTYPE html>
<html lang="en">
<head>
<meta charset="utf-8" />
<meta name="viewport" content="width=device-width, initial-scale=1" />
<meta http-equiv="Content-Security-Policy" content="default-src 'none'; style-src 'unsafe-inline';" />
<title>{title} — {model_name}</title>
<style>
  :root {{
    --bg: #f8fafc;
    --card: #ffffff;
    --border: #e2e8f0;
    --text: #0f172a;
    --muted: #475569;
    --accent: #2563eb;
    --err: #dc2626;
    --warn: #d97706;
    --ok: #16a34a;
  }}
  * {{ box-sizing: border-box; }}
  body {{
    margin: 0;
    padding: 32px 24px 48px;
    background: var(--bg);
    color: var(--text);
    font-family: -apple-system, BlinkMacSystemFont, "Segoe UI", Inter, Roboto, sans-serif;
    line-height: 1.5;
  }}
  .page {{
    max-width: 1120px;
    margin: 0 auto;
  }}
  .header {{
    display: flex;
    justify-content: space-between;
    align-items: center;
    gap: 24px;
    padding: 24px 28px;
    background: #0b1220;
    color: #f8fafc;
    border-radius: 14px;
    margin-bottom: 24px;
  }}
  .brand-badge {{
    font-size: 11px;
    font-weight: 700;
    letter-spacing: 0.1em;
    color: #38bdf8;
    margin-bottom: 6px;
  }}
  .header h1 {{
    margin: 0 0 6px;
    font-size: 26px;
    line-height: 1.2;
  }}
  .meta {{
    font-size: 13px;
    color: #cbd5e1;
  }}
  .kpi-grid {{
    display: grid;
    grid-template-columns: repeat(auto-fit, minmax(220px, 1fr));
    gap: 14px;
    margin-bottom: 24px;
  }}
  .kpi {{
    background: var(--card);
    border: 1px solid var(--border);
    border-radius: 12px;
    padding: 16px 18px;
    border-top: 3px solid var(--accent);
  }}
  .kpi-label {{
    font-size: 12px;
    font-weight: 600;
    text-transform: uppercase;
    letter-spacing: 0.04em;
    color: var(--muted);
  }}
  .kpi-val {{
    font-size: 26px;
    font-weight: 700;
    margin: 4px 0 2px;
  }}
  .kpi-sub {{
    font-size: 12px;
    color: var(--muted);
  }}
  .panel {{
    background: var(--card);
    border: 1px solid var(--border);
    border-radius: 12px;
    padding: 20px 22px;
    margin-bottom: 22px;
    page-break-inside: avoid;
  }}
  .panel h2 {{
    margin: 0 0 14px;
    font-size: 18px;
    border-bottom: 1px solid var(--border);
    padding-bottom: 8px;
  }}
  .panel h3 {{
    margin: 18px 0 10px;
    font-size: 14px;
    color: var(--muted);
    text-transform: uppercase;
    letter-spacing: 0.04em;
  }}
  table {{
    width: 100%;
    border-collapse: collapse;
    font-size: 13px;
  }}
  th, td {{
    text-align: left;
    padding: 8px 10px;
    border-bottom: 1px solid var(--border);
    vertical-align: top;
  }}
  th {{
    background: #f1f5f9;
    font-weight: 600;
    font-size: 12px;
    color: #334155;
  }}
  .num {{ text-align: right; font-variant-numeric: tabular-nums; white-space: nowrap; }}
  .pill {{
    display: inline-block;
    padding: 2px 8px;
    border-radius: 999px;
    font-size: 11px;
    font-weight: 700;
    text-transform: uppercase;
  }}
  .pill-error {{ background: #fee2e2; color: #b91c1c; }}
  .pill-warning {{ background: #fef3c7; color: #b45309; }}
  .pill-info {{ background: #e0f2fe; color: #0369a1; }}
  .pill-good {{ background: #dcfce7; color: #15803d; }}
  .pill-bad {{ background: #fee2e2; color: #b91c1c; }}
  .pill-neutral {{ background: #f1f5f9; color: #475569; }}
  .mono {{ font-family: ui-monospace, SFMono-Regular, Menlo, monospace; font-size: 12px; }}
  .chart-wrap {{ margin: 10px 0 16px; overflow-x: auto; }}
  .footer {{
    margin-top: 28px;
    text-align: center;
    font-size: 12px;
    color: var(--muted);
  }}
  @media print {{
    body {{ background: #ffffff; padding: 0; }}
    .header {{ -webkit-print-color-adjust: exact; print-color-adjust: exact; }}
    .pill {{ -webkit-print-color-adjust: exact; print-color-adjust: exact; }}
    .panel {{ break-inside: avoid; box-shadow: none; }}
  }}
</style>
</head>
<body>
<div class="page">
{body}
</div>
</body>
</html>"#
    )
}

fn kpi_card(label: &str, value: &str, sub_parts: &[String], color: &str) -> String {
    let safe_color = if color.starts_with('#')
        && (color.len() == 4 || color.len() == 7)
        && color[1..].chars().all(|c| c.is_ascii_hexdigit())
    {
        color
    } else {
        "#2563eb"
    };
    let sub_html = sub_parts
        .iter()
        .map(|p| escape_html(p))
        .collect::<Vec<_>>()
        .join(" &middot; ");
    format!(
        r#"<div class="kpi" style="border-top-color:{color};">
  <div class="kpi-label">{label}</div>
  <div class="kpi-val">{value}</div>
  <div class="kpi-sub">{sub}</div>
</div>"#,
        color = safe_color,
        label = escape_html(label),
        value = escape_html(value),
        sub = sub_html,
    )
}

fn render_health_gauge_svg(score: u8) -> String {
    let color = if score >= 85 {
        "#22c55e"
    } else if score >= 65 {
        "#f59e0b"
    } else {
        "#ef4444"
    };
    let circ = 2.0 * std::f64::consts::PI * 36.0;
    let filled = (score as f64 / 100.0) * circ;
    format!(
        r##"<svg width="92" height="92" viewBox="0 0 92 92" role="img" aria-label="Health score {score} out of 100">
  <circle cx="46" cy="46" r="36" fill="none" stroke="#1e293b" stroke-width="8" />
  <circle cx="46" cy="46" r="36" fill="none" stroke="{color}" stroke-width="8"
          stroke-dasharray="{filled:.1} {circ:.1}" stroke-linecap="round"
          transform="rotate(-90 46 46)" />
  <text x="46" y="45" text-anchor="middle" fill="#ffffff" font-size="22" font-weight="700">{score}</text>
  <text x="46" y="61" text-anchor="middle" fill="#94a3b8" font-size="10" font-weight="600">HEALTH</text>
</svg>"##
    )
}

fn render_vpax_diff_section(diff: &VpaxDiffReport) -> String {
    let mut s = String::new();
    s.push_str(r#"<section class="panel"><h2>.vpax Before vs. After Comparison</h2>"#);
    s.push_str(&format!(
        r#"<p class="meta" style="color:#475569;margin-top:0;">Baseline: <strong>{}</strong> ({}) &rarr; After: <strong>{}</strong> ({})</p>"#,
        escape_html(&diff.summary.before_model),
        escape_html(&format_bytes(diff.summary.before_size_bytes)),
        escape_html(&diff.summary.after_model),
        escape_html(&format_bytes(diff.summary.after_size_bytes)),
    ));

    // Top changed tables
    let changed_tables: Vec<_> = diff
        .tables
        .iter()
        .filter(|t| t.status != "unchanged")
        .take(20)
        .collect();
    if !changed_tables.is_empty() {
        s.push_str(r#"<h3>Table Changes</h3><table><thead><tr><th>Table</th><th>Status</th><th class="num">Before</th><th class="num">After</th><th class="num">Delta</th><th class="num">Rows Delta</th></tr></thead><tbody>"#);
        for t in changed_tables {
            let pill_cls = if t.bytes_delta < 0 {
                "pill-good"
            } else if t.bytes_delta > 0 {
                "pill-bad"
            } else {
                "pill-neutral"
            };
            s.push_str(&format!(
                r#"<tr><td>{}</td><td><span class="pill {}">{}</span></td><td class="num">{}</td><td class="num">{}</td><td class="num">{} ({:+.1}%)</td><td class="num">{:+}</td></tr>"#,
                escape_html(&t.table_name),
                pill_cls,
                escape_html(&t.status),
                format_bytes(t.before_bytes),
                format_bytes(t.after_bytes),
                format_signed_bytes(t.bytes_delta),
                t.bytes_delta_pct,
                t.rows_delta
            ));
        }
        s.push_str("</tbody></table>");
    }

    // Top changed columns
    let changed_cols: Vec<_> = diff
        .columns
        .iter()
        .filter(|c| c.status != "unchanged")
        .take(25)
        .collect();
    if !changed_cols.is_empty() {
        s.push_str(r#"<h3>Top Column Deltas</h3><table><thead><tr><th>Column</th><th>Status</th><th>Encoding</th><th class="num">Before</th><th class="num">After</th><th class="num">Delta</th><th class="num">Card. Delta</th></tr></thead><tbody>"#);
        for c in changed_cols {
            let enc = if c.encoding_changed {
                format!("{} -> {}", c.before_encoding, c.after_encoding)
            } else if !c.after_encoding.is_empty() {
                c.after_encoding.clone()
            } else {
                c.before_encoding.clone()
            };
            let pill_cls = if c.bytes_delta < 0 {
                "pill-good"
            } else if c.bytes_delta > 0 {
                "pill-bad"
            } else {
                "pill-neutral"
            };
            s.push_str(&format!(
                r#"<tr><td class="mono">'{}'[{}]</td><td><span class="pill {}">{}</span></td><td>{}</td><td class="num">{}</td><td class="num">{}</td><td class="num">{}</td><td class="num">{:+}</td></tr>"#,
                escape_html(&c.table_name),
                escape_html(&c.column_name),
                pill_cls,
                escape_html(&c.status),
                escape_html(&enc),
                format_bytes(c.before_bytes),
                format_bytes(c.after_bytes),
                format_signed_bytes(c.bytes_delta),
                c.cardinality_delta
            ));
        }
        s.push_str("</tbody></table>");
    }

    if !diff.measures.is_empty() {
        s.push_str(r#"<h3>Measure Changes</h3><table><thead><tr><th>Measure</th><th>Status</th><th>Before</th><th>After</th></tr></thead><tbody>"#);
        for m in diff.measures.iter().take(25) {
            s.push_str(&format!(
                r#"<tr><td class="mono">'{}'[{}]</td><td><span class="pill pill-info">{}</span></td><td class="mono">{}</td><td class="mono">{}</td></tr>"#,
                escape_html(&m.table_name),
                escape_html(&m.measure_name),
                escape_html(&m.status),
                escape_html(&truncate_text(&m.before_expression, 140)),
                escape_html(&truncate_text(&m.after_expression, 140)),
            ));
        }
        s.push_str("</tbody></table>");
    }

    s.push_str("</section>");
    s
}

fn render_vertipaq_section(vp: &VertiPaqReport) -> String {
    let mut s = String::new();
    s.push_str(r#"<section class="panel"><h2>VertiPaq Memory Breakdown</h2>"#);

    // Inline SVG horizontal bar chart of top 10 tables by memory
    let top_tables: Vec<_> = vp
        .tables
        .iter()
        .filter(|t| t.total_size_bytes > 0)
        .take(10)
        .collect();
    if !top_tables.is_empty() {
        let max_b = top_tables
            .iter()
            .map(|t| t.total_size_bytes)
            .max()
            .unwrap_or(1)
            .max(1);
        let row_h = 28usize;
        let svg_h = top_tables.len() * row_h + 14;
        s.push_str(&format!(
            r#"<div class="chart-wrap"><svg width="100%" viewBox="0 0 880 {svg_h}" role="img" aria-label="Top tables by memory">"#
        ));
        for (idx, t) in top_tables.iter().enumerate() {
            let y = idx * row_h + 6;
            let bar_w = ((t.total_size_bytes as f64 / max_b as f64) * 520.0).max(3.0);
            let lbl = escape_html(&truncate_text(&t.table_name, 26));
            let val = escape_html(&format!(
                "{} ({:.1}%)",
                format_bytes(t.total_size_bytes),
                t.pct_of_model
            ));
            s.push_str(&format!(
                r##"<text x="0" y="{ty}" font-size="12" fill="#1e293b" font-weight="600">{lbl}</text>
<rect x="210" y="{ry}" width="{bar_w:.1}" height="16" rx="4" fill="#2563eb" />
<text x="{vx:.1}" y="{ty}" font-size="11" fill="#475569">{val}</text>"##,
                ty = y + 13,
                ry = y + 1,
                vx = 218.0 + bar_w,
            ));
        }
        s.push_str("</svg></div>");
    }

    // Top Tables table
    s.push_str(r#"<h3>Tables</h3><table><thead><tr><th>Table</th><th class="num">Rows</th><th class="num">Columns</th><th class="num">Partitions</th><th class="num">Total Size</th><th class="num">% Model</th><th class="num">RI Violations</th></tr></thead><tbody>"#);
    for t in vp.tables.iter().take(25) {
        s.push_str(&format!(
            r#"<tr><td>{}</td><td class="num">{}</td><td class="num">{}</td><td class="num">{}</td><td class="num">{}</td><td class="num">{:.1}%</td><td class="num">{}</td></tr>"#,
            escape_html(&t.table_name),
            format_number(t.row_count),
            t.columns_count,
            t.partitions_count,
            format_bytes(t.total_size_bytes),
            t.pct_of_model,
            t.ri_violations
        ));
    }
    s.push_str("</tbody></table>");

    // Top Columns table
    s.push_str(r#"<h3>Top Columns by Memory</h3><table><thead><tr><th>Column</th><th>Type</th><th>Encoding</th><th class="num">Cardinality</th><th class="num">Data</th><th class="num">Dictionary</th><th class="num">Total</th><th class="num">% Model</th></tr></thead><tbody>"#);
    for c in vp.columns.iter().take(30) {
        s.push_str(&format!(
            r#"<tr><td class="mono">'{}'[{}]</td><td>{}</td><td>{}</td><td class="num">{}</td><td class="num">{}</td><td class="num">{}</td><td class="num">{}</td><td class="num">{:.1}%</td></tr>"#,
            escape_html(&c.table_name),
            escape_html(&c.column_name),
            escape_html(&c.data_type),
            escape_html(&c.encoding),
            format_number(c.cardinality),
            format_bytes(c.data_size_bytes),
            format_bytes(c.dictionary_size_bytes),
            format_bytes(c.total_size_bytes),
            c.pct_of_model
        ));
    }
    s.push_str("</tbody></table></section>");
    s
}

fn render_bpa_section(bpa: &BpaReport) -> String {
    let mut s = String::new();
    s.push_str(&format!(
        r#"<section class="panel"><h2>Best Practice Analyzer ({} Findings across {} Rules)</h2>"#,
        bpa.findings.len(),
        bpa.total_rules_evaluated
    ));
    if bpa.findings.is_empty() {
        s.push_str(r#"<p><span class="pill pill-good">ALL CLEAN</span> No Best Practice Analyzer findings detected.</p></section>"#);
        return s;
    }

    s.push_str(r#"<table><thead><tr><th>Severity</th><th>Category</th><th>Rule</th><th>Object</th><th>Recommendation</th></tr></thead><tbody>"#);
    for f in bpa.findings.iter().take(150) {
        let sev_cls = match f.severity.as_str() {
            "error" => "pill-error",
            "warning" => "pill-warning",
            _ => "pill-info",
        };
        s.push_str(&format!(
            r#"<tr><td><span class="pill {sev_cls}">{}</span></td><td>{}</td><td><strong>{}</strong><div style="color:#64748b;font-size:12px;">{}</div></td><td class="mono">{}</td><td>{}</td></tr>"#,
            escape_html(&f.severity),
            escape_html(&f.category),
            escape_html(&f.rule_name),
            escape_html(&f.message),
            escape_html(&f.object_name),
            escape_html(&f.recommendation),
        ));
    }
    s.push_str("</tbody></table>");
    if bpa.findings.len() > 150 {
        s.push_str(&format!(
            r#"<p style="font-size:12px;color:#64748b;">Showing top 150 of {} findings. Export JSON for full list.</p>"#,
            bpa.findings.len()
        ));
    }
    s.push_str("</section>");
    s
}

fn format_bytes(b: u64) -> String {
    if b >= 1_073_741_824 {
        format!("{:.2} GB", b as f64 / 1_073_741_824.0)
    } else if b >= 1_048_576 {
        format!("{:.2} MB", b as f64 / 1_048_576.0)
    } else if b >= 1_024 {
        format!("{:.1} KB", b as f64 / 1_024.0)
    } else {
        format!("{} B", b)
    }
}

fn format_signed_bytes(b: i64) -> String {
    let abs = b.unsigned_abs();
    if b < 0 {
        format!("-{}", format_bytes(abs))
    } else {
        format_bytes(abs)
    }
}

fn format_number(n: u64) -> String {
    let s = n.to_string();
    let mut out = String::with_capacity(s.len() + s.len() / 3);
    for (i, ch) in s.chars().rev().enumerate() {
        if i > 0 && i % 3 == 0 {
            out.push(',');
        }
        out.push(ch);
    }
    out.chars().rev().collect()
}

fn truncate_text(s: &str, max_chars: usize) -> String {
    let mut it = s.chars();
    let prefix: String = it.by_ref().take(max_chars).collect();
    if it.next().is_some() {
        format!("{}…", prefix)
    } else {
        prefix
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::models::BpaFinding;

    #[test]
    fn html_report_strictly_escapes_xss_payloads_and_contains_no_scripts() {
        let bpa = BpaReport {
            model_name: "<script>alert(1)</script>".into(),
            source_kind: "tmdl".into(),
            analyzed_at_utc: "2026-12-20T00:00:00Z".into(),
            health_score: 82,
            total_rules_evaluated: 36,
            error_count: 1,
            warning_count: 0,
            info_count: 0,
            rules_summary: vec![],
            findings: vec![BpaFinding {
                rule_id: "DAX_USE_DIVIDE".into(),
                rule_name: "Use DIVIDE()".into(),
                category: "DAX Expressions".into(),
                severity: "error".into(),
                object_type: "Measure".into(),
                object_name: "'<img src=x onerror=alert(1)>'[Rev]".into(),
                message: "Unsafe <svg onload=alert(2)>".into(),
                recommendation: "Use DIVIDE".into(),
            }],
        };

        let html = generate_audit_html_report(&AuditHtmlReportInput {
            title: "Audit <script>bad()</script>".into(),
            model_name: bpa.model_name.clone(),
            generated_at_utc: "2026-12-20T00:00:00Z".into(),
            vertipaq: None,
            bpa: Some(bpa),
            vpax_diff: None,
        });

        assert!(!html.contains("<script>"));
        assert!(!html.contains("<img src=x"));
        assert!(!html.contains("<svg onload="));
        assert!(html.contains("&lt;script&gt;alert(1)&lt;/script&gt;"));
        assert!(html.contains("@media print"));
    }
}
