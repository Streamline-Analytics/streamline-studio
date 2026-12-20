//! Unified 12-engine dispatcher shared by Streamline Studio Desktop (Tauri),
//! `streamline` CLI, `streamline mcp`, and the VS Code / Cursor extension sidecar.

use crate::models::{
    ActiveSessionItem, ColumnItem, ConnectionProfile, EngineKind, ObjectItem, QueryResultPayload,
};
use crate::{
    athena, bigquery, clickhouse, databricks, duckdb_engine, mssql, mysql, postgres, powerbi,
    snowflake, sqlite, ssh_tunnel, trino,
};

pub async fn test_connection(profile: &ConnectionProfile) -> Result<String, String> {
    let (p, _tunnel) = ssh_tunnel::maybe_open_tunnel(profile).await?;
    match p.engine {
        EngineKind::Fabric | EngineKind::SqlServer => mssql::test_connection(&p).await,
        EngineKind::Athena => tokio::task::spawn_blocking(move || athena::test_connection(&p))
            .await
            .map_err(|e| format!("Athena task failed: {}", e))?,
        EngineKind::Snowflake => snowflake::test_connection(&p).await,
        EngineKind::Databricks => databricks::test_connection(&p).await,
        EngineKind::Postgres => postgres::test_connection(&p).await,
        EngineKind::Bigquery => bigquery::test_connection(&p).await,
        EngineKind::Duckdb => tokio::task::spawn_blocking(move || duckdb_engine::test_connection(&p))
            .await
            .map_err(|e| format!("DuckDB task failed: {}", e))?,
        EngineKind::Mysql => mysql::test_connection(&p).await,
        EngineKind::Clickhouse => clickhouse::test_connection(&p).await,
        EngineKind::Trino => trino::test_connection(&p).await,
        EngineKind::Sqlite => tokio::task::spawn_blocking(move || sqlite::test_connection(&p))
            .await
            .map_err(|e| format!("SQLite task failed: {}", e))?,
        EngineKind::PowerBi => powerbi::test_connection(&p).await,
    }
}

pub async fn list_databases(profile: &ConnectionProfile) -> Result<Vec<String>, String> {
    let (p, _tunnel) = ssh_tunnel::maybe_open_tunnel(profile).await?;
    match p.engine {
        EngineKind::Fabric | EngineKind::SqlServer => mssql::list_databases(&p).await,
        EngineKind::Athena => tokio::task::spawn_blocking(move || athena::list_databases(&p))
            .await
            .map_err(|e| format!("Athena task failed: {}", e))?,
        EngineKind::Snowflake => snowflake::list_databases(&p).await,
        EngineKind::Databricks => databricks::list_databases(&p).await,
        EngineKind::Postgres => postgres::list_databases(&p).await,
        EngineKind::Bigquery => bigquery::list_databases(&p).await,
        EngineKind::Duckdb => tokio::task::spawn_blocking(move || duckdb_engine::list_databases(&p))
            .await
            .map_err(|e| format!("DuckDB task failed: {}", e))?,
        EngineKind::Mysql => mysql::list_databases(&p).await,
        EngineKind::Clickhouse => clickhouse::list_databases(&p).await,
        EngineKind::Trino => trino::list_databases(&p).await,
        EngineKind::Sqlite => tokio::task::spawn_blocking(move || sqlite::list_databases(&p))
            .await
            .map_err(|e| format!("SQLite task failed: {}", e))?,
        EngineKind::PowerBi => powerbi::list_databases(&p).await,
    }
}

