use std::collections::HashSet;
use std::fs;
use std::os::unix::fs::PermissionsExt;
use std::path::PathBuf;
use std::process::{Command, Stdio};
use std::sync::atomic::AtomicBool;
use std::sync::Arc;
use std::thread;
use std::time::{Duration, Instant};
use serde::{Deserialize, Serialize};
use crate::db;
use crate::models::{AppReleaseSource, AppSource, AvailableUpdate, ReleaseProvider};
use crate::runner::{self, ProgressSnapshot};

#[derive(Debug, Deserialize)]
struct GitHubRelease {
    tag_name: String,
    prerelease: bool,
    draft: bool,
    body: Option<String>,
    assets: Vec<GitHubAsset>,
}

#[derive(Debug, Deserialize, Clone)]
pub struct GitHubAsset {
    pub name: String,
    pub size: u64,
    pub browser_download_url: String,
}

#[derive(Debug, Deserialize)]
struct GitLabRelease {
    tag_name: String,
    description: Option<String>,
    assets: Option<GitLabAssets>,
}

#[derive(Debug, Deserialize)]
struct GitLabAssets {
    links: Option<Vec<GitLabLink>>,
}

#[derive(Debug, Deserialize)]
struct GitLabLink {
    name: String,
    url: String,
    direct_asset_url: Option<String>,
}

struct NormalizedRelease {
    tag_name: String,
    body: Option<String>,
    assets: Vec<GitHubAsset>,
}

pub fn parse_repo_string(input: &str) -> Option<(ReleaseProvider, String, String)> {
    let raw = input.trim();
    if raw.is_empty() || !raw.contains('/') {
        return None;
    }

    if !raw.starts_with("http://") && !raw.starts_with("https://") {
        let parts: Vec<&str> = raw.split('/').collect();
        if parts.len() == 2 && !parts[0].is_empty() && !parts[1].is_empty() {
            let repo = parts[1].trim_end_matches(".git");
            return Some((ReleaseProvider::GitHub, parts[0].to_string(), repo.to_string()));
        }
    }

    let clean_url = raw.trim_start_matches("https://").trim_start_matches("http://");
    let parts: Vec<&str> = clean_url.split('/').collect();
    if parts.len() < 3 {
        return None;
    }

    let host = parts[0].to_lowercase();
    let owner = parts[1].to_string();
    let repo = parts[2].trim_end_matches(".git").to_string();
    if owner.is_empty() || repo.is_empty() {
        return None;
    }

    if host.contains("github.com") {
        Some((ReleaseProvider::GitHub, owner, repo))
    } else if host.contains("gitlab.com") {
        Some((ReleaseProvider::GitLab, owner, repo))
    } else {
        None
    }
}

fn fetch_latest_release(
    provider: &ReleaseProvider,
    owner: &str,
    repo: &str,
    cancel: Option<&Arc<AtomicBool>>,
) -> Result<NormalizedRelease, String> {
    match provider {
        ReleaseProvider::GitHub => {
            let api_url = format!("https://api.github.com/repos/{owner}/{repo}/releases/latest");
            let mut cmd = Command::new("curl");
            cmd.args([
                "-sL",
                "--max-time",
                "12",
                "-H",
                "User-Agent: InstallXS-AppManager",
                "-H",
                "Accept: application/vnd.github.v3+json",
                &api_url,
            ]);
            let output = runner::run_output(&mut cmd, cancel, Duration::from_secs(15))?;
            if !output.status.success() {
                return Err("curl failed while contacting GitHub API".to_string());
            }
            let release: GitHubRelease = serde_json::from_slice(&output.stdout)
                .map_err(|e| format!("Failed to parse GitHub release response: {e}"))?;
            if release.draft || release.prerelease {
                return Err("Latest release is a draft or pre-release".to_string());
            }
            Ok(NormalizedRelease {
                tag_name: release.tag_name,
                body: release.body,
                assets: release.assets,
            })
        }
        ReleaseProvider::GitLab => {
            let api_url = format!("https://gitlab.com/api/v4/projects/{owner}%2F{repo}/releases?per_page=1");
            let mut cmd = Command::new("curl");
            cmd.args(["-sL", "--max-time", "12", "-H", "User-Agent: InstallXS-AppManager", &api_url]);
            let output = runner::run_output(&mut cmd, cancel, Duration::from_secs(15))?;
            if !output.status.success() {
                return Err("curl failed while contacting GitLab API".to_string());
            }
            let releases: Vec<GitLabRelease> = serde_json::from_slice(&output.stdout)
                .map_err(|e| format!("Failed to parse GitLab release response: {e}"))?;
            let first = releases.into_iter().next().ok_or("No releases found on GitLab")?;
            let assets = first
                .assets
                .and_then(|a| a.links)
                .unwrap_or_default()
                .into_iter()
                .map(|l| GitHubAsset {
                    name: l.name,
                    size: 0,
                    browser_download_url: l.direct_asset_url.unwrap_or(l.url),
                })
                .collect();
            Ok(NormalizedRelease {
                tag_name: first.tag_name,
                body: first.description,
                assets,
            })
        }
        ReleaseProvider::DirectUrl => Err("Direct URL releases are not yet supported".to_string()),
    }
}

