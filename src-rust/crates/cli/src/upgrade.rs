// upgrade.rs — `coven-code upgrade` subcommand.
//
// Downloads the latest release from GitHub, extracts it, and atomically
// replaces the running binary.  Mirrors the logic in install.sh / install.ps1
// so that an `upgrade` from inside Coven Code feels identical to a fresh install.
//
// Extraction shells out to `tar` (Linux/macOS) or PowerShell `Expand-Archive`
// (Windows) — both are present on every modern system and saves us pulling
// `flate2`/`tar`/`zip` into the cli crate just for one command.

use anyhow::{anyhow, bail, Context, Result};
use reqwest::header::LOCATION;
use reqwest::redirect::Policy;
use sha2::{Digest, Sha256};
use std::io::{BufRead, BufReader};
use std::path::{Path, PathBuf};
use std::time::Duration;

const REPO: &str = "OpenCoven/coven-code";
const APP: &str = "coven-code";

pub async fn run_upgrade(args: &[String]) -> Result<()> {
    // -------- arg parsing --------
    let mut requested_version: Option<String> = None;
    let mut force = false;
    let mut iter = args.iter();
    while let Some(arg) = iter.next() {
        match arg.as_str() {
            "-h" | "--help" => {
                print_help();
                return Ok(());
            }
            "-v" | "--version" => {
                requested_version = iter.next().cloned();
                if requested_version.is_none() {
                    bail!("--version requires an argument");
                }
            }
            "--force" | "-f" => force = true,
            unknown => bail!("Unknown option: {}", unknown),
        }
    }

    let current_version = env!("CARGO_PKG_VERSION").to_string();
    println!("Current version: {}", current_version);

    // -------- detect target --------
    let target = detect_target()?;
    println!("Detected target: {}", target);

    // -------- resolve target version --------
    let target_version = if let Some(v) = requested_version {
        v.trim_start_matches('v').to_string()
    } else {
        fetch_latest_version().await?
    };
    if target_version.is_empty()
        || !target_version.as_bytes()[0].is_ascii_digit()
        || !target_version
            .bytes()
            .all(|byte| byte.is_ascii_alphanumeric() || b".-+".contains(&byte))
    {
        bail!("Invalid release version: {target_version}");
    }
    println!("Target version:  {}", target_version);

    if target_version == current_version && !force {
        println!("\nAlready running v{} — nothing to do.", current_version);
        println!("Use --force to reinstall the same version, or --version <v> to install a specific one.");
        return Ok(());
    }

    // -------- locate current exe --------
    let exe_path =
        std::env::current_exe().context("could not determine current executable path")?;
    let exe_path = std::fs::canonicalize(&exe_path).unwrap_or(exe_path);
    println!("Installed at:    {}", exe_path.display());

    // -------- download --------
    let (archive_name, is_zip) = archive_name_for_target(&target);
    let release = format!("https://github.com/{REPO}/releases/download/v{target_version}");
    let tmp_dir = tempfile::Builder::new()
        .prefix("coven-code-upgrade-")
        .tempdir()?;
    let archive_path = tmp_dir.path().join(&archive_name);
    let manifest_path = tmp_dir.path().join("SHA256SUMS");

    println!("Downloading {release}/{archive_name}");
    download_to_file(&format!("{release}/{archive_name}"), &archive_path).await?;
    download_to_file(&format!("{release}/SHA256SUMS"), &manifest_path).await?;
    let manifest = std::fs::read_to_string(manifest_path)?;
    verify_archive_checksum(&archive_path, &archive_name, &manifest)?;

    // -------- extract --------
    let extract_dir = tmp_dir.path().join("extracted");
    std::fs::create_dir_all(&extract_dir)?;
    println!("Extracting…");
    extract_archive(&archive_path, &extract_dir, is_zip)?;

    // -------- locate the new binary --------
    let bin_name = if cfg!(target_os = "windows") {
        "coven-code.exe"
    } else {
        "coven-code"
    };
    let new_binary = extract_dir.join(bin_name);
    if !new_binary.exists() {
        // Some archives may extract into a subdirectory — search shallowly.
        let mut candidates: Vec<PathBuf> = Vec::new();
        for entry in walkdir_shallow(&extract_dir, 3) {
            if entry.file_name().and_then(|n| n.to_str()) == Some(bin_name) {
                candidates.push(entry);
            }
        }
        if candidates.is_empty() {
            bail!(
                "Archive did not contain expected binary '{}'.\nExtracted to: {}",
                bin_name,
                extract_dir.display()
            );
        }
        std::fs::copy(&candidates[0], &new_binary)?;
    }

    // -------- swap --------
    println!("Replacing running binary…");
    swap_binary(&exe_path, &new_binary)?;

    // -------- macOS quarantine strip --------
    #[cfg(target_os = "macos")]
    {
        let _ = std::process::Command::new("xattr")
            .args(["-dr", "com.apple.quarantine"])
            .arg(&exe_path)
            .status();
    }

    println!("\nUpgraded to v{}.", target_version);
    println!("Run `coven-code --version` in a new shell to verify.");
    Ok(())
}

