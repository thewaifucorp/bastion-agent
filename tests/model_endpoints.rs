//! `[[model_endpoints]]` end to end: bastion.toml → boot install → a model
//! name reaches the configured vendor, with its key and at its price.
//!
//! One test, in its own binary: the endpoints are installed once per process.

use bastion::config::{load_config, PricingConfig};
use bastion::model_endpoints::{self, ModelEndpoints};
use bastion::secret::MountedFileSecretResolver;
use tokio::io::{AsyncReadExt, AsyncWriteExt};

/// The example of docs/en/configuration.md, kept working by this test.
fn documented(fence: &str, containing: &str) -> String {
    let docs = include_str!("../docs/en/configuration.md");
    docs.split("```")
        .find(|block| block.starts_with(fence) && block.contains(containing))
        .expect("the documented example")
        .trim_start_matches(fence)
        .to_owned()
}

/// Answers one call and returns the request it received.
async fn answer_once(listener: tokio::net::TcpListener) -> String {
    let (mut socket, _) = listener.accept().await.unwrap();
    let mut seen = String::new();
    let mut chunk = [0u8; 8192];
    while !seen.contains("\"messages\"") || !seen.ends_with('}') {
        let n = socket.read(&mut chunk).await.unwrap();
        assert!(n > 0, "closed early: {seen}");
        seen.push_str(&String::from_utf8_lossy(&chunk[..n]));
    }
    let body = r#"{"model":"sabia-4-2026-01-06","choices":[{"message":{"content":"oi"}}],"usage":{"prompt_tokens":3,"completion_tokens":1}}"#;
    let reply = format!(
        "HTTP/1.1 200 OK\r\ncontent-type: application/json\r\ncontent-length: {}\r\nconnection: close\r\n\r\n{body}",
        body.len()
    );
    socket.write_all(reply.as_bytes()).await.unwrap();
    seen
}

#[tokio::test]
async fn a_configured_endpoint_serves_its_models() {
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let local = format!("http://{}/api", listener.local_addr().unwrap());
    let example = documented("toml", "[[model_endpoints]]");
    assert!(example.contains("https://chat.maritaca.ai/api"));

    let dir = tempfile::tempdir().unwrap();
    let config = dir.path().join("bastion.toml");
    let base = std::fs::read_to_string("bastion.toml").unwrap();
    std::fs::write(
        &config,
        format!(
            "{base}\n{}",
            example.replace("https://chat.maritaca.ai/api", &local)
        ),
    )
    .unwrap();
    let cfg = load_config(config.to_str().unwrap()).unwrap();

    std::fs::write(dir.path().join("MARITACA_API_KEY"), "k-test\n").unwrap();
    let secrets = MountedFileSecretResolver::new(dir.path());
    model_endpoints::install(ModelEndpoints::build(&cfg.model_endpoints, &secrets).unwrap())
        .unwrap();

    let catalog = bastion::model_catalog::merged_catalog(["maritaca/sabia-4"]);
    let entry = catalog.iter().find(|e| e.id == "maritaca/sabia-4").unwrap();
    assert_eq!(entry.provider_kind, "maritaca");

    let server = tokio::spawn(answer_once(listener));
    let provider = model_endpoints::resolve_provider("maritaca/sabia-4").unwrap();
    assert_eq!(provider.complete_simple("ola").await.unwrap(), "oi");
    let request = server.await.unwrap();
    assert!(
        request.starts_with("POST /api/chat/completions "),
        "{request}"
    );
    assert!(request.contains("Bearer k-test"));
    assert!(request.contains(r#""model":"sabia-4""#));

    // The documented price covers the name asked for and the dated name the
    // vendor may answer with; without it the call is refused.
    let prices = dir.path().join("prices.json");
    std::fs::write(&prices, documented("json", "sabia-4")).unwrap();
    let metered = bastion_types::CostBasis::Metered;
    let pricing = |overrides| {
        PricingConfig {
            overrides,
            attribute_namespace: None,
        }
        .build()
        .unwrap()
    };
    for model in ["sabia-4", "sabia-4-2026-01-06"] {
        assert!(pricing(Some(prices.clone()))
            .ensure_priced(metered, false, model)
            .is_ok());
    }
    assert!(pricing(None)
        .ensure_priced(metered, false, "sabia-4")
        .is_err());
}