pub fn pick_best_asset<'a>(
    assets: &'a [GitHubAsset],
    preferred_keyword: Option<&str>,
    preferred_format: Option<&str>,
) -> Option<&'a GitHubAsset> {
    let candidates: Vec<&'a GitHubAsset> = assets
        .iter()
        .filter(|a| {
            let n = a.name.to_lowercase();
            let is_meta = n.ends_with(".zsync")
                || n.ends_with(".asc")
                || n.ends_with(".sha256")
                || n.ends_with(".sha512")
                || n.ends_with(".sig")
                || n.ends_with(".md5")
                || n.ends_with(".txt");
            let is_foreign = n.contains("arm64")
                || n.contains("aarch64")
                || n.contains("armv7")
                || n.contains("i386")
                || n.contains("i686")
                || n.contains("win32")
                || n.contains("win64")
                || n.ends_with(".exe")
                || n.ends_with(".dmg")
                || n.ends_with(".pkg")
                || n.ends_with(".rpm");
            !is_meta && !is_foreign
        })
        .collect();

    if candidates.is_empty() {
        return None;
    }

    if let Some(kw) = preferred_keyword {
        let kw_lower = kw.to_lowercase();
        if let Some(found) = candidates.iter().find(|a| a.name.to_lowercase().contains(&kw_lower)) {
            return Some(found);
        }
    }

    if let Some(fmt) = preferred_format {
        let fmt_lower = fmt.to_lowercase();
        if let Some(found) = candidates.iter().find(|a| a.name.to_lowercase().ends_with(&fmt_lower)) {
            return Some(found);
        }
    }

    if let Some(found) = candidates.iter().find(|a| {
        let n = a.name.to_lowercase();
        n.ends_with(".appimage") && (n.contains("x86_64") || n.contains("amd64") || n.contains("x64"))
    }) {
        return Some(found);
    }

    if let Some(found) = candidates.iter().find(|a| a.name.to_lowercase().ends_with(".appimage")) {
        return Some(found);
    }

    if let Some(found) = candidates.iter().find(|a| {
        let n = a.name.to_lowercase();
        (n.ends_with(".tar.xz") || n.ends_with(".tar.gz")) && (n.contains("x86_64") || n.contains("linux"))
    }) {
        return Some(found);
    }

    candidates.into_iter().next()
}

pub fn pick_checksum_asset<'a>(
    assets: &'a [GitHubAsset],
    asset_name: &str,
) -> Option<&'a GitHubAsset> {
    let target = asset_name.to_lowercase();
    if let Some(exact) = assets.iter().find(|a| {
        let n = a.name.to_lowercase();
        n == format!("{target}.sha256")
            || n == format!("{target}.sha256sum")
            || n == format!("{target}.sha256.txt")
    }) {
        return Some(exact);
    }

    assets.iter().find(|a| {
        let n = a.name.to_lowercase();
        n.contains("sha256sums") || n == "checksums.txt" || n.ends_with(".sha256")
    })
}

pub fn parse_sha256_for_asset(manifest: &str, filename: &str) -> Option<String> {
    let target_name = filename.to_lowercase();
    let mut hex_hits: Vec<String> = Vec::new();

    for line in manifest.lines() {
        let trimmed = line.trim();
        if trimmed.is_empty() || trimmed.starts_with('#') {
            continue;
        }
        let tokens: Vec<&str> = trimmed.split_whitespace().collect();
        let Some(first) = tokens.first() else {
            continue;
        };
        if first.len() == 64 && first.chars().all(|c| c.is_ascii_hexdigit()) {
            let digest = first.to_lowercase();
            let rest = trimmed[first.len()..].trim().trim_start_matches('*').to_lowercase();
            if !rest.is_empty() && (rest == target_name || rest.ends_with(&format!("/{target_name}"))) {
                return Some(digest);
            }
            hex_hits.push(digest);
        }
    }

    if hex_hits.len() == 1 {
        hex_hits.into_iter().next()
    } else {
        None
    }
}

