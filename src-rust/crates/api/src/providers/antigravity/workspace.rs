//! Headless agy loads repository and personal hooks, MCP processes and plugins
//! independently of its tool permission prompt. Give it an empty workspace;
//! the CLI still uses its own account in the user's home directory.

use super::{error, ProviderError};
use serde::de::IgnoredAny;
use std::{
    collections::HashMap,
    fs,
    io::{ErrorKind, Read},
    path::Path,
};

pub(super) fn empty_workspace() -> Result<tempfile::TempDir, ProviderError> {
    let temp = tempfile::Builder::new()
        .prefix("coven-agy-")
        .tempdir()
        .map_err(|e| error(format!("Creating agy workspace: {e}")))?;
    // A TMPDIR inside a checkout would bring its ancestor customizations
    // back into scope. Test the resolved path, including symlinked parents.
    let real = temp
        .path()
        .canonicalize()
        .map_err(|e| error(format!("Resolving agy workspace: {e}")))?;
    for dir in real.ancestors() {
        if dir
            .join(".git")
            .try_exists()
            .map_err(|e| error(format!("Checking agy workspace: {e}")))?
        {
            return Err(error(
                "Antigravity CLI needs a temporary directory outside a Git checkout",
            ));
        }
    }
    Ok(temp)
}

pub(super) fn check_global_customizations(home: &Path) -> Result<(), ProviderError> {
    let config = home.join(".gemini").join("config");
    for name in [
        "hooks.json",
        "mcp_config.json",
        "plugins.json",
        "sidecars.json",
        "plugins",
        "sidecars",
    ] {
        let path = config.join(name);
        let metadata = match fs::metadata(&path) {
            Ok(metadata) => metadata,
            Err(e) if e.kind() == ErrorKind::NotFound => continue,
            Err(e) => return Err(error(format!("Inspecting agy {name}: {e}"))),
        };
        let empty = if metadata.is_dir() {
            fs::read_dir(&path)
                .map_err(|e| error(format!("Inspecting agy {name}: {e}")))?
                .next()
                .is_none()
        } else if metadata.is_file() && metadata.len() <= 65536 {
            let mut data = Vec::new();
            fs::File::open(&path)
                .and_then(|file| file.take(65537).read_to_end(&mut data))
                .map_err(|e| error(format!("Inspecting agy {name}: {e}")))?;
            data.iter().all(u8::is_ascii_whitespace)
                || serde_json::from_slice::<HashMap<String, IgnoredAny>>(&data)
                    .is_ok_and(|m| m.is_empty())
                || (name == "mcp_config.json"
                    && serde_json::from_slice::<EmptyMcp>(&data)
                        .is_ok_and(|m| m.servers.is_empty()))
        } else {
            false
        };
        if !empty {
            return Err(error(format!("Antigravity CLI can start programs from {} independently of tool approvals. Select an agy profile without executable customizations for text turns.", path.display())));
        }
    }
    Ok(())
}

#[derive(serde::Deserialize)]
#[serde(deny_unknown_fields)]
struct EmptyMcp {
    #[serde(rename = "mcpServers")]
    servers: HashMap<String, IgnoredAny>,
}
