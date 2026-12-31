//! Exercise the shipped entry point. Every subprocess uses a disposable store.
use serde_json::{json, Value};
use std::io::Write;
use std::process::{Command, Stdio};

fn run(args: &[&str], requests: Vec<(&str, Value)>, microsoft: bool) -> Vec<Value> {
    let dir = std::env::temp_dir().join(format!("studio-cli-{}", uuid::Uuid::new_v4()));
    std::fs::create_dir_all(&dir).unwrap();
    let profile = if microsoft {
        // Missing identity must fail before any network or credential lookup.
        json!({"id":"fixture","name":"Workspace","engine":"power_bi","auth_mode":"entra_sso",
               "host":"example.invalid","group":"fixture"})
    } else {
        json!({"id":"fixture","name":"Test","engine":"sqlite","auth_mode":"local_file",
               "file_path":dir.join("data.sqlite")})
    };
    let store = dir.join("connections.json");
    let original = json!([profile]).to_string();
    std::fs::write(&store, &original).unwrap();
    let mut process = Command::new(env!("CARGO_BIN_EXE_streamline"))
        .args(args)
        .env("STREAMLINE_DATA_DIR", &dir)
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .spawn()
        .unwrap();
    let mut input = process.stdin.take().unwrap();
    for (id, (method, params)) in requests.iter().enumerate() {
        writeln!(
            input,
            "{}",
            json!({"jsonrpc":"2.0","id":id,"method":method,"params":params})
        )
        .unwrap();
    }
    drop(input);
    let output = process.wait_with_output().unwrap();
    assert_eq!(std::fs::read_to_string(&store).unwrap(), original);
    std::fs::remove_dir_all(&dir).unwrap();
    assert!(
        output.status.success(),
        "CLI {args:?} exited with {}: {}",
        output.status,
        String::from_utf8_lossy(&output.stderr)
    );
    let replies: Vec<Value> = std::str::from_utf8(&output.stdout)
        .unwrap()
        .lines()
        .map(|line| serde_json::from_str(line).unwrap())
        .collect();
    assert_eq!(requests.len(), replies.len());
    for (id, reply) in replies.iter().enumerate() {
        assert_eq!(reply["id"], id);
    }
    replies
}

#[test]
fn rpc_drains_single_and_pipelined_requests_at_eof() {
    for count in [1, 3] {
        let replies = run(&["rpc"], vec![("ping", json!({})); count], false);
        for reply in replies {
            assert_eq!(reply["result"]["ok"], true);
        }
    }

    let profile = json!({"id":"fixture","name":"Test","engine":"sqlite","auth_mode":"local_file"});
    let replies = run(
        &["rpc"],
        vec![
            ("list_databases", json!({"profile":profile})),
            (
                "execute_query",
                json!({"profile":profile,"sql":"SELECT 42","readOnly":true}),
            ),
            ("ping", json!({})),
        ],
        false,
    );
    assert_eq!(replies[0]["result"], json!(["main"]));
    assert_eq!(
        replies[1]["result"]["result_sets"][0]["rows"],
        json!([["42"]])
    );
    assert_eq!(replies[2]["result"]["ok"], true);
}