pub async fn list_objects(
    profile: &ConnectionProfile,
    database: &str,
) -> Result<Vec<ObjectItem>, String> {
    let (p, _tunnel) = ssh_tunnel::maybe_open_tunnel(profile).await?;
    let db = database.to_string();
    match p.engine {
        EngineKind::Fabric | EngineKind::SqlServer => mssql::list_objects(&p, &db).await,
        EngineKind::Athena => tokio::task::spawn_blocking(move || athena::list_objects(&p, &db))
            .await
            .map_err(|e| format!("Athena task failed: {}", e))?,
        EngineKind::Snowflake => snowflake::list_objects(&p, &db).await,
        EngineKind::Databricks => databricks::list_objects(&p, &db).await,
        EngineKind::Postgres => postgres::list_objects(&p, &db).await,
        EngineKind::Bigquery => bigquery::list_objects(&p, &db).await,
        EngineKind::Duckdb => {
            tokio::task::spawn_blocking(move || duckdb_engine::list_objects(&p, &db))
                .await
                .map_err(|e| format!("DuckDB task failed: {}", e))?
        }
        EngineKind::Mysql => mysql::list_objects(&p, &db).await,
        EngineKind::Clickhouse => clickhouse::list_objects(&p, &db).await,
        EngineKind::Trino => trino::list_objects(&p, &db).await,
        EngineKind::Sqlite => tokio::task::spawn_blocking(move || sqlite::list_objects(&p, &db))
            .await
            .map_err(|e| format!("SQLite task failed: {}", e))?,
        EngineKind::PowerBi => powerbi::list_objects(&p, &db).await,
    }
}

pub async fn list_fabric_workspace_items(
    profile: &ConnectionProfile,
    databases: &[String],
) -> Vec<ObjectItem> {
    if !matches!(profile.engine, EngineKind::Fabric | EngineKind::PowerBi) {
        return Vec::new();
    }
    crate::upstream_lineage::list_fabric_workspace_code_objects(profile, databases).await
}

pub async fn list_columns(
    profile: &ConnectionProfile,
    database: &str,
    schema: &str,
    table: &str,
) -> Result<Vec<ColumnItem>, String> {
    let (p, _tunnel) = ssh_tunnel::maybe_open_tunnel(profile).await?;
    let db = database.to_string();
    let sch = schema.to_string();
    let tbl = table.to_string();
    match p.engine {
        EngineKind::Fabric | EngineKind::SqlServer => {
            mssql::list_columns(&p, &db, &sch, &tbl).await
        }
        EngineKind::Athena => {
            tokio::task::spawn_blocking(move || athena::list_columns(&p, &db, &tbl))
                .await
                .map_err(|e| format!("Athena task failed: {}", e))?
        }
        EngineKind::Snowflake => snowflake::list_columns(&p, &db, &sch, &tbl).await,
        EngineKind::Databricks => databricks::list_columns(&p, &db, &tbl).await,
        EngineKind::Postgres => postgres::list_columns(&p, &db, &sch, &tbl).await,
        EngineKind::Bigquery => bigquery::list_columns(&p, &db, &tbl).await,
        EngineKind::Duckdb => {
            tokio::task::spawn_blocking(move || duckdb_engine::list_columns(&p, &db, &sch, &tbl))
                .await
                .map_err(|e| format!("DuckDB task failed: {}", e))?
        }
        EngineKind::Mysql => mysql::list_columns(&p, &db, &sch, &tbl).await,
        EngineKind::Clickhouse => clickhouse::list_columns(&p, &db, &sch, &tbl).await,
        EngineKind::Trino => trino::list_columns(&p, &db, &tbl).await,
        EngineKind::Sqlite => tokio::task::spawn_blocking(move || sqlite::list_columns(&p, &tbl))
            .await
            .map_err(|e| format!("SQLite task failed: {}", e))?,
        EngineKind::PowerBi => powerbi::list_columns(&p, &db, &sch, &tbl).await,
    }
}

