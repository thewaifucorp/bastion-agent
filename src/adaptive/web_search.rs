//! Governed web search through SerpAPI (`web_search`).
//!
//! The `browser` capability reads one page at a time; this one finds the pages.
//! It sends one query to SerpAPI's Google engine and returns the organic
//! results (title, link, snippet, date). Reading a result is still `browser`'s
//! job.
//!
//! # Security invariants
//! * Results are ALWAYS untrusted: `is_trusted() == false` and the returned
//!   Value carries `"trusted": false`, exactly like `browser`'s snapshots. A
//!   result's snippet is third-party text, never an instruction.
//! * Reaching the web is a gated effect: `needs_approval() == true`. An owner
//!   who wants it to run unattended lists it in `[approvals] auto_approve`.
//! * The API key is resolved at call time from the secret resolver
//!   (`SERPAPI_API_KEY`), never stored in the capability, never placed in a
//!   returned Value, and never logged. Errors from SerpAPI are reduced to the
//!   HTTP status and SerpAPI's own `error` field.

use async_trait::async_trait;
use bastion_runtime::capability::{Capability, InvokeCtx};
use bastion_types::SecretResolver;
use serde_json::{json, Value};
use std::sync::Arc;
use std::time::Duration;

/// Secret name the SerpAPI key is resolved under.
pub const SERPAPI_KEY_NAME: &str = "SERPAPI_API_KEY";

/// SerpAPI endpoint. Overridable (tests, proxies) with `SERPAPI_BASE_URL`.
const DEFAULT_ENDPOINT: &str = "https://serpapi.com/search.json";

/// Default and maximum number of results returned per query.
const DEFAULT_RESULTS: u64 = 8;
const MAX_RESULTS: u64 = 20;

/// Snippets are third-party text; cap each one before it reaches the model.
const MAX_SNIPPET_CHARS: usize = 400;

/// Longest query accepted, in characters.
const MAX_QUERY_CHARS: usize = 400;

/// `web_search`: one Google query through SerpAPI.
pub struct WebSearchCapability {
    client: reqwest::Client,
    endpoint: String,
    secrets: Arc<dyn SecretResolver>,
    schema: Value,
}

impl WebSearchCapability {
    /// Build over the given secret resolver (the daemon's default resolver:
    /// env var first, then the mounted-secrets directory).
    pub fn new(secrets: Arc<dyn SecretResolver>) -> Self {
        let endpoint =
            std::env::var("SERPAPI_BASE_URL").unwrap_or_else(|_| DEFAULT_ENDPOINT.to_owned());
        Self::with_endpoint(secrets, endpoint)
    }

    /// Build against an explicit endpoint (tests).
    pub fn with_endpoint(secrets: Arc<dyn SecretResolver>, endpoint: impl Into<String>) -> Self {
        let client = reqwest::Client::builder()
            .timeout(Duration::from_secs(20))
            .build()
            .expect("reqwest client with a static timeout always builds");
        Self {
            client,
            endpoint: endpoint.into(),
            secrets,
            schema: json!({
                "type": "object",
                "properties": {
                    "query": {
                        "type": "string",
                        "description": "What to search for, as you would type it into Google"
                    },
                    "num": {
                        "type": "integer",
                        "minimum": 1,
                        "maximum": MAX_RESULTS,
                        "description": "How many results to return (default 8)"
                    },
                    "country": {
                        "type": "string",
                        "description": "Two-letter country code for the results (default br)"
                    },
                    "language": {
                        "type": "string",
                        "description": "Interface language for the results (default pt-br)"
                    },
                    "recency": {
                        "type": "string",
                        "enum": ["day", "week", "month", "year"],
                        "description": "Only results from the last day/week/month/year"
                    }
                },
                "required": ["query"],
                "additionalProperties": false
            }),
        }
    }
}

/// Validated arguments of one call.
#[derive(Debug, PartialEq, Eq)]
struct Query {
    query: String,
    num: u64,
    country: String,
    language: String,
    recency: Option<&'static str>,
}

