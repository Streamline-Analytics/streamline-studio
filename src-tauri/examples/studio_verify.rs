//! Live integration verifier for Streamline Studio's pure-Rust Fabric, SQL Server, and Athena engines.

use streamline_studio_lib::{athena, io_transfer, models::*, mssql, store};

fn walk_plan(op: &PlanOperator, depth: usize, out: &mut Vec<String>) {
    let indent = "  ".repeat(depth);
    out.push(format!(
        "{}- {} ({}) obj={:?} cost={:.1}% rows={:.0}",
        indent, op.physical_op, op.logical_op, op.object_name, op.estimated_cost_pct, op.estimated_rows
    ));
    for ch in &op.children {
        walk_plan(ch, depth + 1, out);
    }
}

fn verify_athena_saved() {
    let conns = store::load_connections();
    let profile = conns
        .into_iter()
        .find(|c| c.engine == EngineKind::Athena)
        .expect("No saved Athena profile found");

    println!("=== LIVE ATHENA INTEGRATION TEST ({}) ===", profile.name);
    let msg = athena::test_connection(&profile).expect("athena test_connection failed");
    println!("1. test_connection: PASS ({})", msg);

    let dbs = athena::list_databases(&profile).expect("athena list_databases failed");
    println!("2. list_databases: PASS ({} dbs)", dbs.len());

    let db = if profile.database.is_empty() {
        dbs[0].clone()
    } else {
        profile.database.clone()
    };
    let objs = athena::list_objects(&profile, &db).expect("athena list_objects failed");
    let tables: Vec<&ObjectItem> = objs.iter().filter(|o| o.kind == "TABLE").collect();
    let views: Vec<&ObjectItem> = objs.iter().filter(|o| o.kind == "VIEW").collect();
    println!(
        "3. list_objects({}): PASS ({} tables, {} views)",
        db,
        tables.len(),
        views.len()
    );

    let first = objs.first().expect("expected at least 1 object");
    let cols = athena::list_columns(&profile, &db, &first.name).expect("list_columns failed");
    println!("4. list_columns({}): PASS ({} cols)", first.name, cols.len());

    let ddl = athena::script_object(&profile, &db, &first.name, &first.kind)
        .expect("athena script_object failed");
    println!(
        "5a. script_object(TABLE {}): PASS ({} chars, first line: {})",
        first.name,
        ddl.len(),
        ddl.lines().next().unwrap_or("")
    );
    if let Some(v) = views.first() {
        let vddl = athena::script_object(&profile, &db, &v.name, &v.kind)
            .expect("athena view script_object failed");
        println!(
            "5b. script_object(VIEW {}): PASS ({} chars, first line: {})",
            v.name,
            vddl.len(),
            vddl.lines().next().unwrap_or("")
        );
    }

    let sql = format!("SELECT * FROM \"{}\".\"{}\" LIMIT 5", db, first.name);
    let qres = athena::execute_query(&profile, Some(&db), &sql, 100, false, false)
        .expect("athena SELECT failed");
    println!(
        "6. execute_query(SELECT): PASS ({} rows in {}ms)",
        qres.result_sets.first().map(|r| r.rows.len()).unwrap_or(0),
        qres.execution_ms
    );

    let plan_sql = if tables.len() >= 2 {
        format!(
            "SELECT a.* FROM \"{}\".\"{}\" a JOIN \"{}\".\"{}\" b ON 1=1 LIMIT 50;",
            db, tables[0].name, db, tables[1].name
        )
    } else {
        sql
    };
    let pres = athena::execute_query(&profile, Some(&db), &plan_sql, 100, true, false)
        .expect("athena EXPLAIN failed");
    let tree = pres.plan_tree.expect("expected parsed Athena plan_tree");
    let mut lines = Vec::new();
    walk_plan(&tree, 0, &mut lines);
    println!(
        "7. execute_query(EXPLAIN FORMAT JSON): PASS ({} operators, scanned={:?} bytes):",
        lines.len(),
        pres.data_scanned_bytes
    );
    for l in lines.iter().take(12) {
        println!("   {}", l);
    }
    assert_eq!(pres.data_scanned_bytes.unwrap_or(0), 0, "EXPLAIN should scan 0 bytes");

    let act = athena::list_activity(&profile).expect("athena list_activity failed");
    println!(
        "8. list_activity (Athena ListQueryExecutions + BatchGet): PASS ({} recent executions, latest={:?})",
        act.len(),
        act.first().map(|a| (&a.session_id, &a.status, &a.wait_type))
    );
}

