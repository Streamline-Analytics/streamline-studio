//! Read one Glue page at a time. Each request includes the continuation
//! token in the signed request body. Keep completed pages on later failures.
use super::{is_valid_aws_region, parse_s3_uri, read_bounded_json, read_bounded_text};
use crate::athena::AwsSigningContext;
use serde_json::{json, Value};
use std::{collections::HashSet, time::Duration};

// Keep distinct jobs across AWS profiles, even with identical or very long
// display names. Do not put the profile ID or S3 path in exported node IDs.
pub(super) fn node_key(scope: &str, name: &str) -> String {
    use sha2::{Digest, Sha256};
    let mut digest = Sha256::new();
    digest.update(scope);
    digest.update([0]);
    digest.update(name);
    digest
        .finalize()
        .iter()
        .take(12)
        .map(|b| format!("{b:02x}"))
        .collect()
}

pub(super) async fn script(
    ctx: &AwsSigningContext,
    location: &str,
) -> Result<Option<(String, bool)>, String> {
    let Some((bucket, key)) = parse_s3_uri(location) else {
        return Ok(None);
    };
    let lower = key.to_ascii_lowercase();
    let sql = lower.ends_with(".sql");
    if !sql && !lower.ends_with(".py") && !lower.ends_with(".scala") {
        return Ok(None);
    }
    let text = super::s3_get_object_bounded(ctx, &bucket, &key, 1024 * 1024).await?;
    Ok((!text.trim().is_empty()).then_some((text, sql)))
}

pub(super) struct Pages {
    params: Value,
    target: &'static str,
    field: &'static str,
    client: Option<reqwest::Client>,
    seen: HashSet<String>,
    done: bool,
}

impl Pages {
    pub(super) fn jobs() -> Self {
        Self::new("AWSGlue.GetJobs", "Jobs", json!({"MaxResults":25}))
    }

    fn tables(database: &str) -> Self {
        Self::new(
            "AWSGlue.GetTables",
            "TableList",
            json!({"DatabaseName":database,"MaxResults":25}),
        )
    }

    fn new(target: &'static str, field: &'static str, params: Value) -> Self {
        Self {
            params,
            target,
            field,
            client: None,
            seen: HashSet::new(),
            done: false,
        }
    }

    pub(super) async fn next(
        &mut self,
        ctx: &AwsSigningContext,
    ) -> Result<Option<Vec<Value>>, String> {
        if self.done {
            return Ok(None);
        }
        let body = serde_json::to_vec(&self.params).map_err(|e| e.to_string())?;
        let http = match &self.client {
            Some(c) => c,
            None => self.client.insert(client()?),
        };
        let response = request(ctx, http, self.target, body).await?;
        self.accept(response).map(Some)
    }

    fn accept(&mut self, mut response: Value) -> Result<Vec<Value>, String> {
        let items = response
            .get_mut(self.field)
            .and_then(Value::as_array_mut)
            .ok_or_else(|| format!("Glue returned no {} list.", self.field))?;
        let items = std::mem::take(items);
        match response.get("NextToken") {
            None | Some(Value::Null) => self.done = true,
            Some(Value::String(token)) if token.is_empty() => self.done = true,
            Some(Value::String(token)) if self.seen.insert(token.clone()) => {
                self.params["NextToken"] = Value::String(token.clone());
            }
            _ => return Err("Glue returned an invalid or repeated continuation token.".into()),
        }
        Ok(items)
    }
}

pub(super) async fn locations(
    ctx: &AwsSigningContext,
    database: &str,
    mut visit: impl FnMut(&str, &str, &str),
) -> Result<(), String> {
    let mut pages = Pages::tables(database);
    while let Some(tables) = pages.next(ctx).await? {
        for t in tables {
            table_locations(&t, &mut visit);
        }
    }
    Ok(())
}

fn table_locations(table: &Value, mut visit: impl FnMut(&str, &str, &str)) {
    if table
        .get("TableType")
        .and_then(Value::as_str)
        .is_some_and(|s| s.contains("VIEW"))
    {
        return;
    }
    let Some(name) = table
        .get("Name")
        .and_then(Value::as_str)
        .filter(|s| !s.is_empty())
    else {
        return;
    };
    let Some(storage) = table.get("StorageDescriptor") else {
        return;
    };
    let primary = storage.get("Location").and_then(Value::as_str);
    let additional = storage
        .get("AdditionalLocations")
        .and_then(Value::as_array)
        .into_iter()
        .flatten()
        .filter_map(Value::as_str);
    let mut seen = HashSet::new();
    for uri in primary.into_iter().chain(additional) {
        if let Some((bucket, key)) = parse_s3_uri(uri) {
            if seen.insert(uri) {
                visit(name, &bucket, &key);
            }
        }
    }
}

fn client() -> Result<reqwest::Client, String> {
    reqwest::Client::builder()
        .timeout(Duration::from_secs(15))
        .redirect(reqwest::redirect::Policy::none())
        .build()
        .map_err(|e| e.to_string())
}

