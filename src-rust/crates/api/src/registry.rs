// registry.rs — Registry of the available LLM providers.
//
// Coven Code supports Claude, Codex, and Google Antigravity CLI. It holds an
// `Arc<dyn LlmProvider>` for each and exposes lookup, health-check, and
// default-provider helpers.

use std::collections::HashMap;
use std::sync::Arc;

use claurst_core::ProviderId;

use crate::client::ClientConfig;
use crate::provider::LlmProvider;
use crate::provider_types::ProviderStatus;
use crate::providers::{AnthropicProvider, AntigravityProvider, ClaudeCliProvider, CodexProvider};

/// Resolve the configured API base override for a provider, if any.
pub fn resolve_provider_api_base(
    config: &claurst_core::config::Config,
    provider_id: &str,
) -> Option<String> {
    config.resolve_provider_api_base(provider_id)
}

/// Registry of all available LLM providers.
/// Holds `Arc<dyn LlmProvider>` for each registered provider.
pub struct ProviderRegistry {
    providers: HashMap<ProviderId, Arc<dyn LlmProvider>>,
    default_provider_id: ProviderId,
}

/// Build a provider from a stored/explicit API key. Only Anthropic and Codex
/// are supported; everything else returns `None`.
fn provider_from_key(provider_id: &str, key: String) -> Option<Arc<dyn LlmProvider>> {
    match provider_id {
        "anthropic" => match AnthropicProvider::from_config(ClientConfig {
            api_key: key,
            ..Default::default()
        }) {
            Ok(p) => Some(Arc::new(p) as Arc<dyn LlmProvider>),
            Err(e) => {
                tracing::warn!(provider = "anthropic", error = %e, "could not build provider");
                None
            }
        },
        // The Codex provider is OAuth-based; the `key` field is not used.
        // Load from the stored token file instead.
        "codex" | "openai-codex" => {
            CodexProvider::from_stored().map(|p| Arc::new(p) as Arc<dyn LlmProvider>)
        }
        _ => None,
    }
}

pub fn provider_from_config(
    config: &claurst_core::config::Config,
    provider_id: &str,
) -> Option<Arc<dyn LlmProvider>> {
    let provider_id = canonical_provider_id(provider_id);
    if provider_disabled(config, provider_id) {
        return None;
    }

    match provider_id {
        ProviderId::ANTIGRAVITY => Some(Arc::new(AntigravityProvider::new())),
        // Anthropic is registered via `with_anthropic`, not here.
        "anthropic" => None,
        "codex" | "openai-codex" => {
            CodexProvider::from_stored().map(|provider| Arc::new(provider) as Arc<dyn LlmProvider>)
        }
        _ => None,
    }
}

fn provider_disabled(config: &claurst_core::config::Config, provider_id: &str) -> bool {
    config
        .provider_configs
        .iter()
        .any(|(configured_id, settings)| {
            canonical_provider_id(configured_id) == provider_id && !settings.enabled
        })
}

/// Map alias provider ids to their canonical registered form.
///
/// The device-auth flow and older persisted configs refer to the Codex
/// provider as "openai-codex"; the provider registry, model catalog, and
/// query runtime all register it as "codex". Registry lookups are exact-match
/// on the provider's self-reported id, so callers must canonicalize first.
pub fn canonical_provider_id(id: &str) -> &str {
    ProviderId::canonical(id)
}

/// Resolve only the named profile. Never substitute the global active credential.
pub async fn provider_for_familiar_account(
    account: &claurst_core::accounts::FamiliarAccount,
    allow_delegated_tools: bool,
) -> Option<Arc<dyn LlmProvider>> {
    if !account.eligible().await {
        return None;
    }
    match account.provider.as_str() {
        "codex" => {
            CodexProvider::from_profile(&account.id).map(|p| Arc::new(p) as Arc<dyn LlmProvider>)
        }
        "anthropic" => {
            if claurst_core::accounts::AccountRegistry::load()
                .get("anthropic", &account.id)
                .is_some_and(|p| p.claude_cli)
            {
                if !allow_delegated_tools {
                    return None;
                }
                let mut provider = ClaudeCliProvider::new();
                provider.config_dir =
                    Some(claurst_core::accounts::claude_cli::config_dir(&account.id));
                return Some(Arc::new(provider));
            }
            let mut tokens =
                claurst_core::oauth::OAuthTokens::load_for_profile(&account.id).await?;
            if !tokens.bearer_auth_is_usable() {
                return None;
            }
            if tokens.uses_bearer_auth() && tokens.is_expired() {
                tokens = tokens.refresh_for_profile(Some(&account.id)).await.ok()?;
            }
            let client = ClientConfig {
                api_key: tokens.effective_credential()?.to_owned(),
                use_bearer_auth: tokens.uses_bearer_auth(),
                ..Default::default()
            };
            AnthropicProvider::from_config(client)
                .ok()
                .map(|p| Arc::new(p) as Arc<dyn LlmProvider>)
        }
        _ => None,
    }
}