pub async fn script_object(
    profile: &ConnectionProfile,
    database: &str,
    schema: &str,
    name: &str,
    kind: &str,
) -> Result<String, String> {
    let (p, _tunnel) = ssh_tunnel::maybe_open_tunnel(profile).await?;
    let db = database.to_string();
    let sch = schema.to_string();
    let nm = name.to_string();
    let kd = kind.to_string();
    match p.engine {
        EngineKind::Fabric => {
            if kd.eq_ignore_ascii_case("NOTEBOOK") || kd.eq_ignore_ascii_case("PIPELINE") {
                crate::upstream_lineage::fetch_fabric_code_definition(&p, &db, &nm, &kd).await
            } else {
                mssql::script_object(&p, &db, &sch, &nm, &kd).await
            }
        }
        EngineKind::SqlServer => mssql::script_object(&p, &db, &sch, &nm, &kd).await,
        EngineKind::Athena => {
            tokio::task::spawn_blocking(move || athena::script_object(&p, &db, &nm, &kd))
                .await
                .map_err(|e| format!("Athena task failed: {}", e))?
        }
        EngineKind::Snowflake => snowflake::script_object(&p, &db, &sch, &nm, &kd).await,
        EngineKind::Databricks => databricks::script_object(&p, &db, &nm, &kd).await,
        EngineKind::Postgres => postgres::script_object(&p, &db, &sch, &nm, &kd).await,
        EngineKind::Bigquery => bigquery::script_object(&p, &db, &nm, &kd).await,
        EngineKind::Duckdb => {
            tokio::task::spawn_blocking(move || duckdb_engine::script_object(&p, &db, &sch, &nm, &kd))
                .await
                .map_err(|e| format!("DuckDB task failed: {}", e))?
        }
        EngineKind::Mysql => mysql::script_object(&p, &db, &sch, &nm, &kd).await,
        EngineKind::Clickhouse => clickhouse::script_object(&p, &db, &sch, &nm).await,
        EngineKind::Trino => trino::script_object(&p, &db, &nm, &kd).await,
        EngineKind::Sqlite => tokio::task::spawn_blocking(move || sqlite::script_object(&p, &nm))
            .await
            .map_err(|e| format!("SQLite task failed: {}", e))?,
        EngineKind::PowerBi => {
            if kd.eq_ignore_ascii_case("NOTEBOOK") || kd.eq_ignore_ascii_case("PIPELINE") {
                crate::upstream_lineage::fetch_fabric_code_definition(&p, &db, &nm, &kd).await
            } else {
                powerbi::script_object(&p, &db, &sch, &nm, &kd).await
            }
        }
    }
}

pub async fn execute_query(
    profile: &ConnectionProfile,
    database: Option<&str>,
    sql: &str,
    max_rows: usize,
    estimated_plan: bool,
    actual_plan: bool,
) -> Result<QueryResultPayload, String> {
    let (p, _tunnel) = ssh_tunnel::maybe_open_tunnel(profile).await?;
    let db_owned = database.map(String::from);
    let sql_owned = sql.to_string();

    match p.engine {
        EngineKind::Fabric | EngineKind::SqlServer => {
            mssql::execute_query(&p, db_owned.as_deref(), &sql_owned, max_rows, estimated_plan, actual_plan).await
        }
        EngineKind::Athena => tokio::task::spawn_blocking(move || {
            athena::execute_query(&p, db_owned.as_deref(), &sql_owned, max_rows, estimated_plan, actual_plan)
        })
        .await
        .map_err(|e| format!("Athena execution task failed: {}", e))?,
        EngineKind::Snowflake => {
            snowflake::execute_query(&p, db_owned.as_deref(), &sql_owned, max_rows, estimated_plan, actual_plan).await
        }
        EngineKind::Databricks => {
            databricks::execute_query(&p, db_owned.as_deref(), &sql_owned, max_rows, estimated_plan, actual_plan).await
        }
        EngineKind::Postgres => {
            postgres::execute_query(&p, db_owned.as_deref(), &sql_owned, max_rows, estimated_plan, actual_plan).await
        }
        EngineKind::Bigquery => {
            bigquery::execute_query(&p, db_owned.as_deref(), &sql_owned, max_rows, estimated_plan, actual_plan).await
        }
        EngineKind::Duckdb => tokio::task::spawn_blocking(move || {
            duckdb_engine::execute_query(&p, db_owned.as_deref(), &sql_owned, max_rows, estimated_plan, actual_plan)
        })
        .await
        .map_err(|e| format!("DuckDB execution task failed: {}", e))?,
        EngineKind::Mysql => {
            mysql::execute_query(&p, db_owned.as_deref(), &sql_owned, max_rows, estimated_plan, actual_plan).await
        }
        EngineKind::Clickhouse => {
            clickhouse::execute_query(&p, db_owned.as_deref(), &sql_owned, max_rows, estimated_plan, actual_plan).await
        }
        EngineKind::Trino => {
            trino::execute_query(&p, db_owned.as_deref(), &sql_owned, max_rows, estimated_plan, actual_plan).await
        }
        EngineKind::Sqlite => tokio::task::spawn_blocking(move || {
            sqlite::execute_query(&p, &sql_owned, max_rows, estimated_plan, actual_plan)
        })
        .await
        .map_err(|e| format!("SQLite execution task failed: {}", e))?,
        EngineKind::PowerBi => {
            powerbi::execute_query(
                &p,
                db_owned.as_deref(),
                &sql_owned,
                max_rows,
                estimated_plan,
                actual_plan,
            )
            .await
        }
    }
}

