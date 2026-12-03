use super::*;
use claurst_core::provider_id::ModelId;
use std::collections::HashSet;

const MAX_CATALOG_BYTES: u64 = 1024 * 1024;

impl AntigravityProvider {
    pub(super) async fn discover_models(&self) -> Result<Vec<ModelInfo>, ProviderError> {
        let workspace = super::workspace::empty_workspace()?;
        let mut child = self
            .command()?
            .arg("models")
            .current_dir(workspace.path())
            .stdin(Stdio::null())
            .stdout(Stdio::piped())
            .stderr(Stdio::piped())
            .spawn()
            .map_err(|e| error(format!("Starting agy models: {e}")))?;
        let mut diagnostics = StderrDrain::new(child.stderr.take());
        let mut output = Vec::new();
        child
            .stdout
            .take()
            .ok_or_else(|| error("agy models stdout unavailable"))?
            .take(MAX_CATALOG_BYTES + 1)
            .read_to_end(&mut output)
            .await
            .map_err(|e| error(format!("Reading agy models: {e}")))?;
        if output.len() as u64 > MAX_CATALOG_BYTES {
            return Err(error("agy models output exceeded the size limit"));
        }
        let status = child
            .wait()
            .await
            .map_err(|e| error(format!("Waiting for agy models: {e}")))?;
        if !status.success() {
            return Err(cli_failure(
                &format!("agy models exited {status}: {}", diagnostics.finish().await),
                None,
            ));
        }
        let text =
            std::str::from_utf8(&output).map_err(|_| error("agy models returned invalid UTF-8"))?;
        parse_models(text)
    }
}

fn parse_models(text: &str) -> Result<Vec<ModelInfo>, ProviderError> {
    let mut models = Vec::new();
    let mut seen = HashSet::new();
    for row in text.lines().map(str::trim).filter(|line| !line.is_empty()) {
        let (slug, label) = row
            .split_once('\t')
            .or_else(|| row.split_once("  "))
            .ok_or_else(|| error("Unrecognized agy models output"))?;
        let label = label.trim();
        if slug.starts_with('-')
            || !slug
                .bytes()
                .all(|c| c.is_ascii_alphanumeric() || b"-._:/".contains(&c))
            || label.is_empty()
            || label.chars().any(char::is_control)
        {
            return Err(error("Unrecognized agy models row"));
        }
        if seen.insert(slug) {
            models.push(ModelInfo {
                id: ModelId::new(slug),
                provider_id: ProviderId::ANTIGRAVITY.into(),
                name: label.to_owned(),
                // agy models publishes names only.
                provider_status: None,
                context_window: 0,
                max_output_tokens: 0,
            });
        }
    }
    Ok(models)
}