/// Resolve the Claude transport for a turn or listing using the same auth order.
pub async fn anthropic_provider_for_config(
    config: &claurst_core::config::Config,
    allow_delegated_tools: bool,
) -> Option<Arc<dyn LlmProvider>> {
    if let Some((api_key, use_bearer_auth)) =
        config.resolve_anthropic_auth_async().await.or_else(|| {
            claurst_core::AuthStore::load()
                .api_key_for("anthropic")
                .filter(|key| !key.is_empty())
                .map(|key| (key, false))
        })
    {
        let client = ClientConfig {
            api_key,
            use_bearer_auth,
            api_base: config.resolve_anthropic_api_base(),
            ..Default::default()
        };
        return AnthropicProvider::from_config(client)
            .ok()
            .map(|p| Arc::new(p) as Arc<dyn LlmProvider>);
    }
    allow_delegated_tools
        .then(|| Arc::new(ClaudeCliProvider::for_active_profile()) as Arc<dyn LlmProvider>)
}

pub fn runtime_provider_for(provider_id: &str) -> Option<Arc<dyn LlmProvider>> {
    runtime_provider_for_with_delegation(provider_id, true)
}

/// Scoped callers can require providers whose tools remain in this runtime.
pub fn runtime_provider_for_with_delegation(
    provider_id: &str,
    allow_delegated_tools: bool,
) -> Option<Arc<dyn LlmProvider>> {
    match canonical_provider_id(provider_id) {
        ProviderId::ANTIGRAVITY => {
            return allow_delegated_tools
                .then(|| Arc::new(AntigravityProvider::new()) as Arc<dyn LlmProvider>)
        }
        "codex" => {
            return CodexProvider::from_stored().map(|p| Arc::new(p) as Arc<dyn LlmProvider>);
        }
        _ => {}
    }

    let auth_store = claurst_core::AuthStore::load();
    match auth_store.api_key_for(provider_id) {
        Some(key) if !key.is_empty() => provider_from_key(provider_id, key),
        // Claude without an API key runs through the local `claude` CLI —
        // never through an imported OAuth token, which gets rate limited.
        _ if provider_id == "anthropic" && allow_delegated_tools => {
            Some(Arc::new(ClaudeCliProvider::for_active_profile()) as Arc<dyn LlmProvider>)
        }
        _ => None,
    }
}

impl ProviderRegistry {
    /// Create an empty registry with Anthropic as the default provider ID.
    pub fn new() -> Self {
        Self {
            providers: HashMap::new(),
            default_provider_id: ProviderId::new(ProviderId::ANTHROPIC),
        }
    }

    /// Register a provider. Returns `&mut self` for builder chaining.
    pub fn register(&mut self, provider: Arc<dyn LlmProvider>) -> &mut Self {
        let id = ProviderId::new(canonical_provider_id(provider.id()));
        self.providers.insert(id, provider);
        self
    }

    /// Set the default provider by ID.
    ///
    /// # Panics
    /// Panics if no provider with that ID has been registered.
    pub fn set_default(&mut self, id: ProviderId) -> &mut Self {
        let id = if canonical_provider_id(&id) == &*id {
            id
        } else {
            canonical_provider_id(&id).into()
        };
        assert!(
            self.providers.contains_key(&id),
            "set_default: provider '{}' is not registered",
            id,
        );
        self.default_provider_id = id;
        self
    }

    /// Get a provider by ID.
    pub fn get(&self, id: &ProviderId) -> Option<&Arc<dyn LlmProvider>> {
        self.providers.get(canonical_provider_id(id))
    }

    /// Get the default provider.
    pub fn default_provider(&self) -> Option<&Arc<dyn LlmProvider>> {
        self.providers.get(&self.default_provider_id)
    }

    /// Get the default provider ID.
    pub fn default_provider_id(&self) -> &ProviderId {
        &self.default_provider_id
    }

    /// List all registered provider IDs.
    pub fn provider_ids(&self) -> Vec<&ProviderId> {
        self.providers.keys().collect()
    }

    /// Check health of all providers sequentially.
    /// Returns `(provider_id, status)` pairs.
    pub async fn check_all_health(&self) -> Vec<(ProviderId, ProviderStatus)> {
        let mut results = Vec::new();
        for (id, provider) in &self.providers {
            let status = provider
                .health_check()
                .await
                .unwrap_or(ProviderStatus::Unavailable {
                    reason: "health check failed".to_string(),
                });
            results.push((id.clone(), status));
        }
        results
    }

