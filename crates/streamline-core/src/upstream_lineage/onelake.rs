//! Optional Fabric runtime metadata. The workspace inventory supplies both GUIDs.
//! List one directory through the DFS filesystem API, streaming bounded batches.
use super::{read_bounded_json, read_bounded_text, ConnectionProfile, RuntimeCatalogResult};
use crate::fabric::OneLakeTarget;
use futures_util::stream::{self, StreamExt};
use reqwest::{Client, StatusCode, Url};
use std::collections::HashSet;
use std::time::Duration;

fn event_name<'a>(directory: &str, path: &'a str) -> Option<&'a str> {
    let (parent, name) = path.trim_start_matches('/').rsplit_once('/')?;
    let ext = name.rsplit_once('.')?.1.to_ascii_lowercase();
    (parent.eq_ignore_ascii_case(directory)
        && matches!(ext.as_str(), "json" | "jsonl" | "ndjson")
        && !name.contains(['\\', '?', '#', '%'])
        && !name.chars().any(char::is_control))
    .then_some(name)
}

pub(super) async fn collect_fabric_runtime_lineage(
    profile: &ConnectionProfile,
    target: OneLakeTarget,
) -> RuntimeCatalogResult {
    let mut result = RuntimeCatalogResult::default();
    let token = match crate::powerbi::resolve_onelake_token(profile).await {
        Ok(token) => token,
        Err(e) => {
            result.had_error = true;
            result
                .warnings
                .push(format!("Fabric OpenLineage unavailable. {e}"));
            return result;
        }
    };
    let filesystem = Url::parse(&format!(
        "https://onelake.dfs.fabric.microsoft.com/{}",
        target.workspace
    ))
    .expect("valid workspace GUID");
    let directory = format!("{}/Files/openlineage", target.lakehouse);
    if let Err(err) = scan(filesystem, &directory, &token, &mut result).await {
        result.had_error = true;
        result
            .warnings
            .push(format!("Fabric OpenLineage incomplete. {err}"));
    }
    result
}