async fn verify_fabric_plan() {
    let conns = store::load_connections();
    let profile = conns
        .into_iter()
        .find(|c| c.engine == EngineKind::Fabric)
        .expect("No saved Fabric profile found");

    println!("\n=== LIVE FABRIC SHOWPLAN_XML TEST ({}) ===", profile.name);
    let objs = mssql::list_objects(&profile, &profile.database)
        .await
        .expect("Fabric list_objects failed");
    let target = objs
        .iter()
        .find(|o| o.kind == "VIEW")
        .or_else(|| objs.first())
        .expect("Expected at least one object in Fabric database");
    let sql = format!("SELECT TOP 1000 * FROM [{}].[{}]", target.schema, target.name);
    let pres = mssql::execute_query(&profile, Some(&profile.database), &sql, 100, true, false)
        .await
        .expect("Fabric SHOWPLAN_XML failed");
    let tree = pres.plan_tree.expect("expected parsed Fabric plan_tree");
    let mut lines = Vec::new();
    walk_plan(&tree, 0, &mut lines);
    println!("1. Fabric SHOWPLAN_XML: PASS ({} operators):", lines.len());
    for l in lines.iter().take(12) {
        println!("   {}", l);
    }
    if let Some(ref xml) = pres.plan_xml {
        if let Some(rel) = xml.find("<RelOp ") {
            let end = (rel + 700).min(xml.len());
            println!("   Sample Fabric RelOp XML: {}", &xml[rel..end]);
        }
    }
    assert_eq!(
        tree.object_name, None,
        "root Compute Scalar/Top must not inherit leaf table name"
    );
    let total_pct: f64 = sum_pct(&tree);
    println!("   Total normalized cost across operators: {:.1}%", total_pct);
}

fn sum_pct(op: &PlanOperator) -> f64 {
    op.estimated_cost_pct + op.children.iter().map(sum_pct).sum::<f64>()
}

