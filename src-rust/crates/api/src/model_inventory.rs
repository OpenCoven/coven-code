//! Resolve account-visible selectors against public metadata for CLI and TUI use.
use std::collections::HashSet;
use std::sync::Arc;
use std::time::Duration;

use claurst_core::config::Config;
use claurst_core::{ModelId, ProviderId};
use serde::Serialize;

use crate::{LlmProvider, ModelEntry, ModelInfo, ModelRegistry};

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize)]
#[serde(rename_all = "lowercase")]
pub enum Availability {
    Account,
    Unverified,
}

impl std::fmt::Display for Availability {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str(match self {
            Self::Account => "account",
            Self::Unverified => "unverified",
        })
    }
}

#[derive(Clone, Serialize)]
pub struct InventoryEntry {
    #[serde(flatten)]
    pub model: ModelEntry,
    pub availability: Availability,
}

impl ModelRegistry {
    pub fn inventory(
        &self,
        provider: &str,
        live: Option<Vec<ModelInfo>>,
        config: &Config,
    ) -> Vec<InventoryEntry> {
        if !config.allows_provider_model(provider, None) {
            return Vec::new();
        }
        let provider = ProviderId::canonical(provider);
        let experimental = std::env::var("COVEN_CODE_ENABLE_EXPERIMENTAL_MODELS")
            .is_ok_and(|v| v == "1" || v.eq_ignore_ascii_case("true"));
        let availability = if live.is_some() {
            Availability::Account
        } else {
            Availability::Unverified
        };
        let models = match live {
            Some(models) => models,
            None => {
                let mut fallback: Vec<_> = self
                    .list_by_provider(provider)
                    .into_iter()
                    .map(|entry| entry.info.clone())
                    .collect();
                if provider == "codex" && fallback.is_empty() {
                    fallback.extend(claurst_core::codex_oauth::CODEX_MODELS.iter().map(
                        |&(id, name)| ModelInfo {
                            id: ModelId::new(id),
                            provider_id: ProviderId::new(provider),
                            name: name.to_owned(),
                            provider_status: None,
                            context_window: 0,
                            max_output_tokens: 0,
                        },
                    ));
                }
                fallback
            }
        };
        let mut seen = HashSet::new();
        let mut entries = Vec::new();
        for info in models {
            let id: &str = &info.id;
            if info.provider_id != provider
                || id.is_empty()
                || id.chars().any(|c| c.is_control() || c.is_whitespace())
                || !config.allows_provider_model(provider, Some(id))
                || !seen.insert(info.id.clone())
            {
                continue;
            }
            if let Some(model) = self.merge_listed_model(info, experimental) {
                entries.push(InventoryEntry {
                    model,
                    availability,
                });
            }
        }
        if availability == Availability::Unverified {
            entries.sort_by(|a, b| {
                b.model
                    .release_date
                    .cmp(&a.model.release_date)
                    .then_with(|| (*a.model.info.id).cmp(&b.model.info.id))
            });
        }
        entries
    }

    fn merge_listed_model(&self, info: ModelInfo, experimental: bool) -> Option<ModelEntry> {
        let mut model = match self.get(&info.provider_id, &info.id) {
            Some(public) => {
                let mut merged = public.clone();
                if let Some(status) = info.provider_status {
                    merged.status = status;
                    merged.info.provider_status = Some(status);
                }
                merged.info.name = info.name;
                if info.context_window != 0 {
                    merged.info.context_window = info.context_window;
                }
                if info.max_output_tokens != 0 {
                    merged.info.max_output_tokens = info.max_output_tokens;
                }
                merged
            }
            None => ModelEntry::from_discovery(info),
        };
        if !experimental && !model.status.is_listed_by_default() {
            return None;
        }
        model.info.name.retain(|c| !c.is_control());
        Some(model)
    }
}