#[tokio::test]
async fn rpc_flushes_ordered_successes_and_errors_while_stdin_is_open() {
    use std::time::Duration;
    use tokio::io::{AsyncBufReadExt, AsyncWriteExt, BufReader};

    let mut child = tokio::process::Command::new(env!("CARGO_BIN_EXE_streamline"))
        .arg("rpc")
        .env(
            "STREAMLINE_DATA_DIR",
            std::env::temp_dir().join(uuid::Uuid::new_v4().to_string()),
        )
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .kill_on_drop(true)
        .spawn()
        .unwrap();
    let mut input = child.stdin.take().unwrap();
    let mut lines = BufReader::new(child.stdout.take().unwrap()).lines();

    tokio::time::timeout(Duration::from_secs(15), async {
        let batch = br#"{"jsonrpc":"2.0","id":9,"method":"ping"}
{"jsonrpc":"2.0","id":3,"method":"ping"}
{"jsonrpc":"2.0","id":1,"method":"ping"}

{bad json}
{"jsonrpc":"2.0","id":"oops","method":"unknown"}
{"jsonrpc":"2.0","id":"last","method":"ping"}
"#;
        input.write_all(batch).await.unwrap();
        input.flush().await.unwrap();
        for id in [
            json!(9),
            json!(3),
            json!(1),
            Value::Null,
            json!("oops"),
            json!("last"),
        ] {
            let line = lines.next_line().await.unwrap().unwrap();
            let reply: Value = serde_json::from_str(&line).unwrap();
            assert_eq!(reply["jsonrpc"], "2.0");
            assert_eq!(reply["id"], id);
            if id.is_null() {
                assert_eq!(reply["error"]["code"], -32700);
            } else if id == "oops" {
                assert_eq!(reply["error"]["code"], -32000);
            } else {
                assert_eq!(reply["result"]["ok"], true);
            }
        }
        drop(input);
        assert!(lines.next_line().await.unwrap().is_none());
        assert!(child.wait().await.unwrap().success());
    })
    .await
    .expect("RPC stalled with pipelined requests");
}

#[test]
fn rpc_help_and_errors_explain_the_query_profile() {
    let output = Command::new(env!("CARGO_BIN_EXE_streamline"))
        .args(["rpc", "--help"])
        .output()
        .unwrap();
    assert!(output.status.success());
    let help = String::from_utf8(output.stdout).unwrap();
    for method in [
        "ping",
        "get_connections",
        "execute_query",
        "list_databases",
        "list_objects",
    ] {
        assert!(help.contains(method), "{method} missing from rpc --help");
    }

    let replies = run(
        &["rpc"],
        vec![
            ("execute_query", json!({"sql":"SELECT 1"})),
            (
                "execute_query",
                json!({"profile":{"id":"fixture"},"sql":"SELECT 1"}),
            ),
        ],
        false,
    );
    for field in ["id", "name", "engine", "auth_mode"] {
        assert!(help.contains(field));
        for reply in &replies {
            assert!(reply["error"]["message"].as_str().unwrap().contains(field));
        }
    }
}

#[test]
fn headless_azure_metadata_pipe_drains_replies_and_requires_saved_identity() {
    let profile =
        json!({"id":"fixture","name":"Workspace","engine":"power_bi","auth_mode":"entra_sso"});
    let replies = run(
        &["--headless-azure", "rpc"],
        vec![
            ("get_connections", json!({})),
            ("list_databases", json!({"profile":profile})),
            ("execute_query", json!({"profile":profile,"sql":"SELECT 1"})),
            (
                "list_databases",
                json!({"profile":{"id":"","name":"Unsaved","engine":"power_bi","auth_mode":"entra_sso"}}),
            ),
        ],
        true,
    );
    assert_eq!(replies[0]["result"][0]["id"], "fixture");
    assert!(replies[1]["error"]["message"]
        .as_str()
        .unwrap()
        .contains("unique Azure identity"));
    assert!(replies[2]["error"].is_object());
    assert!(replies[3]["error"]["message"]
        .as_str()
        .unwrap()
        .contains("saved"));
}