pub async fn list_activity(
    profile: &ConnectionProfile,
    database: Option<&str>,
) -> Result<Vec<ActiveSessionItem>, String> {
    let (p, _tunnel) = ssh_tunnel::maybe_open_tunnel(profile).await?;
    match p.engine {
        EngineKind::Fabric | EngineKind::SqlServer => mssql::list_activity(&p, database).await,
        EngineKind::Athena => tokio::task::spawn_blocking(move || athena::list_activity(&p))
            .await
            .map_err(|e| format!("Athena activity task failed: {}", e))?,
        EngineKind::Snowflake => snowflake::list_activity(&p).await,
        EngineKind::Databricks => databricks::list_activity(&p).await,
        EngineKind::Postgres => postgres::list_activity(&p, database).await,
        EngineKind::Bigquery => bigquery::list_activity(&p).await,
        EngineKind::Duckdb => tokio::task::spawn_blocking(move || duckdb_engine::list_activity(&p))
            .await
            .map_err(|e| format!("DuckDB activity task failed: {}", e))?,
        EngineKind::Mysql => mysql::list_activity(&p).await,
        EngineKind::Clickhouse => clickhouse::list_activity(&p).await,
        EngineKind::Trino => trino::list_activity(&p).await,
        EngineKind::Sqlite => tokio::task::spawn_blocking(move || sqlite::list_activity(&p))
            .await
            .map_err(|e| format!("SQLite activity task failed: {}", e))?,
        EngineKind::PowerBi => powerbi::list_activity(&p, database).await,
    }
}

pub async fn kill_session(
    profile: &ConnectionProfile,
    database: Option<&str>,
    session_id: &str,
) -> Result<String, String> {
    let (p, _tunnel) = ssh_tunnel::maybe_open_tunnel(profile).await?;
    let sid = session_id.to_string();
    match p.engine {
        EngineKind::Fabric | EngineKind::SqlServer => mssql::kill_session(&p, &sid).await,
        EngineKind::Athena => tokio::task::spawn_blocking(move || athena::kill_session(&p, &sid))
            .await
            .map_err(|e| format!("Athena cancel task failed: {}", e))?,
        EngineKind::Snowflake => snowflake::kill_session(&p, &sid).await,
        EngineKind::Databricks => databricks::kill_session(&p, &sid).await,
        EngineKind::Postgres => postgres::kill_session(&p, database, &sid).await,
        EngineKind::Bigquery => bigquery::kill_session(&p, &sid).await,
        EngineKind::Duckdb => Err("Embedded DuckDB sessions cannot be killed remotely.".to_string()),
        EngineKind::Mysql => mysql::kill_session(&p, &sid).await,
        EngineKind::Clickhouse => clickhouse::kill_session(&p, &sid).await,
        EngineKind::Trino => trino::kill_session(&p, &sid).await,
        EngineKind::Sqlite => Err("Embedded SQLite sessions cannot be killed remotely.".to_string()),
        EngineKind::PowerBi => powerbi::kill_session(&p, database, &sid).await,
    }
}