pub fn clean_version_tag(tag: &str) -> String {
    let t = tag.trim();
    if t.starts_with('v') || t.starts_with('V') {
        t[1..].to_string()
    } else {
        t.to_string()
    }
}

fn split_version(v: &str) -> (Vec<u32>, Option<String>) {
    let cleaned = clean_version_tag(v);
    let (core, pre) = match cleaned.split_once(['-', '+']) {
        Some((c, rest)) => {
            let lower = rest.to_lowercase();
            let is_pre = ["alpha", "beta", "rc", "pre", "dev"]
                .iter()
                .any(|k| lower.contains(k));
            (c, if is_pre { Some(lower) } else { None })
        }
        None => (cleaned.as_str(), None),
    };
    let nums = core
        .split('.')
        .filter_map(|part| {
            let digits: String = part.chars().take_while(|c| c.is_ascii_digit()).collect();
            digits.parse::<u32>().ok()
        })
        .collect();
    (nums, pre)
}

pub fn is_newer_version(current: &str, candidate: &str) -> bool {
    let (c_parts, c_pre) = split_version(current);
    let (cand_parts, cand_pre) = split_version(candidate);

    if c_parts.is_empty() && cand_parts.is_empty() {
        return clean_version_tag(current) != clean_version_tag(candidate);
    }

    let len = c_parts.len().max(cand_parts.len());
    for i in 0..len {
        let c_num = *c_parts.get(i).unwrap_or(&0);
        let cand_num = *cand_parts.get(i).unwrap_or(&0);
        if cand_num > c_num {
            return true;
        }
        if cand_num < c_num {
            return false;
        }
    }

    // Equal numbers: stable (None) beats pre-release (Some); never treat arbitrary build tags as newer.
    match (c_pre, cand_pre) {
        (Some(_), None) => true,
        (Some(a), Some(b)) => b > a,
        _ => false,
    }
}

pub fn check_single_release_source_cancellable(
    source: &AppReleaseSource,
    cancel: Option<&Arc<AtomicBool>>,
) -> Result<Option<AvailableUpdate>, String> {
    let (provider, owner, repo) = parse_repo_string(&source.repo_or_url)
        .ok_or_else(|| format!("Invalid repository source string: {}", source.repo_or_url))?;

    let release = fetch_latest_release(&provider, &owner, &repo, cancel)?;
    let new_ver = clean_version_tag(&release.tag_name);
    let cur_ver = source.current_version.as_deref().unwrap_or("0.0.0");

    if !is_newer_version(cur_ver, &new_ver) {
        return Ok(None);
    }

    let asset = pick_best_asset(&release.assets, source.asset_keyword.as_deref(), None)
        .ok_or_else(|| "No compatible Linux x86_64 release asset found".to_string())?;
    let checksum_url = pick_checksum_asset(&release.assets, &asset.name)
        .map(|a| a.browser_download_url.clone());

    Ok(Some(AvailableUpdate {
        package_name: source.app_name.clone(),
        current_version: cur_ver.to_string(),
        new_version: new_ver,
        source: AppSource::AppImage,
        repository: Some(format!("{}: {}/{}", provider.label(), owner, repo)),
        download_size: if asset.size > 0 { Some(asset.size) } else { None },
        download_url: Some(asset.browser_download_url.clone()),
        target_app_id: Some(source.app_id.clone()),
        release_notes: release.body,
        checksum_url,
    }))
}

pub fn check_all_release_sources(cancel: Option<&Arc<AtomicBool>>) -> Vec<AvailableUpdate> {
    let sources = db::load_update_sources();
    if sources.is_empty() {
        return Vec::new();
    }

    thread::scope(|s| {
        let handles: Vec<_> = sources
            .into_iter()
            .map(|src| {
                s.spawn(move || match check_single_release_source_cancellable(&src, cancel) {
                    Ok(upd) => upd,
                    Err(e) => {
                        log::warn!("Failed to check release updates for {}: {}", src.app_name, e);
                        None
                    }
                })
            })
            .collect();
        handles.into_iter().filter_map(|h| h.join().ok().flatten()).collect()
    })
}

