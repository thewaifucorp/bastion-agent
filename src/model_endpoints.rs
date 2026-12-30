//! `[[model_endpoints]]`: vendors that speak the OpenAI protocol, added by
//! configuration (bastion-core's `openai_compat`).
//!
//! Everything in the daemon that turns a model name into a provider goes
//! through [`resolve_provider`] and [`provider_kind`] here, never straight to
//! `bastion_providers::registry`: the registry sends any `a/b` name to
//! OpenRouter, so a call meant for `maritaca/sabia-4` would reach another
//! vendor.
//!
//! The endpoints are installed once at boot, like the provider keys the
//! registry reads from the environment. Changing them takes a restart.

use std::collections::{BTreeMap, BTreeSet};
use std::sync::{Arc, OnceLock};

use bastion_providers::openai_compat::{
    OpenAiCompatConfig, OpenAiCompatModel, OpenAiCompatRegistry,
};
use bastion_providers::{registry, Provider, SharedProvider};
use bastion_runtime::agent::ports::ProviderResolver;
use bastion_types::provider_catalog::ModelCapability;
use bastion_types::{BastionError, SecretResolver, SecretValue};
use serde::Deserialize;

/// One `[[model_endpoints]]` entry.
#[derive(Debug, Deserialize, Clone)]
#[serde(deny_unknown_fields)]
pub struct ModelEndpointConfig {
    /// Prefix of the model names: `<id>/<model>`.
    pub id: String,
    /// Name shown by `GET /providers`. Absent: the id.
    #[serde(default)]
    pub name: Option<String>,
    /// Address `/chat/completions` is appended to. `https`, or `http` on
    /// this machine.
    pub base_url: String,
    /// NAME of the variable (or `BASTION_SECRETS_DIR` file) with the key.
    pub api_key_env: String,
    pub models: Vec<EndpointModelConfig>,
}

#[derive(Debug, Deserialize, Clone)]
#[serde(deny_unknown_fields)]
pub struct EndpointModelConfig {
    /// The name the vendor uses.
    pub name: String,
    pub context_limit: usize,
    /// Absent: text only.
    #[serde(default)]
    pub capabilities: BTreeSet<ModelCapability>,
}

/// What `GET /providers` and the model catalog show about an endpoint.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct EndpointInfo {
    pub display_name: String,
    pub env_key: String,
    pub connected: bool,
    /// Full names, `<id>/<model>`.
    pub models: Vec<String>,
}

#[derive(Debug, Default)]
pub struct ModelEndpoints {
    registry: OpenAiCompatRegistry,
    info: BTreeMap<String, EndpointInfo>,
}

impl ModelEndpoints {
    /// Validate every entry and resolve its key. A bad entry is an error; a
    /// missing key only leaves that endpoint disconnected, so one absent key
    /// does not stop a daemon that runs on another provider.
    pub fn build(
        entries: &[ModelEndpointConfig],
        secrets: &dyn SecretResolver,
    ) -> anyhow::Result<Self> {
        let mut built = Self::default();
        for entry in entries {
            let id = entry.id.as_str();
            // Never echo the value: the likely mistake is the key itself.
            if !is_variable_name(&entry.api_key_env) {
                anyhow::bail!(
                    "[[model_endpoints]] '{id}': api_key_env must be the NAME of a variable \
                     (like MARITACA_API_KEY), not the key"
                );
            }
            if built.info.contains_key(id) {
                anyhow::bail!("[[model_endpoints]] '{id}' is configured twice");
            }
            let mut config =
                OpenAiCompatConfig::new(id, &entry.base_url, entry.api_key_env.as_str());
            for model in &entry.models {
                if config.models.contains_key(&model.name) {
                    anyhow::bail!(
                        "[[model_endpoints]] '{id}' lists model '{}' twice",
                        model.name
                    );
                }
                config = config.with_model(
                    &model.name,
                    OpenAiCompatModel::new(model.context_limit)
                        .with_capabilities(model.capabilities.iter().copied()),
                );
            }
            let connected = secrets.resolve(&entry.api_key_env).is_ok();
            let registered = if connected {
                built.registry.register(config, secrets)
            } else {
                // Checked all the same, then dropped: a bad address must not
                // wait for the key to be noticed.
                OpenAiCompatRegistry::new().register(config, &Unset)
            };
            registered.map_err(|e| anyhow::anyhow!("[[model_endpoints]] '{id}': {e}"))?;
            built.info.insert(
                entry.id.clone(),
                EndpointInfo {
                    display_name: entry.name.clone().unwrap_or_else(|| entry.id.clone()),
                    env_key: entry.api_key_env.clone(),
                    connected,
                    models: entry
                        .models
                        .iter()
                        .map(|m| format!("{id}/{}", m.name))
                        .collect(),
                },
            );
        }
        Ok(built)
    }