async fn scan(
    filesystem: Url,
    directory: &str,
    token: &str,
    result: &mut RuntimeCatalogResult,
) -> Result<(), String> {
    let client = Client::builder()
        .timeout(Duration::from_secs(15))
        .redirect(reqwest::redirect::Policy::none())
        .build()
        .map_err(|_| "Could not create the OneLake client.")?;
    let mut continuation = String::new();
    let mut seen = HashSet::new();
    let mut files = HashSet::new();
    let mut failed = 0usize;
    let mut download_root = filesystem.clone();
    download_root
        .path_segments_mut()
        .map_err(|_| "Invalid OneLake path.")?
        .extend(directory.split('/'));
    loop {
        let mut request = client.get(filesystem.clone()).bearer_auth(token).query(&[
            ("resource", "filesystem"),
            ("directory", directory),
            ("recursive", "false"),
            ("maxResults", "256"),
        ]);
        if !continuation.is_empty() {
            request = request.query(&[("continuation", &continuation)]);
        }
        let response = request
            .send()
            .await
            .map_err(|_| "Listing request failed.")?;
        if response.status() == StatusCode::NOT_FOUND && seen.is_empty() {
            // The optional directory is absent in most Lakehouses.
            return Ok(());
        }
        if !response.status().is_success() {
            return Err(format!(
                "Listing returned HTTP {}.",
                response.status().as_u16()
            ));
        }
        continuation = response
            .headers()
            .get("x-ms-continuation")
            .map(|value| value.to_str())
            .transpose()
            .map_err(|_| "Invalid continuation token.")?
            .unwrap_or_default()
            .to_owned();
        let page = read_bounded_json(response, 2 * 1024 * 1024)
            .await
            .map_err(|_| "Invalid directory listing.")?;
        let paths = page["paths"]
            .as_array()
            .ok_or("Missing paths in OneLake response.")?;
        let mut urls = Vec::new();
        for entry in paths {
            if entry["isDirectory"].as_bool() == Some(true)
                || entry["isDirectory"].as_str() == Some("true")
            {
                continue;
            }
            let path = entry["name"]
                .as_str()
                .ok_or("Missing path in OneLake response.")?;
            let Some(name) = event_name(directory, path) else {
                continue;
            };
            if !files.insert(name.to_owned()) {
                continue;
            }
            let mut url = download_root.clone();
            url.path_segments_mut()
                .map_err(|_| "Invalid file path.")?
                .push(name);
            urls.push(url);
        }
        let mut responses = stream::iter(urls)
            .map(|url| {
                let req = client.get(url).bearer_auth(token);
                async move {
                    let response = req.send().await.ok()?.error_for_status().ok()?;
                    read_bounded_text(response, 4 * 1024 * 1024).await.ok()
                }
            })
            .buffered(4);
        while let Some(text) = responses.next().await {
            let Some(text) = text else {
                failed += 1;
                result.had_error = true;
                continue;
            };
            let (nodes, edges, columns, warnings) =
                streamline_dax::upstream_parser::parse_openlineage_events_json_with_warnings(&text);
            if !warnings.is_empty() {
                result.had_error = true;
                result.warnings.extend(warnings);
            }
            if (!nodes.is_empty() || !edges.is_empty()) && result.runtime_sources.is_empty() {
                result
                    .runtime_sources
                    .push("Fabric OpenLineage".to_string());
            }
            result.nodes.extend(nodes);
            result.edges.extend(edges);
            result.column_edges.extend(columns);
        }
        if continuation.is_empty() {
            break;
        }
        if !seen.insert(continuation.clone()) {
            return Err("OneLake repeated a continuation token.".into());
        }
    }
    if failed > 0 {
        return Err(format!(
            "{failed} of {} event files could not be read.",
            files.len()
        ));
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn only_direct_event_files_in_selected_lakehouse_are_requested() {
        let dir = "demo/Files/openlineage";
        assert_eq!(
            event_name(dir, "demo/Files/openlineage/log 1.NDJSON"),
            Some("log 1.NDJSON")
        );
        for path in [
            "other/Files/openlineage/job.json",
            "demo/Files/openlineage/../job.json",
            "demo/Files/openlineage/sub/job.json",
            "demo/Files/openlineage/job.csv",
            "demo/Files/openlineage/dir%2fjob.json",
            "demo/Files/openlineage/x?file.json",
        ] {
            assert_eq!(event_name(dir, path), None);
        }
    }

    #[tokio::test]
    async fn paginates_after_twenty_files_and_reports_partial_downloads() {
        use tokio::io::{AsyncReadExt, AsyncWriteExt};
        let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        let root = Url::parse(&format!(
            "http://{}/workspace",
            listener.local_addr().unwrap()
        ))
        .unwrap();
        let directory = "demo/Files/openlineage";
        let server = tokio::spawn(async move {
            let mut downloaded = HashSet::new();
            let mut pages = 0;
            for _ in 0..24 {
                let (mut socket, _) = listener.accept().await.unwrap();
                let mut req = vec![0; 4096];
                let len = socket.read(&mut req).await.unwrap();
                let request = std::str::from_utf8(&req[..len]).unwrap();
                let path = request.split_whitespace().nth(1).unwrap();
                let (status, header, body) = if path.starts_with("/workspace?") {
                    assert!(path.contains("directory=demo%2FFiles%2Fopenlineage"));
                    pages += 1;
                    let (header, range) = if pages == 1 {
                        ("x-ms-continuation: a+b=/c\r\n", 0..21)
                    } else {
                        assert!(path.contains("continuation=a%2Bb%3D%2Fc"));
                        ("", 20..22)
                    };
                    let paths: Vec<_> = range
                        .map(|n| serde_json::json!({"name": format!("{directory}/{n}.json")}))
                        .collect();
                    (
                        "200 OK",
                        header,
                        serde_json::json!({"paths":paths}).to_string(),
                    )
                } else {
                    assert!(path.starts_with("/workspace/demo/Files/openlineage/"));
                    assert!(downloaded.insert(path.to_owned()));
                    (
                        if path.ends_with("/21.json") {
                            "403 Forbidden"
                        } else {
                            "200 OK"
                        },
                        "",
                        "[]".into(),
                    )
                };
                let text = format!("HTTP/1.1 {status}\r\n{header}Content-Length: {}\r\nConnection: close\r\n\r\n{body}", body.len());
                socket.write_all(text.as_bytes()).await.unwrap();
            }
            (pages, downloaded.len())
        });
        let mut result = RuntimeCatalogResult::default();
        let err = scan(root, directory, "fixture", &mut result)
            .await
            .unwrap_err();
        assert!(err.contains("1 of 22"), "{err}");
        assert!(result.had_error);
        assert_eq!(server.await.unwrap(), (2, 22));
    }
}