pub fn execute_release_update_with_progress(
    update: &AvailableUpdate,
    cancel: Option<&Arc<AtomicBool>>,
    mut on_progress: impl FnMut(ProgressSnapshot),
) -> Result<String, String> {
    let url = update.download_url.as_ref().ok_or("No download URL provided for release update")?;
    let bin_dir = db::bin_dir();
    db::ensure_directories().map_err(|e| e.to_string())?;

    let filename = url.rsplit('/').next().filter(|s| !s.is_empty()).unwrap_or("update.AppImage");
    let temp_download = bin_dir.join(format!("{}.download.part", filename));
    let _ = fs::remove_file(&temp_download);

    on_progress(ProgressSnapshot {
        label: format!("Downloading {} {}", update.package_name, update.new_version),
        detail: filename.to_string(),
        fraction: Some(0.0),
    });

    let mut cmd = Command::new("curl");
    cmd.args([
        "-L",
        "--fail",
        "--max-time",
        "600",
        "-H",
        "User-Agent: InstallXS-AppManager",
        "-o",
        &temp_download.to_string_lossy(),
        url,
    ])
    .stdin(Stdio::null())
    .stdout(Stdio::null())
    .stderr(Stdio::null());

    let mut child = cmd.spawn().map_err(|e| format!("Failed to start curl: {e}"))?;
    let expected = update.download_size.unwrap_or(0);
    let start = Instant::now();

    let status = loop {
        if runner::is_cancelled(cancel) {
            let _ = child.kill();
            let _ = child.wait();
            let _ = fs::remove_file(&temp_download);
            return Err("Download cancelled".to_string());
        }
        if start.elapsed() >= Duration::from_secs(600) {
            let _ = child.kill();
            let _ = child.wait();
            let _ = fs::remove_file(&temp_download);
            return Err("Download timed out".to_string());
        }
        if let Ok(meta) = fs::metadata(&temp_download) {
            let bytes = meta.len();
            let frac = if expected > 0 {
                Some((bytes as f32 / expected as f32).clamp(0.0, 0.99))
            } else {
                None
            };
            let detail = if expected > 0 {
                format!(
                    "{:.1} / {:.1} MB",
                    bytes as f64 / (1024.0 * 1024.0),
                    expected as f64 / (1024.0 * 1024.0)
                )
            } else {
                format!("{:.1} MB downloaded", bytes as f64 / (1024.0 * 1024.0))
            };
            on_progress(ProgressSnapshot {
                label: format!("Downloading {} {}", update.package_name, update.new_version),
                detail,
                fraction: frac,
            });
        }
        match child.try_wait() {
            Ok(Some(status)) => break status,
            Ok(None) => thread::sleep(Duration::from_millis(100)),
            Err(e) => {
                let _ = child.kill();
                let _ = fs::remove_file(&temp_download);
                return Err(format!("Download wait failed: {e}"));
            }
        }
    };

    if !status.success() || !temp_download.exists() {
        let _ = fs::remove_file(&temp_download);
        return Err(format!("Download failed for '{}'", update.package_name));
    }

    let meta = fs::metadata(&temp_download).map_err(|e| e.to_string())?;
    if meta.len() < 64 * 1024 {
        let _ = fs::remove_file(&temp_download);
        return Err("Downloaded file is unexpectedly small; aborting update".to_string());
    }

    if let Some(ref cs_url) = update.checksum_url {
        on_progress(ProgressSnapshot {
            label: format!("Verifying {} {}", update.package_name, update.new_version),
            detail: "Checking SHA256 release signature...".to_string(),
            fraction: Some(0.99),
        });
        let mut cs_cmd = Command::new("curl");
        cs_cmd.args([
            "-fsSL",
            "--max-time",
            "20",
            "-H",
            "User-Agent: InstallXS-AppManager",
            cs_url,
        ]);
        if let Ok(cs_out) = runner::run_output(&mut cs_cmd, cancel, Duration::from_secs(20)) {
            if cs_out.status.success() {
                let manifest = String::from_utf8_lossy(&cs_out.stdout);
                if let Some(expected_sha) = parse_sha256_for_asset(&manifest, filename) {
                    let mut sha_cmd = Command::new("sha256sum");
                    sha_cmd.arg(&temp_download);
                    let sha_out = runner::run_output(&mut sha_cmd, cancel, Duration::from_secs(60))
                        .map_err(|e| {
                            let _ = fs::remove_file(&temp_download);
                            format!("SHA256 verification failed: {e}")
                        })?;
                    let actual_sha = String::from_utf8_lossy(&sha_out.stdout)
                        .split_whitespace()
                        .next()
                        .unwrap_or("")
                        .to_lowercase();
                    if actual_sha != expected_sha {
                        let _ = fs::remove_file(&temp_download);
                        return Err(format!(
                            "SHA256 mismatch for {filename}: expected {expected_sha}, got {actual_sha}"
                        ));
                    }
                }
            }
        }
    }

    on_progress(ProgressSnapshot {
        label: format!("Installing {} {}", update.package_name, update.new_version),
        detail: "Updating binary, launcher, and permissions...".to_string(),
        fraction: Some(1.0),
    });

    let app_slug = update.package_name.trim().to_lowercase().replace(' ', "-");
    let main_symlink = bin_dir.join(&app_slug);
    let previous_target = fs::read_link(&main_symlink).ok().map(|p| {
        if p.is_absolute() { p } else { bin_dir.join(p) }
    });

    let final_dest = bin_dir.join(filename);
    fs::rename(&temp_download, &final_dest).map_err(|e| format!("Failed to stage binary: {e}"))?;

    let mut perms = fs::metadata(&final_dest).map_err(|e| e.to_string())?.permissions();
    perms.set_mode(0o755);
    fs::set_permissions(&final_dest, perms).map_err(|e| e.to_string())?;

    let _ = fs::remove_file(&main_symlink);
    #[cfg(unix)]
    {
        let _ = std::os::unix::fs::symlink(&final_dest, &main_symlink);
    }

    // Track exact binary paths associated with this app before deleting old versions.
    let mut old_exec_paths: HashSet<PathBuf> = HashSet::new();
    if let Some(prev) = previous_target {
        if prev != final_dest {
            old_exec_paths.insert(prev);
        }
    }

    let target_stem = update
        .target_app_id
        .as_deref()
        .and_then(|id| id.split(':').nth(1))
        .unwrap_or(&app_slug)
        .to_lowercase();

    let desktop_dir = db::user_applications_dir();
    if let Ok(entries) = fs::read_dir(&desktop_dir) {
        let final_str = final_dest.to_string_lossy();
        for entry in entries.flatten() {
            let path = entry.path();
            if path.extension().and_then(|e| e.to_str()) != Some("desktop") {
                continue;
            }
            let stem = path.file_stem().and_then(|s| s.to_str()).unwrap_or("").to_lowercase();
            let Ok(content) = fs::read_to_string(&path) else {
                continue;
            };
            let references_old = old_exec_paths
                .iter()
                .any(|old| content.contains(&*old.to_string_lossy()))
                || content.contains(&*main_symlink.to_string_lossy());
            let matches_app = stem == target_stem || stem == app_slug || references_old;
            if !matches_app {
                continue;
            }

            let mut updated_lines = Vec::new();
            let mut saw_version = false;
            for line in content.lines() {
                if let Some(exec_val) = line.strip_prefix("Exec=") {
                    let bin_token = exec_val.trim().trim_start_matches('"').split(['"', ' ']).next().unwrap_or("");
                    let p = PathBuf::from(bin_token);
                    if p != final_dest && p.starts_with(&bin_dir) {
                        old_exec_paths.insert(p);
                    }
                    updated_lines.push(format!("Exec=\"{}\" %U", final_str));
                } else if line.starts_with("TryExec=") {
                    updated_lines.push(format!("TryExec={}", final_str));
                } else if line.starts_with("X-AppImage-Version=") {
                    saw_version = true;
                    updated_lines.push(format!("X-AppImage-Version={}", update.new_version));
                } else {
                    updated_lines.push(line.to_string());
                }
            }
            if !saw_version {
                updated_lines.push(format!("X-AppImage-Version={}", update.new_version));
            }
            let _ = fs::write(&path, updated_lines.join("\n") + "\n");
        }
    }

    let mut db_cmd = Command::new("update-desktop-database");
    db_cmd.arg(&desktop_dir);
    let _ = runner::run_output(&mut db_cmd, None, Duration::from_secs(10));

    // Preserve 1-generation rollback copy before cleaning older replaced binaries.
    let mut preserved_rollback = false;
    let mut old_paths: Vec<PathBuf> = old_exec_paths.into_iter().collect();
    old_paths.sort();
    for old_path in old_paths {
        if old_path != final_dest
            && old_path != main_symlink
            && old_path.is_file()
            && old_path.starts_with(&bin_dir)
        {
            if !preserved_rollback {
                if let Some(old_fname) = old_path.file_name() {
                    let rb_dir = db::rollback_dir().join(&app_slug);
                    let _ = fs::remove_dir_all(&rb_dir);
                    if fs::create_dir_all(&rb_dir).is_ok() {
                        let rb_bin = rb_dir.join(old_fname);
                        if fs::rename(&old_path, &rb_bin).is_ok() {
                            let rec = RollbackRecord {
                                app_id: update
                                    .target_app_id
                                    .clone()
                                    .unwrap_or_else(|| format!("local:{target_stem}")),
                                app_name: update.package_name.clone(),
                                previous_version: update.current_version.clone(),
                                previous_binary: rb_bin,
                                current_version: update.new_version.clone(),
                                current_binary: final_dest.clone(),
                            };
                            if let Ok(json) = serde_json::to_string_pretty(&rec) {
                                let _ = fs::write(rb_dir.join("rollback.json"), json);
                            }
                            preserved_rollback = true;
                            continue;
                        }
                    }
                }
            }
            let _ = fs::remove_file(old_path);
        }
    }

    if let Some(mut src) = db::get_update_source(update.target_app_id.as_deref().unwrap_or(""), &update.package_name) {
        src.current_version = Some(update.new_version.clone());
        let _ = db::set_update_source(src);
    }

    Ok(format!(
        "Updated '{}' to version {} (settings & profiles preserved)",
        update.package_name, update.new_version
    ))
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct RollbackRecord {
    pub app_id: String,
    pub app_name: String,
    pub previous_version: String,
    pub previous_binary: PathBuf,
    pub current_version: String,
    pub current_binary: PathBuf,
}

fn app_slug_for(name: &str) -> String {
    name.trim().to_lowercase().replace(' ', "-")
}

pub fn get_rollback_info(app_id: &str, app_name: &str) -> Option<RollbackRecord> {
    let rb_dir = db::rollback_dir().join(app_slug_for(app_name));
    let meta = rb_dir.join("rollback.json");
    let raw = fs::read_to_string(&meta).ok()?;
    let rec: RollbackRecord = serde_json::from_str(&raw).ok()?;
    if (rec.app_id == app_id || rec.app_name.eq_ignore_ascii_case(app_name))
        && rec.previous_binary.is_file()
    {
        Some(rec)
    } else {
        None
    }
}

pub fn rollback_appimage_update(app_id: &str, app_name: &str) -> Result<String, String> {
    let rec = get_rollback_info(app_id, app_name)
        .ok_or_else(|| "No rollback backup found for this app".to_string())?;
    let bin_dir = db::bin_dir();
    db::ensure_directories().map_err(|e| e.to_string())?;

    let old_name = rec
        .previous_binary
        .file_name()
        .ok_or_else(|| "Invalid rollback binary filename".to_string())?;
    let restored_bin = bin_dir.join(old_name);
    fs::rename(&rec.previous_binary, &restored_bin)
        .map_err(|e| format!("Failed restoring previous binary: {e}"))?;

    let mut perms = fs::metadata(&restored_bin).map_err(|e| e.to_string())?.permissions();
    perms.set_mode(0o755);
    fs::set_permissions(&restored_bin, perms).map_err(|e| e.to_string())?;

    let app_slug = app_slug_for(app_name);
    let main_symlink = bin_dir.join(&app_slug);
    let _ = fs::remove_file(&main_symlink);
    #[cfg(unix)]
    let _ = std::os::unix::fs::symlink(&restored_bin, &main_symlink);

    let desktop_dir = db::user_applications_dir();
    let restored_str = restored_bin.to_string_lossy();
    let current_str = rec.current_binary.to_string_lossy();
    if let Ok(entries) = fs::read_dir(&desktop_dir) {
        for entry in entries.flatten() {
            let path = entry.path();
            if path.extension().and_then(|e| e.to_str()) != Some("desktop") {
                continue;
            }
            let Ok(content) = fs::read_to_string(&path) else {
                continue;
            };
            if !content.contains(&*current_str) && !content.contains(&*main_symlink.to_string_lossy()) {
                continue;
            }
            let mut out = Vec::new();
            for line in content.lines() {
                if line.starts_with("Exec=") {
                    out.push(format!("Exec=\"{restored_str}\" %U"));
                } else if line.starts_with("TryExec=") {
                    out.push(format!("TryExec={restored_str}"));
                } else if line.starts_with("X-AppImage-Version=") {
                    out.push(format!("X-AppImage-Version={}", rec.previous_version));
                } else {
                    out.push(line.to_string());
                }
            }
            let _ = fs::write(&path, out.join("\n") + "\n");
        }
    }

    if rec.current_binary != restored_bin && rec.current_binary.starts_with(&bin_dir) {
        let _ = fs::remove_file(&rec.current_binary);
    }
    let _ = fs::remove_dir_all(db::rollback_dir().join(&app_slug));

    if let Some(mut src) = db::get_update_source(app_id, app_name) {
        src.current_version = Some(rec.previous_version.clone());
        let _ = db::set_update_source(src);
    }

    let mut db_cmd = Command::new("update-desktop-database");
    db_cmd.arg(&desktop_dir);
    let _ = runner::run_output(&mut db_cmd, None, Duration::from_secs(10));

    Ok(format!("Rolled back {} to {}", rec.app_name, rec.previous_version))
}

pub fn install_from_repo_url(
    repo_input: &str,
    cancel: Option<&Arc<AtomicBool>>,
    mut on_progress: impl FnMut(ProgressSnapshot),
) -> Result<crate::models::InstalledApp, String> {
    let (provider, owner, repo) = parse_repo_string(repo_input)
        .ok_or_else(|| format!("Invalid GitHub/GitLab repository: {repo_input}"))?;

    on_progress(ProgressSnapshot {
        label: format!("Fetching {owner}/{repo}"),
        detail: format!("Querying {} latest release...", provider.label()),
        fraction: None,
    });

    let release = fetch_latest_release(&provider, &owner, &repo, cancel)?;
    let asset = pick_best_asset(&release.assets, None, None)
        .ok_or_else(|| "No compatible Linux package asset found in latest release".to_string())?;
    let cs_asset = pick_checksum_asset(&release.assets, &asset.name);
    let version = clean_version_tag(&release.tag_name);

    db::ensure_directories().map_err(|e| e.to_string())?;
    let staging_dir = db::data_dir().join("downloads");
    fs::create_dir_all(&staging_dir).map_err(|e| e.to_string())?;
    let temp_file = staging_dir.join(&asset.name);
    let _ = fs::remove_file(&temp_file);

    let mut cmd = Command::new("curl");
    cmd.args([
        "-L",
        "--fail",
        "--max-time",
        "600",
        "-H",
        "User-Agent: InstallXS-AppManager",
        "-o",
        &temp_file.to_string_lossy(),
        &asset.browser_download_url,
    ])
    .stdin(Stdio::null())
    .stdout(Stdio::null())
    .stderr(Stdio::null());

    let mut child = cmd.spawn().map_err(|e| format!("Failed starting curl: {e}"))?;
    let expected = asset.size;
    let start = Instant::now();
    let status = loop {
        if runner::is_cancelled(cancel) {
            let _ = child.kill();
            let _ = child.wait();
            let _ = fs::remove_file(&temp_file);
            return Err("Download cancelled".to_string());
        }
        if start.elapsed() >= Duration::from_secs(600) {
            let _ = child.kill();
            let _ = child.wait();
            let _ = fs::remove_file(&temp_file);
            return Err("Download timed out".to_string());
        }
        if let Ok(meta) = fs::metadata(&temp_file) {
            let bytes = meta.len();
            let frac = if expected > 0 {
                Some((bytes as f32 / expected as f32).clamp(0.0, 0.99))
            } else {
                None
            };
            on_progress(ProgressSnapshot {
                label: format!("Downloading {}", asset.name),
                detail: if expected > 0 {
                    format!(
                        "{:.1} / {:.1} MB",
                        bytes as f64 / (1024.0 * 1024.0),
                        expected as f64 / (1024.0 * 1024.0)
                    )
                } else {
                    format!("{:.1} MB downloaded", bytes as f64 / (1024.0 * 1024.0))
                },
                fraction: frac,
            });
        }
        match child.try_wait() {
            Ok(Some(st)) => break st,
            Ok(None) => thread::sleep(Duration::from_millis(100)),
            Err(e) => {
                let _ = child.kill();
                let _ = fs::remove_file(&temp_file);
                return Err(format!("Download wait error: {e}"));
            }
        }
    };

    if !status.success() || !temp_file.exists() {
        let _ = fs::remove_file(&temp_file);
        return Err(format!("Failed downloading {}", asset.name));
    }

    if let Some(cs) = cs_asset {
        on_progress(ProgressSnapshot {
            label: format!("Verifying {}", asset.name),
            detail: "Checking SHA256 release signature...".to_string(),
            fraction: Some(0.99),
        });
        let mut cs_cmd = Command::new("curl");
        cs_cmd.args(["-fsSL", "--max-time", "20", "-H", "User-Agent: InstallXS-AppManager", &cs.browser_download_url]);
        if let Ok(cs_out) = runner::run_output(&mut cs_cmd, cancel, Duration::from_secs(20)) {
            if cs_out.status.success() {
                if let Some(expected_sha) = parse_sha256_for_asset(&String::from_utf8_lossy(&cs_out.stdout), &asset.name) {
                    let mut sha_cmd = Command::new("sha256sum");
                    sha_cmd.arg(&temp_file);
                    let sha_out = runner::run_output(&mut sha_cmd, cancel, Duration::from_secs(60))?;
                    let actual_sha = String::from_utf8_lossy(&sha_out.stdout)
                        .split_whitespace()
                        .next()
                        .unwrap_or("")
                        .to_lowercase();
                    if actual_sha != expected_sha {
                        let _ = fs::remove_file(&temp_file);
                        return Err(format!("SHA256 mismatch: expected {expected_sha}, got {actual_sha}"));
                    }
                }
            }
        }
    }

    let cand = crate::installer::detect_candidate(&temp_file).map_err(|e| {
        let _ = fs::remove_file(&temp_file);
        e
    })?;
    let mut app = crate::installer::install_candidate_with_progress(&cand, cancel, |step| {
        on_progress(ProgressSnapshot {
            label: format!("Installing {}", cand.suggested_name),
            detail: step.to_string(),
            fraction: Some(1.0),
        });
    });
    let _ = fs::remove_file(&temp_file);

    if let Ok(ref mut installed) = app {
        if installed.version.is_none() && !version.is_empty() {
            installed.version = Some(version.clone());
        }
        let repo_norm = match provider {
            ReleaseProvider::GitHub => format!("{owner}/{repo}"),
            ReleaseProvider::GitLab => format!("https://gitlab.com/{owner}/{repo}"),
            ReleaseProvider::DirectUrl => repo_input.to_string(),
        };
        let _ = db::set_update_source(AppReleaseSource {
            app_id: installed.id.clone(),
            app_name: installed.name.clone(),
            provider,
            repo_or_url: repo_norm,
            asset_keyword: None,
            current_version: Some(version),
        });
    }

    app
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn parses_github_and_gitlab_sources() {
        assert_eq!(
            parse_repo_string("imputnet/helium-linux"),
            Some((ReleaseProvider::GitHub, "imputnet".into(), "helium-linux".into()))
        );
        assert_eq!(
            parse_repo_string("https://github.com/imputnet/helium-linux/releases/tag/0.22.2.1"),
            Some((ReleaseProvider::GitHub, "imputnet".into(), "helium-linux".into()))
        );
        assert_eq!(
            parse_repo_string("https://gitlab.com/foo/bar.git"),
            Some((ReleaseProvider::GitLab, "foo".into(), "bar".into()))
        );
        assert_eq!(parse_repo_string("justoneword"), None);
    }

    #[test]
    fn compares_versions_without_suffix_loops() {
        assert!(is_newer_version("0.17.2.1", "0.22.2.1"));
        assert!(is_newer_version("0.22.2", "0.22.2.1"));
        assert!(!is_newer_version("0.22.2.1", "0.22.2.1"));
        assert!(!is_newer_version("0.22.2.1", "0.22.2.1-x86_64"));
        assert!(is_newer_version("1.0.0-rc1", "1.0.0"));
        assert!(!is_newer_version("1.0.0", "1.0.0-rc1"));
    }

    #[test]
    fn picks_x86_64_appimage_over_metadata_and_foreign_arch() {
        let assets = vec![
            GitHubAsset { name: "app-arm64.AppImage".into(), size: 10, browser_download_url: "u1".into() },
            GitHubAsset { name: "app-x86_64.AppImage.sha256".into(), size: 10, browser_download_url: "u2".into() },
            GitHubAsset { name: "app-x86_64.AppImage".into(), size: 100, browser_download_url: "u3".into() },
        ];
        let picked = pick_best_asset(&assets, Some("x86_64.AppImage"), None).unwrap();
        assert_eq!(picked.name, "app-x86_64.AppImage");
    }

    #[test]
    fn parses_sha256_single_and_multifile_manifests() {
        let hash_a = "a".repeat(64);
        let hash_b = "b".repeat(64);
        assert_eq!(
            parse_sha256_for_asset(&hash_a, "app.AppImage"),
            Some(hash_a.clone())
        );
        let multi = format!("{hash_a}  other.tar.gz\n{hash_b} *app.AppImage\n");
        assert_eq!(
            parse_sha256_for_asset(&multi, "app.AppImage"),
            Some(hash_b)
        );
    }
}