async fn verify_sqlserver(port: u16, password: String) {
    println!("\n=== LIVE SQL SERVER WRITE / BULK IMPORT / OBJECTS TEST (localhost:{}) ===", port);
    let profile = ConnectionProfile {
        id: "docker-sql-verify".into(),
        name: "Docker SQL Verify".into(),
        group: String::new(),
        engine: EngineKind::SqlServer,
        auth_mode: AuthMode::SqlAuth,
        host: "127.0.0.1".into(),
        port,
        database: "master".into(),
        username: "sa".into(),
        password,
        access_token: String::new(),
        trust_server_certificate: true,
        aws_profile: String::new(),
        aws_region: String::new(),
        catalog: String::new(),
        workgroup: String::new(),
        s3_output_location: String::new(),
        result_fetcher: String::new(),
        account: String::new(),
        warehouse: String::new(),
        role: String::new(),
        schema_name: String::new(),
        http_path: String::new(),
        tenant_id: String::new(),
        aws_sso_start_url: String::new(),
        aws_sso_region: String::new(),
        aws_sso_account_id: String::new(),
        aws_sso_role_name: String::new(),
        file_path: String::new(),
        project_id: String::new(),
        location: String::new(),
        service_account_json: String::new(),
        google_client_id: String::new(),
        google_client_secret: String::new(),
        ssl_mode: String::new(),
        ssh_enabled: false,
        ssh_host: String::new(),
        ssh_port: 22,
        ssh_user: String::new(),
        ssh_password: String::new(),
        ssh_key_path: String::new(),
        ssh_passphrase: String::new(),
    };

    let info = mssql::test_connection(&profile).await.expect("SQL Server test_connection failed");
    println!("1. SQL Auth test_connection: PASS ({})", info);

    // Create test database + table + view + stored procedure + function via GO batches
    let setup_db = "IF DB_ID('StudioTestDb') IS NULL CREATE DATABASE StudioTestDb;";
    mssql::execute_query(&profile, Some("master"), setup_db, 100, false, false)
        .await
        .expect("CREATE DATABASE failed");

    let setup_objs = r#"
DROP PROCEDURE IF EXISTS dbo.usp_get_orders;
GO
DROP FUNCTION IF EXISTS dbo.fn_double;
GO
DROP VIEW IF EXISTS dbo.vw_high_orders;
GO
DROP TABLE IF EXISTS dbo.orders_seed;
GO
CREATE TABLE dbo.orders_seed (id INT PRIMARY KEY, customer NVARCHAR(100), amount FLOAT);
INSERT INTO dbo.orders_seed VALUES (1, N'Alice', 120.5), (2, N'Bob', 45.0);
GO
CREATE VIEW dbo.vw_high_orders AS SELECT id, customer, amount FROM dbo.orders_seed WHERE amount >= 100;
GO
CREATE PROCEDURE dbo.usp_get_orders AS BEGIN SET NOCOUNT ON; SELECT * FROM dbo.orders_seed; END;
GO
CREATE FUNCTION dbo.fn_double(@x INT) RETURNS INT AS BEGIN RETURN @x * 2; END;
GO
SELECT dbo.fn_double(21) AS answer;
GO 2
"#;
    let res = mssql::execute_query(&profile, Some("StudioTestDb"), setup_objs, 100, false, false)
        .await
        .expect("setup GO batches failed");
    assert!(
        !res.messages.iter().any(|m| m.level == "error"),
        "unexpected SQL errors: {:?}",
        res.messages
    );
    assert_eq!(res.result_sets.len(), 2, "GO 2 should produce 2 result sets");
    assert_eq!(res.result_sets[0].rows[0][0].as_deref(), Some("42"));
    println!("2. DDL + Multi-batch GO + GO 2 repeat: PASS (2x result sets, answer=42)");

    let objs = mssql::list_objects(&profile, "StudioTestDb").await.expect("list_objects failed");
    let has_t = objs.iter().any(|o| o.kind == "TABLE" && o.name == "orders_seed");
    let has_v = objs.iter().any(|o| o.kind == "VIEW" && o.name == "vw_high_orders");
    let has_p = objs.iter().any(|o| o.kind == "PROCEDURE" && o.name == "usp_get_orders");
    let has_f = objs.iter().any(|o| o.kind == "FUNCTION" && o.name == "fn_double");
    assert!(has_t && has_v && has_p && has_f, "missing object kinds in {:?}", objs);
    println!("3. list_objects (TABLE/VIEW/PROCEDURE/FUNCTION): PASS ({} objects)", objs.len());

    let v_ddl = mssql::script_object(&profile, "StudioTestDb", "dbo", "vw_high_orders", "VIEW").await.unwrap();
    let p_ddl = mssql::script_object(&profile, "StudioTestDb", "dbo", "usp_get_orders", "PROCEDURE").await.unwrap();
    let f_ddl = mssql::script_object(&profile, "StudioTestDb", "dbo", "fn_double", "FUNCTION").await.unwrap();
    assert!(v_ddl.contains("CREATE VIEW"));
    assert!(p_ddl.contains("CREATE PROCEDURE"));
    assert!(f_ddl.contains("CREATE FUNCTION"));
    println!("4. script_object (VIEW/PROC/FUNCTION): PASS");

    // Test CSV + XLSX native TDS bulk_import_table with mixed BIGINT, FLOAT, BIT, NVARCHAR, NULL!
    let tmp = std::env::temp_dir();
    let csv_path = tmp.join("studio_live_bulk.csv");
    let xlsx_path = tmp.join("studio_live_bulk.xlsx");
    let sample_grid = ResultSetGrid {
        columns: vec![
            ColumnDef { name: "id".into(), data_type: "BIGINT".into() },
            ColumnDef { name: "score".into(), data_type: "FLOAT".into() },
            ColumnDef { name: "is_vip".into(), data_type: "BIT".into() },
            ColumnDef { name: "customer".into(), data_type: "NVARCHAR".into() },
            ColumnDef { name: "notes".into(), data_type: "NVARCHAR".into() },
        ],
        rows: vec![
            vec![Some("101".into()), Some("98.5".into()), Some("true".into()), Some("Streamline".into()), None],
            vec![Some("102".into()), Some("42.25".into()), Some("false".into()), Some("Analytics".into()), None],
            vec![Some("103".into()), None, Some("true".into()), None, None],
        ],
        truncated: false,
        total_rows_read: 3,
    };
    io_transfer::export_result_set(&sample_grid, csv_path.to_str().unwrap(), "csv").unwrap();
    io_transfer::export_result_set(&sample_grid, xlsx_path.to_str().unwrap(), "xlsx").unwrap();

    for (label, path, tbl) in [
        ("CSV", &csv_path, "bulk_csv_test"),
        ("XLSX", &xlsx_path, "bulk_xlsx_test"),
    ] {
        let preview = io_transfer::preview_import_file(path.to_str().unwrap()).unwrap();
        let (_, rows) = io_transfer::read_import_file(path.to_str().unwrap()).unwrap();
        mssql::execute_query(&profile, Some("StudioTestDb"), &format!("DROP TABLE IF EXISTS dbo.{};", tbl), 10, false, false)
            .await
            .unwrap();
        let inserted = mssql::bulk_import_table(
            &profile,
            "StudioTestDb",
            "dbo",
            tbl,
            &preview.columns,
            &rows,
            true,
        )
        .await
        .expect(&format!("{} bulk_import_table failed", label));
        assert_eq!(inserted, 3, "{} should insert 3 rows", label);

        let verify_q = mssql::execute_query(
            &profile,
            Some("StudioTestDb"),
            &format!("SELECT id, score, is_vip, customer, notes FROM dbo.{} ORDER BY id;", tbl),
            100,
            false,
            false,
        )
        .await
        .unwrap();
        let out_rows = &verify_q.result_sets[0].rows;
        assert_eq!(out_rows.len(), 3);
        assert_eq!(out_rows[0][0].as_deref(), Some("101"));
        assert_eq!(out_rows[0][2].as_deref(), Some("true"));
        assert_eq!(out_rows[0][3].as_deref(), Some("Streamline"));
        assert_eq!(out_rows[2][1], None);
        println!(
            "5. {} TDS bulk_import_table ({} cols, typed BIGINT/FLOAT/BIT/NVARCHAR/NULL): PASS (3 rows verified)",
            label,
            preview.columns.len()
        );
    }

    let plan = mssql::execute_query(
        &profile,
        Some("StudioTestDb"),
        "SELECT * FROM dbo.vw_high_orders ORDER BY amount DESC",
        100,
        true,
        false,
    )
    .await
    .expect("SQL Server SHOWPLAN_XML failed");
    let tree = plan.plan_tree.expect("expected SQL Server plan_tree");
    assert!(sum_pct(&tree) > 50.0);
    println!("6. SQL Server SHOWPLAN_XML: PASS (root={}, total_cost={:.1}%)", tree.physical_op, sum_pct(&tree));

    let _ = std::fs::remove_file(csv_path);
    let _ = std::fs::remove_file(xlsx_path);
}

#[tokio::main]
async fn main() {
    let args: Vec<String> = std::env::args().collect();
    match args.get(1).map(String::as_str) {
        Some("--athena") => tokio::task::spawn_blocking(verify_athena_saved).await.unwrap(),
        Some("--fabric-plan") => verify_fabric_plan().await,
        Some("--sqlserver") => {
            let port: u16 = args.get(2).and_then(|s| s.parse().ok()).unwrap_or(14339);
            let pw = args.get(3).cloned().expect("usage: studio-verify --sqlserver <port> <password>");
            verify_sqlserver(port, pw).await;
        }
        _ => {
            eprintln!("Usage: studio-verify [--athena | --fabric-plan | --sqlserver <port> <password>]");
            std::process::exit(2);
        }
    }
}