/// Query a fresh transport for the current account. An empty successful response
/// is authoritative. Errors and traffic opt-outs yield an unverified fallback.
pub async fn discover(
    config: &Config,
    provider: &str,
    familiar: Option<&str>,
) -> anyhow::Result<Option<Vec<ModelInfo>>> {
    use claurst_core::accounts::FamiliarAccount;
    use claurst_core::traffic_opt_out::{traffic_opted_out, DISABLE_MODELS_FETCH_ENV};
    let provider = ProviderId::canonical(provider);
    if !matches!(provider, "anthropic" | "codex" | "antigravity")
        || traffic_opted_out(DISABLE_MODELS_FETCH_ENV)
        || !config.allows_provider_model(provider, None)
    {
        return Ok(None);
    }
    if provider == ProviderId::ANTIGRAVITY && config.hosted_review_enabled() {
        anyhow::bail!("Antigravity CLI is unavailable in hosted review mode");
    }
    let lookup = async {
        let binding = familiar.map(FamiliarAccount::load).transpose()?.flatten();
        let transport: Arc<dyn LlmProvider> = if let Some(account) = binding {
            if account.provider != provider {
                return Ok(Some(Vec::new()));
            }
            crate::registry::provider_for_familiar_account(&account, true)
                .await
                .ok_or_else(|| anyhow::anyhow!("The selected familiar account is unavailable"))?
        } else if provider == "anthropic" {
            crate::registry::anthropic_provider_for_config(config, true)
                .await
                .ok_or_else(|| anyhow::anyhow!("Claude account is unavailable"))?
        } else {
            crate::registry::provider_from_config(config, provider).ok_or_else(|| {
                anyhow::anyhow!("Sign in to {provider} to verify account availability")
            })?
        };
        Ok(Some(transport.list_models().await?))
    };
    tokio::time::timeout(Duration::from_secs(20), lookup)
        .await
        .map_err(|_| anyhow::anyhow!("{provider} account model discovery timed out"))?
}

#[cfg(test)]
mod tests {
    use super::*;

    fn advertised(provider: &str, id: &str) -> ModelInfo {
        ModelInfo {
            id: id.into(),
            provider_id: provider.into(),
            name: format!("Model {id}"),
            provider_status: None,
            context_window: 0,
            max_output_tokens: 0,
        }
    }

    #[test]
    fn authenticated_lifecycle_precedes_public_status_when_listing_models() {
        use crate::ModelStatus::{Active, Alpha, Deprecated};
        let mut registry = ModelRegistry::new();
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("public.json");
        std::fs::write(&path, r#"{"anthropic":{"id":"anthropic","name":"Claude","models":{"was-active":{"id":"was-active","name":"Old name","status":"active"},"was-preview":{"id":"was-preview","name":"Old name","status":"alpha"}}}}"#).unwrap();
        registry.load_cache(&path);

        for (id, reported, effective, listed) in [
            ("unknown", Some(Deprecated), Deprecated, false),
            ("was-active", Some(Deprecated), Deprecated, false),
            ("was-preview", Some(Active), Active, true),
            ("was-preview", None, Alpha, false),
            ("unknown", None, Active, true),
        ] {
            let mut info = advertised("anthropic", id);
            info.provider_status = reported;
            assert_eq!(
                registry.merge_listed_model(info.clone(), false).is_some(),
                listed,
                "{id} {reported:?}"
            );
            let result = registry.merge_listed_model(info, true).unwrap();
            assert_eq!(result.status, effective);
            assert_eq!(result.info.provider_status, reported);
            assert_eq!(
                serde_json::to_value(&result).unwrap()["status"],
                serde_json::to_value(effective).unwrap()
            );
        }
        assert_eq!(
            registry.get("anthropic", "was-preview").unwrap().status,
            Alpha
        );
    }

    #[test]
    fn accounts_replace_public_inventory_without_affecting_other_accounts_or_transports() {
        let registry = ModelRegistry::new();
        let mut config = Config::default();
        assert!(registry
            .inventory("anthropic", Some(Vec::new()), &config)
            .is_empty());
        let models = vec![
            advertised("antigravity", "shared-model"),
            advertised("anthropic", "shared-model"),
            advertised("anthropic", "retired"),
            advertised("anthropic", "shared-model"),
        ];
        let policy = claurst_core::config::ProviderConfig {
            models_whitelist: vec!["shared-model".into(), "retired".into()],
            models_blacklist: vec!["retired".into()],
            ..Default::default()
        };
        config.provider_configs.insert("anthropic".into(), policy);
        let first = registry.inventory("anthropic", Some(models), &config);
        config.provider_configs.clear();
        assert_eq!(first.len(), 1);
        assert_eq!(first[0].availability, Availability::Account);
        assert_eq!(first[0].model.info.provider_id, "anthropic");
        assert_eq!(first[0].model.info.id, "shared-model");
        assert_eq!(first[0].model.info.context_window, 0);
        assert_eq!(first[0].model.cost_input, None);
        let second = registry.inventory(
            "anthropic",
            Some(vec![advertised("anthropic", "new-id")]),
            &config,
        );
        assert_eq!(second.len(), 1);
        assert_eq!(second[0].model.info.id, "new-id");
        let google = registry.inventory(
            "agy",
            Some(vec![advertised("antigravity", "shared-model")]),
            &config,
        );
        assert_eq!(google.len(), 1);
        assert_eq!(google[0].model.info.provider_id, "antigravity");
        assert!(registry.get("anthropic", "new-id").is_none());
        assert!(registry
            .inventory("codex", None, &config)
            .iter()
            .any(|r| r.availability == Availability::Unverified));
    }
}