    /// The configured endpoints, by id.
    pub fn iter(&self) -> impl Iterator<Item = (&str, &EndpointInfo)> {
        self.info.iter().map(|(id, info)| (id.as_str(), info))
    }

    fn endpoint_of<'a>(&self, model: &'a str) -> Option<(&'a str, &EndpointInfo)> {
        let (id, _) = model.split_once('/')?;
        self.info.get(id).map(|info| (id, info))
    }

    /// The endpoint id, or the registry's own kind.
    pub fn provider_kind<'a>(&self, model: &'a str) -> &'a str {
        match self.endpoint_of(model) {
            Some((id, _)) => id,
            None => registry::resolve_provider_kind(model),
        }
    }

    pub fn resolve_provider(&self, model: &str) -> anyhow::Result<Box<dyn Provider>> {
        if let Some((id, info)) = self.endpoint_of(model) {
            if !info.connected {
                anyhow::bail!(
                    "provider '{id}' is not connected: set {} and restart the daemon",
                    info.env_key
                );
            }
        }
        self.registry.resolve(model)
    }
}

fn is_variable_name(name: &str) -> bool {
    name.starts_with(|c: char| c.is_ascii_uppercase())
        && name
            .chars()
            .all(|c| c.is_ascii_uppercase() || c.is_ascii_digit() || c == '_')
}

/// Stands in for a key that is not set, only to validate the entry.
struct Unset;

impl SecretResolver for Unset {
    fn resolve(&self, _name: &str) -> Result<SecretValue, BastionError> {
        Ok(SecretValue::new("unset"))
    }
}

static INSTALLED: OnceLock<ModelEndpoints> = OnceLock::new();

/// Make `endpoints` the ones this process uses. Called once, at boot, before
/// the first provider is built.
pub fn install(endpoints: ModelEndpoints) -> anyhow::Result<()> {
    INSTALLED
        .set(endpoints)
        .map_err(|_| anyhow::anyhow!("model endpoints are already installed"))
}

/// The installed endpoints; none before [`install`].
pub fn installed() -> &'static ModelEndpoints {
    static NONE: OnceLock<ModelEndpoints> = OnceLock::new();
    INSTALLED
        .get()
        .unwrap_or_else(|| NONE.get_or_init(ModelEndpoints::default))
}

/// Which provider serves `model`.
pub fn provider_kind(model: &str) -> &str {
    installed().provider_kind(model)
}

/// Build the provider that serves `model`.
pub fn resolve_provider(model: &str) -> anyhow::Result<Box<dyn Provider>> {
    installed().resolve_provider(model)
}

/// `bastion_providers::registry::resolve_reflector_provider`, aware of the
/// endpoints: an explicit model gets its own provider, otherwise the agent's
/// is reused.
pub fn resolve_reflector_provider(
    configured_model: Option<&str>,
    default_model: &str,
    default_provider: SharedProvider,
) -> anyhow::Result<SharedProvider> {
    match configured_model.filter(|m| !m.trim().is_empty() && *m != default_model) {
        Some(model) => Ok(Arc::new(tokio::sync::RwLock::new(resolve_provider(model)?))),
        None => Ok(default_provider),
    }
}

/// The loop's `ProviderResolver` (fallback ladder).
pub struct EndpointProviderResolver;