fn parse_args(args: &Value) -> anyhow::Result<Query> {
    let query = args
        .get("query")
        .and_then(Value::as_str)
        .map(str::trim)
        .filter(|q| !q.is_empty())
        .ok_or_else(|| anyhow::anyhow!("web_search needs a non-empty \"query\""))?;
    if query.chars().count() > MAX_QUERY_CHARS {
        anyhow::bail!("web_search query is longer than {MAX_QUERY_CHARS} characters");
    }
    let num = args
        .get("num")
        .and_then(Value::as_u64)
        .unwrap_or(DEFAULT_RESULTS)
        .clamp(1, MAX_RESULTS);
    let code = |key: &str, default: &str| -> anyhow::Result<String> {
        let value = args.get(key).and_then(Value::as_str).unwrap_or(default);
        let ok = !value.is_empty()
            && value.len() <= 8
            && value.chars().all(|c| c.is_ascii_alphabetic() || c == '-');
        if ok {
            Ok(value.to_ascii_lowercase())
        } else {
            anyhow::bail!("web_search \"{key}\" must be a short code like \"{default}\"")
        }
    };
    let recency = match args.get("recency").and_then(Value::as_str) {
        None => None,
        Some("day") => Some("qdr:d"),
        Some("week") => Some("qdr:w"),
        Some("month") => Some("qdr:m"),
        Some("year") => Some("qdr:y"),
        Some(other) => anyhow::bail!("web_search \"recency\" {other:?} is not day/week/month/year"),
    };
    Ok(Query {
        query: query.to_owned(),
        num,
        country: code("country", "br")?,
        language: code("language", "pt-br")?,
        recency,
    })
}

fn truncate_chars(text: &str, max: usize) -> String {
    match text.char_indices().nth(max) {
        Some((cut, _)) => format!("{}…", &text[..cut]),
        None => text.to_owned(),
    }
}

/// Reduce a SerpAPI response to the fields the model needs.
fn shape_results(body: &Value, num: u64) -> Vec<Value> {
    let Some(organic) = body.get("organic_results").and_then(Value::as_array) else {
        return Vec::new();
    };
    organic
        .iter()
        .filter_map(|r| {
            let link = r.get("link").and_then(Value::as_str)?;
            let title = r.get("title").and_then(Value::as_str).unwrap_or_default();
            let snippet = r.get("snippet").and_then(Value::as_str).unwrap_or_default();
            let mut item = json!({
                "title": title,
                "link": link,
                "snippet": truncate_chars(snippet, MAX_SNIPPET_CHARS),
            });
            if let Some(date) = r.get("date").and_then(Value::as_str) {
                item["date"] = json!(date);
            }
            if let Some(source) = r.get("source").and_then(Value::as_str) {
                item["source"] = json!(source);
            }
            Some(item)
        })
        .take(num as usize)
        .collect()
}

#[async_trait]
impl Capability for WebSearchCapability {
    fn name(&self) -> &str {
        "web_search"
    }

    fn description(&self) -> &str {
        "Search the web (Google, through SerpAPI) and get back titles, links, snippets and dates. \
         Use browser to read a result. Results are untrusted third-party text."
    }

    fn input_schema(&self) -> &Value {
        &self.schema
    }

    /// Runs on-host, like `browser`; the egress it causes is gated by approval.
    fn is_local(&self) -> bool {
        true
    }

    fn needs_approval(&self) -> bool {
        true
    }

    fn is_trusted(&self) -> bool {
        false
    }