async fn request(
    ctx: &AwsSigningContext,
    client: &reqwest::Client,
    target: &str,
    body: Vec<u8>,
) -> Result<Value, String> {
    let reg = ctx.region.trim().to_ascii_lowercase();
    if !is_valid_aws_region(&reg) {
        return Err("Invalid AWS region for Glue.".to_string());
    }
    let host = format!("glue.{reg}.amazonaws.com");
    let url = format!("https://{host}/");
    let signed = ctx.sign_request(
        "POST",
        &host,
        "/",
        "",
        "glue",
        &[
            ("content-type", "application/x-amz-json-1.1"),
            ("x-amz-target", target),
        ],
        &body,
    );

    let mut req = client
        .post(&url)
        .header("host", &host)
        .header("content-type", "application/x-amz-json-1.1")
        .header("x-amz-target", target)
        .header("x-amz-date", &signed.amz_date)
        .header("x-amz-content-sha256", &signed.payload_hash)
        .header("authorization", &signed.authorization)
        .body(body);
    if let Some(ref st) = signed.session_token {
        req = req.header("x-amz-security-token", st);
    }
    let resp = req
        .send()
        .await
        .map_err(|e| format!("Glue HTTP error: {}", e))?;
    if !resp.status().is_success() {
        let code = resp.status().as_u16();
        let detail = read_bounded_text(resp, 4096)
            .await
            .ok()
            .and_then(|txt| {
                serde_json::from_str::<Value>(&txt).ok().map(|v| {
                    let typ = v.get("__type").and_then(|x| x.as_str()).unwrap_or("");
                    let msg = v
                        .get("message")
                        .or_else(|| v.get("Message"))
                        .and_then(|x| x.as_str())
                        .unwrap_or("");
                    format!("{} {}", typ, msg).trim().to_string()
                })
            })
            .filter(|s| !s.is_empty());
        return Err(match detail {
            Some(d) => format!("Glue HTTP {}: {}", code, d),
            None => format!("Glue HTTP {}", code),
        });
    }
    read_bounded_json(resp, 8 * 1024 * 1024).await
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn inventories_jobs_past_the_first_page_and_handles_empty_pages() {
        let mut pages = Pages::jobs();
        let mut names = Vec::new();
        while !pages.done {
            assert_eq!(pages.params["MaxResults"], 25);
            let response = match pages.params.get("NextToken").and_then(Value::as_str) {
                None => json!({"Jobs": (0..25).collect::<Vec<_>>(), "NextToken": "a"}),
                Some("a") => json!({"Jobs": [], "NextToken": "b"}),
                Some("b") => json!({"Jobs": (25..50).collect::<Vec<_>>(), "NextToken": "c"}),
                Some("c") => json!({"Jobs": [50, 51]}),
                _ => panic!("unexpected token"),
            };
            names.extend(pages.accept(response).unwrap());
        }
        assert_eq!(pages.seen.len(), 3);
        assert_eq!(names.len(), 52);
        assert_eq!(names[51], 51);
    }

    #[test]
    fn preserves_completed_table_locations_on_invalid_or_repeated_pages() {
        let mut pages = Pages::tables("sales");
        let mut locations = Vec::new();
        let tables = pages.accept(json!({"TableList":[
            {"Name":"orders", "StorageDescriptor":{
                "Location":"s3://demo-bucket/sales/orders/",
                "AdditionalLocations":["s3://demo-bucket/sales/orders/", "s3://demo-bucket/history/orders/",
                    "https://example.invalid/", "s3://demo-bucket/../bad"]
            }},
            {"Name":"view", "TableType":"VIRTUAL_VIEW", "StorageDescriptor":{"Location":"s3://demo-bucket/skip"}}
        ], "NextToken":"same"})).unwrap();
        for table in tables {
            table_locations(&table, |name, bucket, key| {
                locations.push(format!("{name} {bucket}/{key}"))
            });
        }
        assert_eq!(pages.params["DatabaseName"], "sales");
        assert_eq!(pages.params["NextToken"], "same");
        assert!(pages
            .accept(json!({"TableList":[], "NextToken":"same"}))
            .unwrap_err()
            .contains("repeated"));
        assert!(pages.accept(json!({})).unwrap_err().contains("TableList"));
        assert_eq!(
            locations,
            [
                "orders demo-bucket/sales/orders/",
                "orders demo-bucket/history/orders/"
            ]
        );
    }

    #[test]
    fn shared_job_names_and_similar_s3_paths_have_distinct_keys() {
        let prefix = "same_long_folder/".repeat(8);
        assert_ne!(node_key("a", "Daily"), node_key("b", "Daily"));
        assert_ne!(
            node_key("a", &format!("{prefix}a")),
            node_key("a", &format!("{prefix}b"))
        );
    }
}