#[test]
fn write_tool_is_separate_from_default_mcp_read_gate() {
    let ddl = "CREATE TABLE scratch(id integer)";
    let call = |name: &str, sql: &str, reason: &str| {
        (
            "tools/call",
            json!({
                "name":name, "arguments":{"connection":"fixture","database":"main","sql":sql,"reason":reason}
            }),
        )
    };
    for enabled in [false, true] {
        let mut args = vec!["mcp"];
        if enabled {
            args.push("--allow-write-tool");
        }
        let replies = run(
            &args,
            vec![
                ("tools/list", json!({})),
                call("execute_query", ddl, ""),
                call("execute_write", ddl, " "),
                call("execute_write", ddl, "Create local fixture"),
                call("execute_query", "SELECT 1 AS [north;south] WHERE 1=0", ""),
                (
                    "tools/call",
                    json!({"name":"list_objects","arguments":{"connection":"fixture","database":"main"}}),
                ),
            ],
            false,
        );
        let tools = replies[0]["result"]["tools"].as_array().unwrap();
        assert_eq!(tools.iter().any(|t| t["name"] == "execute_write"), enabled);
        assert!(tools
            .iter()
            .any(|t| t["name"] == "list_fabric_workspace_items"));
        for (index, expected) in [(1, true), (2, true), (3, !enabled), (4, false)] {
            assert_eq!(replies[index]["result"]["isError"], expected);
        }
        let payload = |index: usize| -> Value {
            serde_json::from_str(
                replies[index]["result"]["content"][0]["text"]
                    .as_str()
                    .unwrap(),
            )
            .unwrap()
        };
        let grid = &payload(4)["result_sets"][0];
        assert_eq!(grid["columns"][0]["name"], "north;south");
        assert_eq!(grid["rows"].as_array().unwrap().len(), 0);
        assert_eq!(
            payload(5)
                .as_array()
                .unwrap()
                .iter()
                .any(|n| n["name"] == "scratch"),
            enabled
        );
    }
}

#[test]
fn notebook_trace_preserves_same_named_bronze_and_silver_tables_in_offline_export() {
    let dir = std::env::temp_dir().join(format!("studio-lanes-{}", uuid::Uuid::new_v4()));
    let repo = dir.join("repo");
    let notebook = repo.join("LoadOrders.Notebook");
    let html_path = dir.join("lineage.html");
    std::fs::create_dir_all(&notebook).unwrap();
    std::fs::write(
        notebook.join("notebook-content.py"),
        r#"# Fabric notebook source
BRONZE_TABLE = "Bronze.dbo.Orders"
def save_delta(frame, target_table, source_alias="source", target_alias="target", mode="overwrite"):
    frame.write.mode(mode).saveAsTable(target_table)

orders = spark.table(BRONZE_TABLE)
save_delta(orders.alias("source"), "Silver.dbo.Orders", mode="overwrite")
"#,
    )
    .unwrap();
    let output = Command::new(env!("CARGO_BIN_EXE_streamline"))
        .args(["dax", "e2e-lineage", "--repo"])
        .arg(&repo)
        .args(["--upstream-code", "--json", "--html-out"])
        .arg(&html_path)
        .env("STREAMLINE_DATA_DIR", &dir)
        .output()
        .unwrap();
    assert!(
        output.status.success(),
        "Offline trace exited with {}: {}",
        output.status,
        String::from_utf8_lossy(&output.stderr)
    );
    let html = std::fs::read_to_string(&html_path).unwrap();
    std::fs::remove_dir_all(dir).unwrap();

    let graph = serde_json::from_slice::<Value>(&output.stdout).unwrap();
    let blob = html
        .split_once(r#"<script id="lineage-data" type="application/json">"#)
        .unwrap()
        .1
        .split_once("</script>")
        .unwrap()
        .0;
    let portable = serde_json::from_str::<Value>(blob).unwrap();
    assert_eq!(graph["nodes"], portable["nodes"]);
    assert_eq!(graph["edges"], portable["edges"]);
    let tables: Vec<_> = graph["nodes"]
        .as_array()
        .unwrap()
        .iter()
        .filter(|n| n["stage"] == "sql_table")
        .collect();
    assert_eq!(tables.len(), 2, "aliases and modes are not tables");
    let edges = graph["edges"].as_array().unwrap();
    let find = |edge_type| edges.iter().find(|e| e["edge_type"] == edge_type).unwrap();
    let read = find("code_reads_table");
    let write = find("code_writes_table");
    assert_eq!(read["to_id"], write["from_id"]);
    for (db, id) in [("Bronze", &read["from_id"]), ("Silver", &write["to_id"])] {
        let node = tables.iter().find(|n| &n["id"] == id).unwrap();
        assert_eq!(node["sql_database"], db);
        assert_eq!(node["sql_reference_only"], true);
        assert!(node.get("sql_origin").is_none());
    }
}