fn print_help() {
    println!(
        "Usage: coven-code upgrade [options]\n\n\
         Options:\n\
           -v, --version <v>   Install a specific version (default: latest)\n\
           -f, --force         Reinstall even if already up to date\n\
           -h, --help          Show this help\n\n\
         Downloads the latest coven-code release from GitHub and replaces this\n\
         binary in place. Settings in ~/.coven-code are preserved."
    );
}

// ---------------------------------------------------------------------------
// Target detection
// ---------------------------------------------------------------------------

fn detect_target() -> Result<String> {
    let os = if cfg!(target_os = "linux") {
        "linux"
    } else if cfg!(target_os = "macos") {
        "macos"
    } else if cfg!(target_os = "windows") {
        "windows"
    } else {
        bail!("Unsupported OS for upgrade");
    };

    let arch = if cfg!(target_arch = "x86_64") {
        "x86_64"
    } else if cfg!(target_arch = "aarch64") {
        "aarch64"
    } else {
        bail!("Unsupported architecture for upgrade");
    };

    Ok(format!("{}-{}", os, arch))
}

fn archive_name_for_target(target: &str) -> (String, bool) {
    if target.starts_with("windows") {
        (format!("{}-{}.zip", APP, target), true)
    } else {
        (format!("{}-{}.tar.gz", APP, target), false)
    }
}

// ---------------------------------------------------------------------------
// GitHub API: latest version
// ---------------------------------------------------------------------------

async fn fetch_latest_version() -> Result<String> {
    let url = format!("https://api.github.com/repos/{}/releases/latest", REPO);
    let client = reqwest::Client::builder()
        .timeout(Duration::from_secs(10))
        .user_agent(format!("coven-code-upgrade/{}", env!("CARGO_PKG_VERSION")))
        .build()?;
    let mut req = client.get(&url);
    if let Some(token) = github_token() {
        req = req.bearer_auth(token);
    }
    let resp = match req.send().await {
        Ok(resp) => resp,
        Err(err) => {
            return fetch_latest_version_from_redirect()
                .await
                .with_context(|| format!("GitHub API request failed for {url}: {err}"));
        }
    };
    if !resp.status().is_success() {
        let status = resp.status();
        return fetch_latest_version_from_redirect()
            .await
            .with_context(|| format!("GitHub API returned {status} for {url}"));
    }
    let json: serde_json::Value = resp.json().await?;
    let tag = json
        .get("tag_name")
        .and_then(|v| v.as_str())
        .ok_or_else(|| anyhow!("no tag_name in GitHub API response"))?;
    Ok(tag.trim_start_matches('v').to_string())
}

async fn fetch_latest_version_from_redirect() -> Result<String> {
    let url = format!("https://github.com/{}/releases/latest", REPO);
    let client = reqwest::Client::builder()
        .timeout(Duration::from_secs(10))
        .user_agent(format!("coven-code-upgrade/{}", env!("CARGO_PKG_VERSION")))
        .redirect(Policy::none())
        .build()?;
    let resp = client.get(&url).send().await?;
    let location = resp
        .headers()
        .get(LOCATION)
        .and_then(|value| value.to_str().ok())
        .ok_or_else(|| {
            anyhow!("GitHub latest release redirect did not include a Location header")
        })?;
    release_version_from_location(location)
        .ok_or_else(|| anyhow!("could not parse release version from redirect: {location}"))
}