impl ProviderResolver for EndpointProviderResolver {
    fn resolve(&self, model: &str) -> anyhow::Result<Box<dyn Provider>> {
        resolve_provider(model)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    struct OneKey;

    impl SecretResolver for OneKey {
        fn resolve(&self, name: &str) -> Result<SecretValue, BastionError> {
            match name {
                "PRESENT_KEY" => Ok(SecretValue::new("k-1234")),
                _ => Err(BastionError::SecretNotFound { name: name.into() }),
            }
        }
    }

    #[derive(Deserialize)]
    struct Doc {
        model_endpoints: Vec<ModelEndpointConfig>,
    }

    fn endpoints(id: &str, url: &str, key: &str) -> anyhow::Result<ModelEndpoints> {
        let doc: Doc = toml::from_str(&format!(
            r#"
            [[model_endpoints]]
            id = "{id}"
            name = "Maritaca"
            base_url = "{url}"
            api_key_env = "{key}"
            models = [
              {{ name = "sabia-4", context_limit = 128000, capabilities = ["tools", "usage"] }},
              {{ name = "sabiazinho-4", context_limit = 128000 }},
            ]
            "#
        ))?;
        ModelEndpoints::build(&doc.model_endpoints, &OneKey)
    }

    const URL: &str = "https://chat.maritaca.ai/api";

    #[test]
    fn a_configured_model_goes_to_its_endpoint_and_others_do_not_change() {
        let e = endpoints("maritaca", URL, "PRESENT_KEY").unwrap();
        let p = e.resolve_provider("maritaca/sabia-4").unwrap();
        assert_eq!((p.name(), p.model_name()), ("maritaca", "sabia-4"));
        assert_eq!(p.context_limit(), 128_000);
        assert_eq!(e.provider_kind("maritaca/sabia-4"), "maritaca");
        assert_eq!(e.provider_kind("meta/llama"), "openrouter");
        assert_eq!(e.provider_kind("claude-sonnet-4-5"), "anthropic");
        assert_eq!(e.resolve_provider("llama3").unwrap().name(), "ollama");
    }

    #[test]
    fn a_missing_key_leaves_it_disconnected_and_never_reaches_openrouter() {
        let e = endpoints("maritaca", URL, "ABSENT_KEY").unwrap();
        assert!(!e.iter().next().unwrap().1.connected);
        assert_eq!(e.provider_kind("maritaca/sabia-4"), "maritaca");
        let error = e.resolve_provider("maritaca/sabia-4").err().unwrap();
        assert!(error.to_string().contains("ABSENT_KEY"), "{error}");
    }

    #[test]
    fn a_model_that_is_not_listed_is_an_error() {
        let e = endpoints("maritaca", URL, "PRESENT_KEY").unwrap();
        assert!(e.resolve_provider("maritaca/other").is_err());
    }

    #[test]
    fn a_bad_entry_is_refused_with_or_without_the_key() {
        for key in ["PRESENT_KEY", "ABSENT_KEY"] {
            // `ollama` is what the egress policy treats as local.
            assert!(endpoints("ollama", URL, key).is_err());
            assert!(endpoints("maritaca", "http://x.example", key).is_err());
        }
        let doc = |extra: &str| {
            toml::from_str::<Doc>(&format!(
                "[[model_endpoints]]\nid=\"a\"\nbase_url=\"{URL}\"\napi_key_env=\"K\"\n{extra}"
            ))
        };
        assert!(doc("models=[]\napi_key=\"x\"").is_err());
        let model = "{name=\"m\",context_limit=1}";
        for models in [String::new(), format!("{model},{model}")] {
            let doc = doc(&format!("models=[{models}]")).unwrap();
            assert!(ModelEndpoints::build(&doc.model_endpoints, &OneKey).is_err());
        }
        let twice = doc(&format!("models=[{model}]")).unwrap().model_endpoints;
        let twice = [twice.clone(), twice].concat();
        assert!(ModelEndpoints::build(&twice, &OneKey).is_err());
    }

    #[test]
    fn a_key_pasted_in_place_of_its_name_is_refused_without_showing_it() {
        let error = endpoints("maritaca", URL, "k-1234-pasted").unwrap_err();
        assert!(!format!("{error:?}").contains("1234"), "{error}");
    }
}