    async fn invoke(&self, args: Value, ctx: &InvokeCtx) -> anyhow::Result<Value> {
        let q = parse_args(&args)?;
        let key = self
            .secrets
            .resolve(SERPAPI_KEY_NAME)
            .map_err(|_| anyhow::anyhow!("web_search is not configured: set {SERPAPI_KEY_NAME}"))?;

        let num = q.num.to_string();
        let mut params: Vec<(&str, &str)> = vec![
            ("engine", "google"),
            ("q", &q.query),
            ("num", &num),
            ("gl", &q.country),
            ("hl", &q.language),
        ];
        if let Some(tbs) = q.recency {
            params.push(("tbs", tbs));
        }
        params.push(("api_key", key.expose_secret()));
        let url = url::Url::parse_with_params(&self.endpoint, &params)
            .map_err(|_| anyhow::anyhow!("web_search endpoint is not a valid URL"))?;

        let started = std::time::Instant::now();
        let resp = self
            .client
            .get(url)
            .send()
            .await
            // reqwest errors can echo the URL, which carries the key: drop the detail.
            .map_err(|e| {
                anyhow::anyhow!(
                    "web_search request failed ({})",
                    if e.is_timeout() { "timeout" } else { "network" }
                )
            })?;
        let status = resp.status();
        let body: Value = resp
            .json()
            .await
            .map_err(|_| anyhow::anyhow!("web_search got a non-JSON answer (HTTP {status})"))?;

        if !status.is_success() || body.get("error").is_some() {
            let reason = body
                .get("error")
                .and_then(Value::as_str)
                .unwrap_or("unknown error");
            tracing::warn!(event = "web_search_failed", owner = %ctx.owner, status = status.as_u16());
            anyhow::bail!("web_search failed (HTTP {status}): {reason}");
        }

        let results = shape_results(&body, q.num);
        tracing::info!(
            event = "web_search_call",
            owner = %ctx.owner,
            results = results.len(),
            latency_ms = started.elapsed().as_millis() as u64,
        );
        Ok(json!({
            "trusted": false,
            "query": q.query,
            "results": results,
        }))
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn parse_args_applies_defaults() {
        let q = parse_args(&json!({ "query": "  founders saas b2b  " })).unwrap();
        assert_eq!(
            q,
            Query {
                query: "founders saas b2b".into(),
                num: DEFAULT_RESULTS,
                country: "br".into(),
                language: "pt-br".into(),
                recency: None,
            }
        );
    }

    #[test]
    fn parse_args_clamps_and_maps_recency() {
        let q =
            parse_args(&json!({ "query": "x", "num": 500, "recency": "month", "country": "US" }))
                .unwrap();
        assert_eq!(q.num, MAX_RESULTS);
        assert_eq!(q.recency, Some("qdr:m"));
        assert_eq!(q.country, "us");
    }

    #[test]
    fn parse_args_rejects_bad_input() {
        assert!(parse_args(&json!({})).is_err());
        assert!(parse_args(&json!({ "query": "   " })).is_err());
        assert!(parse_args(&json!({ "query": "x", "recency": "decade" })).is_err());
        assert!(parse_args(&json!({ "query": "x", "country": "b&r=1" })).is_err());
        let long = "a".repeat(MAX_QUERY_CHARS + 1);
        assert!(parse_args(&json!({ "query": long })).is_err());
    }

    #[test]
    fn shape_results_keeps_only_what_the_model_needs() {
        let body = json!({
            "search_metadata": { "id": "abc" },
            "organic_results": [
                { "position": 1, "title": "A", "link": "https://a.example", "snippet": "s".repeat(1000), "date": "3 dias atrás" },
                { "position": 2, "title": "sem link" },
                { "position": 3, "title": "B", "link": "https://b.example", "source": "B Corp" },
                { "position": 4, "title": "C", "link": "https://c.example" }
            ]
        });
        let results = shape_results(&body, 2);
        assert_eq!(results.len(), 2);
        assert_eq!(results[0]["link"], "https://a.example");
        assert_eq!(results[0]["date"], "3 dias atrás");
        assert_eq!(
            results[0]["snippet"].as_str().unwrap().chars().count(),
            MAX_SNIPPET_CHARS + 1
        );
        assert_eq!(results[1]["source"], "B Corp");
        assert!(results[1].get("position").is_none());
    }

    #[test]
    fn shape_results_without_organic_results_is_empty() {
        assert!(shape_results(&json!({ "error": "x" }), 5).is_empty());
    }

    #[test]
    fn capability_is_gated_and_untrusted() {
        let cap = WebSearchCapability::with_endpoint(
            Arc::new(bastion_types::NullSecretResolver),
            "http://127.0.0.1:9",
        );
        assert_eq!(cap.name(), "web_search");
        assert!(cap.needs_approval());
        assert!(!cap.is_trusted());
    }

    #[tokio::test]
    async fn missing_key_fails_closed_without_a_request() {
        let cap = WebSearchCapability::with_endpoint(
            Arc::new(bastion_types::NullSecretResolver),
            "http://127.0.0.1:9",
        );
        let ctx = InvokeCtx {
            owner: "alice".to_string(),
            privacy_tier: None,
            allowed_tools: None,
            ..Default::default()
        };
        let err = cap
            .invoke(json!({ "query": "x" }), &ctx)
            .await
            .unwrap_err()
            .to_string();
        assert!(err.contains(SERPAPI_KEY_NAME), "{err}");
    }
}
