//! Unified Executive HTML Client Health Report (Print-to-PDF Ready).
//!
//! Pure-Rust, zero-CDN, zero-JavaScript self-contained HTML audit pack combining:
//! - Executive KPI Summary + BPA Health Score SVG gauge ring
//! - Optional `.vpax` Before vs. After Optimization Diff
//! - VertiPaq Memory Breakdown with inline SVG bar charts
//! - Best Practice Analyzer Findings grouped by severity & category
//!
//! Every untrusted string is strictly HTML-escaped (`&`, `<`, `>`, `"`, `'`) to eliminate XSS.

use crate::models::{
    AuditHtmlReportInput, BpaReport, E2eLineageGraph, VertiPaqReport, VpaxDiffReport,
};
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

// ---------------- v0.9.0: Shareable Offline Interactive HTML Lineage & Audit Pack ----------------

/// Escape a serialized JSON string for safe embedding inside an HTML `<script type="application/json">`
/// tag (prevents `</script>` breakout, HTML comment injection, and JS line-separator hazards).
fn safe_json_for_html_script<T: serde::Serialize>(val: &T) -> String {
    let raw = serde_json::to_string(val).unwrap_or_else(|_| "{}".to_string());
    raw.replace('<', "\\u003c")
        .replace('>', "\\u003e")
        .replace('&', "\\u0026")
        .replace('\u{2028}', "\\u2028")
        .replace('\u{2029}', "\\u2029")
}

/// Write a Shareable Offline Interactive HTML Lineage & Audit Pack safely to disk.
pub fn write_e2e_lineage_html_pack(graph: &E2eLineageGraph, path: &Path) -> Result<u64, String> {
    validate_html_output_path(path)?;
    let html = generate_e2e_lineage_html_pack(graph);
    std::fs::write(path, html.as_bytes())
        .map_err(|e| format!("Failed writing HTML lineage pack '{}': {}", path.display(), e))?;
    Ok(html.len() as u64)
}