    /// Convenience: build a registry with just Anthropic registered as the
    /// default provider.  Takes the same [`ClientConfig`] that
    /// [`AnthropicClient`] takes.
    ///
    /// If the Anthropic HTTP client cannot be built (rare TLS init failure),
    /// the registry is returned empty and a warning is logged. Callers
    /// downstream already handle "no providers registered".
    ///
    /// [`AnthropicClient`]: crate::client::AnthropicClient
    pub fn with_anthropic(config: ClientConfig) -> Self {
        let mut registry = Self::new();
        match AnthropicProvider::from_config(config) {
            Ok(p) => {
                registry.register(Arc::new(p));
            }
            Err(e) => {
                tracing::warn!(error = %e, "could not register Anthropic provider in registry");
            }
        }
        registry
    }

    pub fn from_config(
        config: &claurst_core::config::Config,
        anthropic_config: ClientConfig,
    ) -> Self {
        let mut registry = Self::from_environment_with_auth_store(anthropic_config);
        let active_provider = config.selected_provider_id();

        let mut configured_provider_ids: Vec<String> =
            config.provider_configs.keys().cloned().collect();
        if configured_provider_ids
            .iter()
            .all(|id| id != active_provider)
        {
            configured_provider_ids.push(active_provider.to_string());
        }

        for provider_id in configured_provider_ids {
            if let Some(provider) = provider_from_config(config, &provider_id) {
                registry.register(provider);
            }
        }

        if provider_disabled(config, ProviderId::ANTIGRAVITY) {
            registry
                .providers
                .remove(&ProviderId::new(ProviderId::ANTIGRAVITY));
        }
        let default_provider_id = ProviderId::new(canonical_provider_id(active_provider));
        if registry.get(&default_provider_id).is_some() {
            registry.set_default(default_provider_id);
        }

        registry
    }

    /// Register [`CodexProvider`] if stored Codex OAuth tokens are available in
    /// `~/.coven-code/codex_tokens.json`.  Returns `&mut self` for builder chaining.
    pub fn with_codex_if_configured(&mut self) -> &mut Self {
        if let Some(p) = CodexProvider::from_stored() {
            self.register(Arc::new(p));
        }
        self
    }

    /// Register Anthropic by default, Codex when authenticated, and Antigravity
    /// when its executable is installed.
    ///
    /// This is the recommended constructor for production use.
    pub fn from_environment(anthropic_config: ClientConfig) -> Self {
        let mut registry = Self::with_anthropic(anthropic_config);
        registry.with_codex_if_configured();
        if AntigravityProvider::is_installed() {
            registry.register(Arc::new(AntigravityProvider::new()));
        }
        registry
    }

    /// Build a registry that checks **both** environment variables and the
    /// persistent [`AuthStore`] (`~/.coven-code/auth.json`) for credentials.
    ///
    /// This ensures that credentials stored via `/connect` or `coven-code auth`
    /// are picked up at startup, not just env vars.
    ///
    /// [`AuthStore`]: claurst_core::AuthStore
    pub fn from_environment_with_auth_store(anthropic_config: ClientConfig) -> Self {
        let mut registry = Self::from_environment(anthropic_config);

        let auth_store = claurst_core::AuthStore::load();

        for provider_id in auth_store.credentials.keys() {
            let pid = claurst_core::ProviderId::new(provider_id.as_str());
            if registry.get(&pid).is_some() {
                continue;
            }
            if let Some(key) = auth_store.api_key_for(provider_id) {
                if key.is_empty() {
                    continue;
                }
                if let Some(p) = provider_from_key(provider_id, key) {
                    registry.register(p);
                }
            }
        }

        registry
    }
}

impl Default for ProviderRegistry {
    fn default() -> Self {
        Self::new()
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn canonical_provider_id_maps_codex_alias() {
        assert_eq!(canonical_provider_id("openai-codex"), "codex");
        assert_eq!(canonical_provider_id("codex"), "codex");
        assert_eq!(canonical_provider_id("anthropic"), "anthropic");
        assert_eq!(canonical_provider_id("agy"), "antigravity");
    }

    #[test]
    fn antigravity_delegation_and_disabled_configuration_apply_to_both_spellings() {
        for spelling in ["agy", "antigravity"] {
            assert!(runtime_provider_for_with_delegation(spelling, false).is_none());
            assert_eq!(
                runtime_provider_for_with_delegation(spelling, true)
                    .unwrap()
                    .id(),
                &ProviderId::new(ProviderId::ANTIGRAVITY)
            );
            let mut config = claurst_core::config::Config::default();
            config.provider_configs.insert(
                spelling.into(),
                serde_json::from_str(r#"{"enabled":false}"#).unwrap(),
            );
            assert!(provider_from_config(&config, "antigravity").is_none());
            assert!(provider_from_config(&config, "agy").is_none());
        }
    }
}