fn release_version_from_location(location: &str) -> Option<String> {
    let without_fragment = location.split('#').next().unwrap_or(location);
    let path = without_fragment
        .split('?')
        .next()
        .unwrap_or(without_fragment);
    let tag = path.split("/releases/tag/").nth(1)?.split('/').next()?;
    let version = tag.trim_start_matches('v').trim();
    if version.is_empty() {
        None
    } else {
        Some(version.to_string())
    }
}

fn github_token() -> Option<String> {
    std::env::var("GITHUB_TOKEN")
        .or_else(|_| std::env::var("GH_TOKEN"))
        .ok()
        .map(|token| token.trim().to_string())
        .filter(|token| !token.is_empty())
}

// ---------------------------------------------------------------------------
// Download
// ---------------------------------------------------------------------------

async fn download_to_file(url: &str, dest: &Path) -> Result<()> {
    let client = reqwest::Client::builder()
        .timeout(Duration::from_secs(120))
        .user_agent(format!("coven-code-upgrade/{}", env!("CARGO_PKG_VERSION")))
        .build()?;
    let resp = client.get(url).send().await?;
    if !resp.status().is_success() {
        bail!(
            "Download failed: HTTP {} for {}\n\
             Check that this version exists in the releases page.",
            resp.status(),
            url
        );
    }
    let bytes = resp.bytes().await?;
    std::fs::write(dest, &bytes)?;
    Ok(())
}

// ---------------------------------------------------------------------------
// Extraction (shells out — tar is on every modern system, including Windows 10+)
// ---------------------------------------------------------------------------

fn extract_archive(archive: &Path, dest: &Path, is_zip: bool) -> Result<()> {
    if is_zip {
        // Windows: prefer PowerShell Expand-Archive; fall back to tar -xf.
        let ps_status = std::process::Command::new("powershell")
            .args([
                "-NoProfile",
                "-NonInteractive",
                "-Command",
                "Expand-Archive -LiteralPath $env:COVEN_UPGRADE_ARCHIVE -DestinationPath $env:COVEN_UPGRADE_DEST -Force",
            ])
            .env("COVEN_UPGRADE_ARCHIVE", archive)
            .env("COVEN_UPGRADE_DEST", dest)
            .status();
        if let Ok(s) = ps_status {
            if s.success() {
                return Ok(());
            }
        }
        // tar -xf works on Windows 10+ via bsdtar.
        let status = std::process::Command::new("tar")
            .args([
                "-xf",
                &archive.to_string_lossy(),
                "-C",
                &dest.to_string_lossy(),
            ])
            .status()
            .context("failed to spawn tar")?;
        if !status.success() {
            bail!("tar -xf returned non-zero exit status: {}", status);
        }
        Ok(())
    } else {
        let status = std::process::Command::new("tar")
            .args([
                "-xzf",
                &archive.to_string_lossy(),
                "-C",
                &dest.to_string_lossy(),
            ])
            .status()
            .context("failed to spawn tar")?;
        if !status.success() {
            bail!("tar -xzf returned non-zero exit status: {}", status);
        }
        Ok(())
    }
}

// Shallow walker (avoids pulling walkdir crate just for this).
fn walkdir_shallow(root: &Path, max_depth: usize) -> Vec<PathBuf> {
    fn rec(dir: &Path, depth_left: usize, out: &mut Vec<PathBuf>) {
        if depth_left == 0 {
            return;
        }
        let read = match std::fs::read_dir(dir) {
            Ok(r) => r,
            Err(_) => return,
        };
        for entry in read.flatten() {
            let path = entry.path();
            if path.is_dir() {
                rec(&path, depth_left - 1, out);
            } else {
                out.push(path);
            }
        }
    }
    let mut out = Vec::new();
    rec(root, max_depth, &mut out);
    out
}

// ---------------------------------------------------------------------------
// Atomic binary swap
// ---------------------------------------------------------------------------