/// Generate a 100% offline, zero-CDN, single-file Interactive HTML End-to-End Lineage & Audit Pack.
/// Light-theme executive layout with live search, stage filter, click-to-spotlight blast radius,
/// interactive Mini Report Page Wireframe viewer, Unused Measures/Orphan Columns table, and Mermaid copy.
/// Uses strictly DOM `textContent` / `createElement` for all untrusted node fields (zero `innerHTML` XSS!).
pub fn generate_e2e_lineage_html_pack(graph: &E2eLineageGraph) -> String {
    let title = escape_html(if graph.title.trim().is_empty() {
        "End-to-End Data Lineage & Audit Pack"
    } else {
        graph.title.trim()
    });
    let model_name = escape_html(&graph.model_name);
    let generated = escape_html(&chrono::Utc::now().to_rfc3339());
    let json_blob = safe_json_for_html_script(graph);

    let unused_m = graph
        .unused_audit
        .as_ref()
        .map(|a| a.unused_measures.len())
        .unwrap_or(0);
    let unused_c = graph
        .unused_audit
        .as_ref()
        .map(|a| a.unused_columns.len())
        .unwrap_or(0);

    format!(
        r#"<!DOCTYPE html>
<html lang="en">
<head>
<meta charset="utf-8" />
<meta http-equiv="Content-Security-Policy" content="default-src 'none'; style-src 'unsafe-inline'; script-src 'unsafe-inline'; connect-src 'none'; img-src 'none'; font-src 'none'; form-action 'none'; base-uri 'none';" />
<meta name="viewport" content="width=device-width,initial-scale=1" />
<title>{title} — Streamline Studio Lineage Pack</title>
<style>
  :root {{
    --bg: #f8fafc; --surface: #ffffff; --border: #e2e8f0;
    --text: #0f172a; --muted: #64748b; --accent: #2563eb;
    --green: #16a34a; --amber: #d97706; --red: #dc2626; --purple: #7c3aed; --pink: #db2777;
  }}
  * {{ box-sizing: border-box; }}
  body {{ margin: 0; font-family: -apple-system, BlinkMacSystemFont, "Segoe UI", Inter, sans-serif; background: var(--bg); color: var(--text); }}
  header {{ background: var(--surface); border-bottom: 1px solid var(--border); padding: 16px 24px; display: flex; flex-wrap: wrap; align-items: center; justify-content: space-between; gap: 12px; }}
  .brand {{ font-size: 11px; font-weight: 700; letter-spacing: 0.08em; color: var(--accent); text-transform: uppercase; }}
  h1 {{ margin: 4px 0 2px; font-size: 20px; }}
  .meta {{ font-size: 12px; color: var(--muted); }}
  .kpis {{ display: flex; gap: 10px; flex-wrap: wrap; }}
  .kpi {{ background: #f1f5f9; border: 1px solid var(--border); border-radius: 8px; padding: 8px 12px; min-width: 110px; }}
  .kpi b {{ display: block; font-size: 18px; color: var(--text); }}
  .kpi span {{ font-size: 11px; color: var(--muted); }}
  .toolbar {{ display: flex; gap: 10px; padding: 12px 24px; background: var(--surface); border-bottom: 1px solid var(--border); flex-wrap: wrap; align-items: center; }}
  input[type="search"] {{ padding: 7px 11px; border: 1px solid var(--border); border-radius: 6px; font-size: 13px; min-width: 260px; }}
  button {{ padding: 7px 12px; border: 1px solid var(--border); border-radius: 6px; background: var(--surface); color: var(--text); font-size: 12px; font-weight: 600; cursor: pointer; }}
  button:hover {{ background: #f1f5f9; }}
  button.primary {{ background: var(--accent); border-color: var(--accent); color: #fff; }}
  .layout {{ display: grid; grid-template-columns: 1fr 370px; gap: 16px; padding: 16px 24px; align-items: start; }}
  @media (max-width: 1024px) {{ .layout {{ grid-template-columns: 1fr; }} }}
  .stages {{ display: flex; gap: 12px; overflow-x: auto; padding-bottom: 12px; align-items: flex-start; }}
  .stage-col {{ min-width: 230px; max-width: 260px; background: var(--surface); border: 1px solid var(--border); border-radius: 10px; padding: 10px; flex-shrink: 0; }}
  .stage-hdr {{ display: flex; justify-content: space-between; align-items: center; font-size: 11px; font-weight: 700; text-transform: uppercase; letter-spacing: 0.05em; color: var(--muted); margin-bottom: 8px; cursor: pointer; }}
  .node-card {{ border: 1px solid var(--border); border-radius: 8px; padding: 8px 10px; margin-bottom: 7px; background: #fff; cursor: pointer; transition: opacity 0.15s, border-color 0.15s; }}
  .node-card:hover {{ border-color: var(--accent); }}
  .node-card.selected {{ border: 2px solid var(--accent); background: #eff6ff; }}
  .node-card.upstream {{ border-color: var(--green); background: #f0fdf4; }}
  .node-card.downstream {{ border-color: var(--red); background: #fef2f2; }}
  .node-card.col-hit {{ border: 2px solid #0891b2; background: #ecfeff; }}
  .node-card.dim {{ opacity: 0.22; }}
  .badge.col-btn {{ cursor: pointer; border: 1px solid #cbd5e1; }}
  .badge.col-btn:hover {{ border-color: #0891b2; background: #cffafe; color: #155e75; }}
  .badge.col-active {{ background: #0891b2; color: #fff; border-color: #0891b2; }}
  .node-title {{ font-size: 12.5px; font-weight: 600; word-break: break-word; }}
  .node-sub {{ font-size: 11px; color: var(--muted); margin-top: 2px; word-break: break-word; }}
  .badges {{ display: flex; flex-wrap: wrap; gap: 4px; margin-top: 5px; }}
  .badge {{ font-size: 10px; font-weight: 600; padding: 1px 6px; border-radius: 99px; background: #e2e8f0; color: #334155; }}
  .badge.vis {{ background: #dcfce7; color: #166534; }}
  .badge.hid {{ background: #fef3c7; color: #92400e; }}
  .badge.tip {{ background: #f3e8ff; color: #6b21a8; }}
  .badge.dt {{ background: #fce7f3; color: #9d174d; }}
  .inspector {{ background: var(--surface); border: 1px solid var(--border); border-radius: 10px; padding: 14px; position: sticky; top: 16px; max-height: calc(100vh - 32px); overflow-y: auto; }}
  .inspector h3 {{ margin: 0 0 6px; font-size: 15px; }}
  pre {{ background: #f8fafc; border: 1px solid var(--border); border-radius: 6px; padding: 10px; font-size: 11.5px; overflow-x: auto; white-space: pre-wrap; word-break: break-word; }}
  .wf-canvas {{ position: relative; width: 100%; aspect-ratio: 16 / 9; background: #f8fafc; border: 1px solid var(--border); border-radius: 8px; overflow: hidden; margin-top: 8px; }}
  .wf-box {{ position: absolute; border: 1px solid #cbd5e1; background: rgba(255,255,255,0.92); border-radius: 4px; padding: 2px 4px; font-size: 9px; overflow: hidden; cursor: pointer; }}
  .wf-box.hit {{ border: 2px solid #2563eb; background: rgba(37,99,235,0.14); color: #1e3a8a; font-weight: 700; z-index: 3; }}
  .wf-box.hidden-vis {{ border-style: dashed; opacity: 0.72; }}
  .audit-sec {{ margin: 0 24px 28px; background: var(--surface); border: 1px solid var(--border); border-radius: 10px; padding: 16px; }}
  table {{ width: 100%; border-collapse: collapse; font-size: 12px; margin-top: 8px; }}
  th, td {{ text-align: left; padding: 6px 8px; border-bottom: 1px solid var(--border); }}
  th {{ font-size: 11px; color: var(--muted); text-transform: uppercase; }}
  footer {{ text-align: center; padding: 16px; font-size: 11.5px; color: var(--muted); }}
</style>
</head>
<body>
<header>
  <div>
    <div class="brand">STREAMLINE STUDIO &middot; OFFLINE INTERACTIVE LINEAGE &amp; AUDIT PACK</div>
    <h1>{title}</h1>
    <div class="meta">Model: <strong>{model_name}</strong> &bull; Generated: {generated}</div>
  </div>
  <div class="kpis">
    <div class="kpi"><b>{total_nodes}</b><span>Total Objects</span></div>
    <div class="kpi"><b>{edge_count}</b><span>Lineage Links</span></div>
    <div class="kpi"><b>{page_count}</b><span>Report Pages</span></div>
    <div class="kpi"><b>{unused_m} / {unused_c}</b><span>Unused M / Cols</span></div>
  </div>
</header>
<div class="toolbar">
  <input id="q" type="search" placeholder="Search tables, views, notebooks, measures, pages, charts..." />
  <button id="clearBtn">Clear Spotlight</button>
  <button id="copyMermaidBtn" class="primary">Copy Mermaid</button>
  <span id="statusTxt" class="meta"></span>
</div>
<div class="layout">
  <div id="stages" class="stages"></div>
  <aside id="inspector" class="inspector">
    <h3>Object Inspector</h3>
    <div class="meta">Click any object card to spotlight its full upstream &amp; downstream blast radius and preview bound report pages.</div>
  </aside>
</div>
<section id="auditSec" class="audit-sec" style="display:none;"></section>
<footer>100% Offline &amp; Self-Contained &middot; Zero External CDN &middot; Generated by Streamline Studio</footer>
<script id="lineage-data" type="application/json">{json_blob}</script>
<script>
(function() {{
  const data = JSON.parse(document.getElementById('lineage-data').textContent || '{{}}');
  const STAGES = [
    ['source_system', 'Source Systems'],
    ['upstream_code', 'Notebooks / Pipelines / Procs'],
    ['sql_table', 'Tables & Lakehouses'],
    ['sql_view', 'SQL Views'],
    ['upstream_model', 'Models / Dataflows / Sheets'],
    ['pbi_table', 'Model Tables'],
    ['dax_measure', 'DAX Measures'],
    ['report_page', 'Report Pages'],
    ['report_visual', 'Report Visuals']
  ];
  const nodes = data.nodes || [];
  const edges = data.edges || [];
  const nodeById = new Map(nodes.map(n => [n.id, n]));
  const adjOut = new Map(), adjIn = new Map(), directVisSrc = new Map(), visParentPage = new Map();
  edges.forEach(e => {{
    if (e.edge_type === 'sql_fk') return;
    if (!adjOut.has(e.from_id)) adjOut.set(e.from_id, []);
    if (!adjIn.has(e.to_id)) adjIn.set(e.to_id, []);
    adjOut.get(e.from_id).push(e.to_id);
    adjIn.get(e.to_id).push(e.from_id);
    if (e.edge_type === 'visual_binding') {{
      if (!directVisSrc.has(e.to_id)) directVisSrc.set(e.to_id, []);
      directVisSrc.get(e.to_id).push(e.from_id);
    }}
    if (e.edge_type === 'page_contains') visParentPage.set(e.to_id, e.from_id);
  }});

  let selectedId = data.focus_node || null;
  let colSpot = null; // {{ nodeId, col }}
  let search = '';
  const collapsed = new Set();
  const colEdges = data.column_lineage || [];
  const colInAdj = new Map(), colOutAdj = new Map();
  colEdges.forEach((ce, i) => {{
    const fk = ce.from_node_id + '::' + ce.from_column.toLowerCase();
    const tk = ce.to_node_id + '::' + ce.to_column.toLowerCase();
    if (!colOutAdj.has(fk)) colOutAdj.set(fk, []);
    colOutAdj.get(fk).push({{ ce, i }});
    if (!colInAdj.has(tk)) colInAdj.set(tk, []);
    colInAdj.get(tk).push({{ ce, i }});
  }});

  function computeColSpotlight(cs) {{
    if (!cs) return null;
    const seedKey = cs.nodeId + '::' + cs.col.toLowerCase();
    const touchedNodes = new Set([cs.nodeId]);
    const matchedCols = new Map([[cs.nodeId, new Set([cs.col])]]);
    const matchedEdges = [];
    const seenE = new Set();
    const qUp = [seedKey], qDown = [seedKey];
    const seenUp = new Set([seedKey]), seenDown = new Set([seedKey]);
    for (let h = 0; h < qUp.length; h++) {{
      for (const {{ ce, i }} of (colInAdj.get(qUp[h]) || [])) {{
        if (!seenE.has(i)) {{ seenE.add(i); matchedEdges.push(ce); }}
        touchedNodes.add(ce.from_node_id);
        if (!matchedCols.has(ce.from_node_id)) matchedCols.set(ce.from_node_id, new Set());
        matchedCols.get(ce.from_node_id).add(ce.from_column);
        const k = ce.from_node_id + '::' + ce.from_column.toLowerCase();
        if (!seenUp.has(k)) {{ seenUp.add(k); qUp.push(k); }}
      }}
    }}
    for (let h = 0; h < qDown.length; h++) {{
      for (const {{ ce, i }} of (colOutAdj.get(qDown[h]) || [])) {{
        if (!seenE.has(i)) {{ seenE.add(i); matchedEdges.push(ce); }}
        touchedNodes.add(ce.to_node_id);
        if (!matchedCols.has(ce.to_node_id)) matchedCols.set(ce.to_node_id, new Set());
        matchedCols.get(ce.to_node_id).add(ce.to_column);
        const k = ce.to_node_id + '::' + ce.to_column.toLowerCase();
        if (!seenDown.has(k)) {{ seenDown.add(k); qDown.push(k); }}
      }}
    }}
    return {{ seed: cs, touchedNodes, matchedCols, matchedEdges }};
  }}

  function computeSpotlight(focusId) {{
    if (!focusId || !nodeById.has(focusId)) return null;
    const focusStage = nodeById.get(focusId).stage;
    const up = new Set(), down = new Set();
    let q = [focusId];
    while (q.length) {{
      const cur = q.shift();
      const cs = (nodeById.get(cur) || {{}}).stage;
      if (cs === 'report_visual') {{
        const pg = visParentPage.get(cur);
        if (pg && pg !== focusId) up.add(pg);
        (directVisSrc.get(cur) || []).forEach(p => {{ if (p !== focusId && !up.has(p)) {{ up.add(p); q.push(p); }} }});
        continue;
      }}
      (adjIn.get(cur) || []).forEach(p => {{ if (p !== focusId && !up.has(p)) {{ up.add(p); q.push(p); }} }});
    }}
    q = [focusId];
    while (q.length) {{
      const cur = q.shift();
      const cs = (nodeById.get(cur) || {{}}).stage;
      if (cs === 'report_page' && focusStage !== 'report_page') continue;
      (adjOut.get(cur) || []).forEach(n => {{ if (n !== focusId && !down.has(n)) {{ down.add(n); q.push(n); }} }});
      if (cs === 'report_visual' && focusStage !== 'report_visual') {{
        const pg = visParentPage.get(cur);
        if (pg && pg !== focusId) down.add(pg);
      }}
    }}
    return {{ focusId, up, down }};
  }}

  function el(tag, cls, text) {{
    const d = document.createElement(tag);
    if (cls) d.className = cls;
    if (text !== undefined) d.textContent = text;
    return d;
  }}

  function buildOrderedStageLanes(filteredNodes) {{
    const lanes = [];
    const srcNodes = filteredNodes.filter(n => n.stage === 'source_system');
    if (srcNodes.length) lanes.push(['source_system', 'Source Systems', srcNodes]);
    const medNodes = filteredNodes.filter(n => n.stage === 'upstream_code' || n.stage === 'sql_table');
    if (medNodes.length) {{
      const medIds = new Set(medNodes.map(n => n.id));
      const medPreds = new Map(), medSuccs = new Map(), medHasOut = new Set(), pairSet = new Set();
      edges.forEach(e => {{
        if (!medIds.has(e.from_id) || !medIds.has(e.to_id) || e.from_id === e.to_id) return;
        if (e.edge_type === 'sql_fk' || e.edge_type === 'visual_binding') return;
        pairSet.add(e.from_id + '->' + e.to_id);
      }});
      edges.forEach(e => {{
        if (!medIds.has(e.from_id) || !medIds.has(e.to_id) || e.from_id === e.to_id) return;
        if (e.edge_type === 'sql_fk' || e.edge_type === 'visual_binding') return;
        if (pairSet.has(e.to_id + '->' + e.from_id)) return;
        if (!medPreds.has(e.to_id)) medPreds.set(e.to_id, []);
        medPreds.get(e.to_id).push(e.from_id);
        if (!medSuccs.has(e.from_id)) medSuccs.set(e.from_id, []);
        medSuccs.get(e.from_id).push(e.to_id);
        medHasOut.add(e.from_id);
      }});
      const hop = new Map();
      medNodes.forEach(n => hop.set(n.id, 0));
      const maxP = Math.min(medNodes.length, 14);
      for (let p = 0; p < maxP; p++) {{
        let ch = false;
        medNodes.forEach(n => {{
          const ps = medPreds.get(n.id) || [];
          let best = hop.get(n.id) || 0;
          ps.forEach(pid => {{ const pr = hop.get(pid) || 0; if (pr + 1 > best) best = Math.min(13, pr + 1); }});
          if (best !== (hop.get(n.id) || 0)) {{ hop.set(n.id, best); ch = true; }}
        }});
        if (!ch) break;
      }}
      let maxTblHop = 0, maxCodeHop = -1;
      medNodes.forEach(n => {{ if (n.stage === 'sql_table') maxTblHop = Math.max(maxTblHop, hop.get(n.id) || 0); else if (n.stage === 'upstream_code') maxCodeHop = Math.max(maxCodeHop, hop.get(n.id) || 0); }});
      const termTblHop = Math.max(maxTblHop, maxCodeHop + 1);
      medNodes.forEach(n => {{
        if (n.stage === 'sql_table' && !medHasOut.has(n.id)) hop.set(n.id, termTblHop);
        else if (n.stage === 'upstream_code' && !medHasOut.has(n.id)) hop.set(n.id, Math.max(hop.get(n.id) || 0, termTblHop - 1));
      }});
      for (let p = 0; p < maxP; p++) {{
        let ch = false;
        medNodes.forEach(n => {{
          const ss = medSuccs.get(n.id) || [];
          if (!ss.length) return;
          let minS = Infinity;
          ss.forEach(sid => {{ const sr = hop.get(sid) || 0; if (sr < minS) minS = sr; }});
          const tgt = minS - 1;
          if (tgt > (hop.get(n.id) || 0) && Number.isFinite(tgt)) {{ hop.set(n.id, tgt); ch = true; }}
        }});
        if (!ch) break;
      }}
      const hops = Array.from(new Set(medNodes.map(n => hop.get(n.id) || 0))).sort((a, b) => a - b);
      const rawLanes = [];
      hops.forEach(h => {{
        const cs = medNodes.filter(n => n.stage === 'upstream_code' && (hop.get(n.id) || 0) === h);
        const ts = medNodes.filter(n => n.stage === 'sql_table' && (hop.get(n.id) || 0) === h);
        if (cs.length) rawLanes.push(['upstream_code', cs]);
        if (ts.length) rawLanes.push(['sql_table', ts]);
      }});
      const merged = [];
      rawLanes.forEach(([st, list]) => {{
        const prev = merged[merged.length - 1];
        if (prev && prev[0] === st) {{
          const pIds = new Set(prev[1].map(n => n.id));
          const hasE = list.some(n => (medPreds.get(n.id) || []).some(pid => pIds.has(pid)));
          if (!hasE) {{ prev[1].push(...list); return; }}
        }}
        merged.push([st, list.slice()]);
      }});
      const inferDb = (list) => {{
        const counts = new Map();
        list.forEach(n => {{
          const m = (n.id || '').match(/^sql:([^:]+):/i);
          let db = m ? m[1] : '';
          if (!db && n.subtitle) {{
            const parts = n.subtitle.split('·').map(s => s.trim());
            if (parts.length >= 2) db = parts[1].split('.')[0];
          }}
          if (db) counts.set(db, (counts.get(db) || 0) + 1);
        }});
        let best = null, bestCnt = 0;
        counts.forEach((c, k) => {{ if (c > bestCnt) {{ best = k; bestCnt = c; }} }});
        if (best && bestCnt >= Math.max(1, Math.ceil(list.length * 0.9))) return best;
        if (Array.from(counts.keys()).some(k => /bronze|raw|landing/i.test(k))) return 'Bronze / Source';
        return null;
      }};
      const codeCnt = merged.filter(([st]) => st === 'upstream_code').length;
      const tblCnt = merged.filter(([st]) => st === 'sql_table').length;
      let cIdx = 0, tIdx = 0;
      merged.forEach(([st, list]) => {{
        if (st === 'upstream_code') {{
          cIdx++;
          lanes.push(['upstream_code:' + cIdx, codeCnt > 1 ? 'Notebooks / Procs · Hop ' + cIdx : 'Notebooks / Pipelines / Procs', list]);
        }} else {{
          tIdx++;
          const dbLbl = inferDb(list);
          const isLast = tIdx === tblCnt;
          const lbl = tblCnt > 1
            ? (dbLbl ? dbLbl + (isLast || dbLbl === 'Bronze / Source' ? ' · Tables' : ' · Inputs') : (isLast ? 'Output Tables' : 'Upstream Tables · Hop ' + tIdx))
            : (dbLbl && codeCnt > 0 ? dbLbl + ' · Tables' : 'Tables & Lakehouses');
          lanes.push(['sql_table:' + tIdx, lbl, list]);
        }}
      }});
    }}
    STAGES.forEach(([key, label]) => {{
      if (key === 'source_system' || key === 'upstream_code' || key === 'sql_table') return;
      const list = filteredNodes.filter(n => n.stage === key);
      if (list.length) lanes.push([key, label, list]);
    }});
    return lanes;
  }}

  function render() {{
    const spot = computeSpotlight(selectedId);
    const cspot = computeColSpotlight(colSpot);
    const stagesEl = document.getElementById('stages');
    stagesEl.textContent = '';
    const qLow = search.trim().toLowerCase();
    const filteredNodes = qLow ? nodes.filter(n => (n.label + ' ' + n.subtitle + ' ' + (n.detail_code || '')).toLowerCase().includes(qLow)) : nodes;
    buildOrderedStageLanes(filteredNodes).forEach(([key, label, list]) => {{
      const col = el('div', 'stage-col');
      const hdr = el('div', 'stage-hdr');
      hdr.appendChild(el('span', '', label));
      hdr.appendChild(el('span', '', (collapsed.has(key) ? '+ ' : '- ') + list.length));
      hdr.onclick = () => {{ if (collapsed.has(key)) collapsed.delete(key); else collapsed.add(key); render(); }};
      col.appendChild(hdr);
      if (!collapsed.has(key)) {{
        list.forEach(n => {{
          let cls = 'node-card';
          if (cspot) {{
            if (cspot.touchedNodes.has(n.id)) cls += ' col-hit';
            else cls += ' dim';
          }} else if (spot) {{
            if (n.id === spot.focusId) cls += ' selected';
            else if (spot.up.has(n.id)) cls += ' upstream';
            else if (spot.down.has(n.id)) cls += ' downstream';
            else cls += ' dim';
          }}
          const card = el('div', cls);
          card.appendChild(el('div', 'node-title', n.label));
          card.appendChild(el('div', 'node-sub', n.subtitle));
          const badges = el('div', 'badges');
          if (cspot && cspot.matchedCols.has(n.id)) {{
            Array.from(cspot.matchedCols.get(n.id)).slice(0, 3).forEach(cn => {{
              badges.appendChild(el('span', 'badge col-active', cn));
            }});
          }}
          if (n.page_visibility) {{
            const bCls = n.page_visibility === 'Visible' ? 'vis' : n.page_visibility === 'Tooltip' ? 'tip' : n.page_visibility === 'Drillthrough' ? 'dt' : 'hid';
            badges.appendChild(el('span', 'badge ' + bCls, n.page_visibility));
          }}
          if (n.stage === 'report_visual' && n.is_hidden) badges.appendChild(el('span', 'badge hid', 'Hidden'));
          (n.binding_roles || []).forEach(r => badges.appendChild(el('span', 'badge', r)));
          if (badges.childNodes.length) card.appendChild(badges);
          card.onclick = () => {{ colSpot = null; selectedId = selectedId === n.id ? null : n.id; render(); }};
          col.appendChild(card);
        }});
      }}
      stagesEl.appendChild(col);
    }});

    const status = document.getElementById('statusTxt');
    const rtNote = (data.runtime_lineage_sources && data.runtime_lineage_sources.length)
      ? ' · Runtime Catalog: ' + data.runtime_lineage_sources.join(', ')
      : '';
    status.textContent = cspot
      ? 'Column Spotlight: ' + (nodeById.get(cspot.seed.nodeId)?.label || '') + '[' + cspot.seed.col + '] (' + cspot.matchedEdges.length + ' link(s))' + rtNote
      : spot
      ? 'Spotlight: ' + nodeById.get(spot.focusId).label + ' (' + spot.up.size + ' upstream, ' + spot.down.size + ' downstream)' + rtNote
      : 'Showing ' + nodes.length + ' objects across ' + (data.report_pages || []).length + ' report page(s).' + rtNote;

    renderInspector(spot, cspot);
  }}

  function renderInspector(spot, cspot) {{
    const ins = document.getElementById('inspector');
    ins.textContent = '';
    const n = selectedId ? nodeById.get(selectedId) : null;
    if (!n) {{
      ins.appendChild(el('h3', '', 'Object Inspector'));
      ins.appendChild(el('div', 'meta', 'Click any object to spotlight its end-to-end blast radius and inspect its DAX/SQL/Notebook code, Column Lineage & Report Page Wireframe.'));
      return;
    }}
    ins.appendChild(el('h3', '', n.label));
    ins.appendChild(el('div', 'meta', n.subtitle));
    if (n.description) ins.appendChild(el('p', 'meta', n.description));
    if (cspot && cspot.matchedEdges.length) {{
      ins.appendChild(el('div', 'meta', 'Column Lineage Path (' + cspot.matchedEdges.length + '):'));
      const pathBox = el('pre', '', cspot.matchedEdges.map(ce =>
        (nodeById.get(ce.from_node_id)?.label || ce.from_node_id) + '[' + ce.from_column + '] -> ' +
        (nodeById.get(ce.to_node_id)?.label || ce.to_node_id) + '[' + ce.to_column + '] (' + (ce.transform || 'direct') + ')'
      ).join('\n'));
      ins.appendChild(pathBox);
    }}
    if (n.metadata && n.metadata.length) {{
      const ul = el('div', 'badges');
      const isColStage = n.stage === 'sql_table' || n.stage === 'sql_view' || n.stage === 'pbi_table';
      const nonColPrefixes = ['mode:', 'external database:', 'source:', 'materialized', 'verified via', 'workspace:', 'catalog:', 'schema:', 'model:', 'table:', 'folder:', 'report:', 'visibility:', 'canvas:', 'page id:', 'visual type:', 'page:', 'position:', 'measures:', 'columns:', 'roles:'];
      n.metadata.slice(0, 24).forEach(m => {{
        const mLow = String(m || '').trim().toLowerCase();
        const isMetaHeader = nonColPrefixes.some(p => mLow.startsWith(p));
        const beforeDesc = String(m || '').replace(/^(PK|FK)\s+/, '').split(' — ')[0].trim();
        const openP = beforeDesc.endsWith(')') ? beforeDesc.lastIndexOf(' (') : -1;
        const rawClean = isMetaHeader ? '' : (openP > 0 ? beforeDesc.slice(0, openP).trim() : beforeDesc);
        const cleanCol = rawClean.includes(':') ? '' : rawClean;
        const isActiveCol = cspot && cleanCol && cspot.seed.nodeId === n.id && cspot.seed.col.toLowerCase() === cleanCol.toLowerCase();
        const b = el('span', 'badge' + (isColStage && cleanCol ? ' col-btn' : '') + (isActiveCol ? ' col-active' : ''), m);
        if (isColStage && cleanCol) {{
          b.title = 'Click to spotlight column lineage end-to-end';
          b.onclick = () => {{
            colSpot = isActiveCol ? null : {{ nodeId: n.id, col: cleanCol }};
            render();
          }};
        }}
        ul.appendChild(b);
      }});
      ins.appendChild(ul);
    }}
    if (n.detail_code) {{
      ins.appendChild(el('pre', '', n.detail_code));
    }}
    // Mini Report Page Wireframe if related pages exist
    const pages = data.report_pages || [];
    const hitVisualIds = new Set();
    if (spot) {{
      if (n.stage === 'report_visual') hitVisualIds.add(n.id);
      spot.down.forEach(id => {{ if ((nodeById.get(id) || {{}}).stage === 'report_visual') hitVisualIds.add(id); }});
    }}
    const relevantPages = pages.filter(p =>
      p.node_id === n.id ||
      (spot && (spot.down.has(p.node_id) || spot.up.has(p.node_id))) ||
      p.visuals.some(v => hitVisualIds.has(v.node_id))
    );
    relevantPages.slice(0, 3).forEach(pg => {{
      ins.appendChild(el('div', 'meta', 'Page Wireframe: ' + pg.page_name + ' (' + pg.visibility + ')'));
      const wf = el('div', 'wf-canvas');
      const pw = pg.width || 1280, ph = pg.height || 720;
      wf.style.aspectRatio = pw + ' / ' + ph;
      (pg.visuals || []).forEach(v => {{
        const isHit = hitVisualIds.has(v.node_id) || n.id === pg.node_id;
        const box = el('div', 'wf-box' + (isHit ? ' hit' : '') + (v.is_hidden ? ' hidden-vis' : ''), v.title || v.visual_type);
        const lPct = Math.max(0, Math.min(97, (v.x / pw) * 100));
        const tPct = Math.max(0, Math.min(96, (v.y / ph) * 100));
        const wPct = Math.max(2.5, Math.min(100 - lPct, (v.width / pw) * 100));
        const hPct = Math.max(3, Math.min(100 - tPct, (v.height / ph) * 100));
        box.style.left = lPct.toFixed(2) + '%';
        box.style.top = tPct.toFixed(2) + '%';
        box.style.width = wPct.toFixed(2) + '%';
        box.style.height = hPct.toFixed(2) + '%';
        if (hPct < 10.5) {{ box.style.fontSize = '7.5px'; box.style.padding = '1px 3px'; }}
        box.onclick = () => {{ if (nodeById.has(v.node_id)) {{ selectedId = v.node_id; render(); }} }};
        wf.appendChild(box);
      }});
      ins.appendChild(wf);
    }});
  }}

  function renderAudit() {{
    const audit = data.unused_audit;
    if (!audit) return;
    const sec = document.getElementById('auditSec');
    sec.style.display = 'block';
    sec.appendChild(el('h3', '', 'Unused Measures & Orphan Columns Audit'));
    sec.appendChild(el('div', 'meta', audit.note || ''));
    const rows = (audit.unused_measures || []).concat((audit.unused_columns || []).slice(0, 60));
    if (rows.length) {{
      const tbl = el('table');
      const trH = el('tr');
      ['Type', 'Model', 'Table', 'Name', 'Reason'].forEach(h => trH.appendChild(el('th', '', h)));
      tbl.appendChild(trH);
      rows.forEach(item => {{
        const tr = el('tr');
        [item.object_type, item.model_name, item.table_name, item.name, item.reason].forEach(val => tr.appendChild(el('td', '', val || '')));
        tbl.appendChild(tr);
      }});
      sec.appendChild(tbl);
    }}
  }}

  document.getElementById('q').addEventListener('input', e => {{ search = e.target.value; render(); }});
  document.getElementById('clearBtn').addEventListener('click', () => {{ selectedId = null; colSpot = null; render(); }});
  document.getElementById('copyMermaidBtn').addEventListener('click', () => {{
    if (navigator.clipboard) navigator.clipboard.writeText(data.mermaid || '');
  }});
  renderAudit();
  render();
}})();
</script>
</body>
</html>"#,
        title = title,
        model_name = model_name,
        generated = generated,
        total_nodes = graph.total_nodes,
        edge_count = graph.edges.len(),
        page_count = graph.report_pages.len(),
        unused_m = unused_m,
        unused_c = unused_c,
        json_blob = json_blob,
    )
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