fn swap_binary(current: &Path, new: &Path) -> Result<()> {
    #[cfg(target_os = "windows")]
    {
        // Windows holds an exclusive lock on the running .exe — we can rename
        // it but not unlink it, so move-aside, then move-in-place.
        let mut sidelined = current.to_path_buf();
        sidelined.set_extension("exe.old");
        let _ = std::fs::remove_file(&sidelined);
        std::fs::rename(current, &sidelined).with_context(|| {
            format!("failed to sideline current exe to {}", sidelined.display())
        })?;
        if let Err(e) = std::fs::copy(new, current) {
            // Try to roll back the rename so the user isn't left without coven-code.
            let _ = std::fs::rename(&sidelined, current);
            bail!("failed to install new binary: {}", e);
        }
        // Best-effort cleanup of the old exe (Windows may keep it locked
        // until the running process exits — that's fine).
        let _ = std::fs::remove_file(&sidelined);
        Ok(())
    }

    #[cfg(not(target_os = "windows"))]
    {
        use std::os::unix::fs::PermissionsExt;

        // Never overwrite the target in place: `fs::copy` truncates and
        // rewrites the existing inode, and macOS caches code-signature
        // validation per inode — the kernel then kills the upgraded binary
        // with SIGKILL (Code Signature Invalid) on every launch. Instead,
        // stage the new binary next to the target (same filesystem, so
        // rename is atomic) and rename it over the directory entry, which
        // installs a fresh inode and works while the old binary is running.
        let dir = current
            .parent()
            .context("installed binary has no parent directory")?;
        let mut staged = tempfile::NamedTempFile::new_in(dir)
            .with_context(|| format!("failed to stage update in {}", dir.display()))?;
        std::io::copy(&mut std::fs::File::open(new)?, staged.as_file_mut())?;
        staged
            .as_file()
            .set_permissions(std::fs::Permissions::from_mode(0o755))?;
        staged.as_file().sync_all()?;
        staged
            .persist(current)
            .with_context(|| format!("failed to install new binary at {}", current.display()))?;
        Ok(())
    }
}

fn verify_archive_checksum(path: &Path, name: &str, manifest: &str) -> Result<()> {
    let mut entries = manifest.lines().filter_map(|line| {
        let (digest, file) = line.trim().split_once(char::is_whitespace)?;
        (file.trim().trim_start_matches('*') == name).then_some(digest)
    });
    let expected = entries.next().context("Release checksum is missing")?;
    if entries.next().is_some() {
        bail!("Release manifest contains duplicate checksums for {name}");
    }
    let mut archive = BufReader::new(std::fs::File::open(path)?);
    let mut sha = Sha256::new();
    loop {
        let chunk = match archive.fill_buf() {
            Err(error) if error.kind() == std::io::ErrorKind::Interrupted => continue,
            result => result?,
        };
        if chunk.is_empty() {
            break;
        }
        sha.update(chunk);
        let len = chunk.len();
        archive.consume(len);
    }
    let actual = hex::encode(sha.finalize());
    if !actual.eq_ignore_ascii_case(expected) {
        bail!("Release checksum mismatch for {name}");
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::{release_version_from_location, verify_archive_checksum};

    #[test]
    fn checksums_match_the_named_archive_and_reject_wrong_or_duplicate_entries() {
        let tmp = tempfile::NamedTempFile::new().unwrap();
        std::fs::write(tmp.path(), b"abc").unwrap();
        let entry =
            "ba7816bf8f01cfea414140de5dae2223b00361a396177a9cb410ff61f20015ad  archive.tar.gz";
        assert!(verify_archive_checksum(tmp.path(), "archive.tar.gz", entry).is_ok());
        assert!(verify_archive_checksum(tmp.path(), "other.tar.gz", entry).is_err());
        assert!(verify_archive_checksum(
            tmp.path(),
            "archive.tar.gz",
            &format!("{entry}\n{entry}")
        )
        .is_err());
        std::fs::write(tmp.path(), b"corrupted").unwrap();
        assert!(verify_archive_checksum(tmp.path(), "archive.tar.gz", entry).is_err());
    }

    #[test]
    fn parses_latest_release_redirect_locations() {
        assert_eq!(
            release_version_from_location(
                "https://github.com/OpenCoven/coven-code/releases/tag/v0.2.0"
            )
            .as_deref(),
            Some("0.2.0")
        );
        assert_eq!(
            release_version_from_location("/OpenCoven/coven-code/releases/tag/v1.2.3").as_deref(),
            Some("1.2.3")
        );
        assert_eq!(
            release_version_from_location(
                "https://github.com/OpenCoven/coven-code/releases/tag/v0.2.0?expanded=true"
            )
            .as_deref(),
            Some("0.2.0")
        );
        assert_eq!(
            release_version_from_location("https://github.com/OpenCoven/coven-code/releases"),
            None
        );
    }
}
