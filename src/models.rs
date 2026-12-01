use std::path::PathBuf;
use chrono::{DateTime, Utc};
use serde::{Deserialize, Serialize};

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub enum AppSource {
    InstallXs,
    AppImage,
    Tarball,
    Deb,
    Flatpak,
    Pacman,
    Aur,
    Apt,
    Dnf,
    Zypper,
    Snap,
    Manual,
}

impl AppSource {
    pub fn label(&self) -> &'static str {
        match self {
            AppSource::InstallXs => "InstallXS",
            AppSource::AppImage => "AppImage",
            AppSource::Tarball => "Tarball",
            AppSource::Deb => "Debian",
            AppSource::Flatpak => "Flatpak",
            AppSource::Pacman => "Pacman",
            AppSource::Aur => "AUR",
            AppSource::Apt => "APT",
            AppSource::Dnf => "DNF",
            AppSource::Zypper => "Zypper",
            AppSource::Snap => "Snap",
            AppSource::Manual => "Local",
        }
    }

    pub fn is_system_repo(&self) -> bool {
        matches!(self, Self::Pacman | Self::Apt | Self::Dnf | Self::Zypper)
    }
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct InstalledApp {
    pub id: String,
    pub name: String,
    pub version: Option<String>,
    pub comment: Option<String>,
    pub source: AppSource,
    pub exec: Option<String>,
    pub icon: Option<String>,
    pub desktop_file: Option<PathBuf>,
    #[serde(default)]
    pub package_name: Option<String>,
    pub install_date: Option<DateTime<Utc>>,
    pub installed_size: Option<u64>,
    pub is_managed_by_installxs: bool,
    pub install_path: Option<PathBuf>,
    pub installed_files: Vec<PathBuf>,
}

#[derive(Debug, Clone, Serialize, Deserialize, Default)]
pub struct ManifestDatabase {
    pub apps: Vec<InstalledApp>,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum FileKind {
    AppImage,
    TarGz,
    TarXz,
    TarBz2,
    Zip,
    Deb,
    Rpm,
    ArchPkg,
    DesktopFile,
    ExecutableBinary,
    Unknown,
}

#[derive(Debug, Clone)]
pub struct InstallCandidate {
    pub source_path: PathBuf,
    pub file_name: String,
    pub file_size: u64,
    pub kind: FileKind,
    pub suggested_name: String,
}

#[derive(Debug, Clone, PartialEq, Eq)]
#[allow(dead_code)]
pub enum InstallState {
    Idle,
    Inspecting(String),
    Installing { app_name: String, step: String },
    Success { app_name: String, message: String },
    Error(String),
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct ResidualTarget {
    pub path: PathBuf,
    pub label: String,
    pub size_bytes: u64,
    pub is_cache: bool,
    pub is_config: bool,
    pub selected: bool,
}

#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct AppResiduals {
    pub targets: Vec<ResidualTarget>,
    pub total_bytes: u64,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct AvailableUpdate {
    pub package_name: String,
    pub current_version: String,
    pub new_version: String,
    pub source: AppSource,
    pub repository: Option<String>,
    pub download_size: Option<u64>,
    pub download_url: Option<String>,
    pub target_app_id: Option<String>,
    pub release_notes: Option<String>,
    #[serde(default)]
    pub checksum_url: Option<String>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub enum ReleaseProvider {
    GitHub,
    GitLab,
    DirectUrl,
}

impl ReleaseProvider {
    pub fn label(&self) -> &'static str {
        match self {
            ReleaseProvider::GitHub => "GitHub",
            ReleaseProvider::GitLab => "GitLab",
            ReleaseProvider::DirectUrl => "Direct Release",
        }
    }
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct AppReleaseSource {
    pub app_id: String,
    pub app_name: String,
    pub provider: ReleaseProvider,
    pub repo_or_url: String,
    pub asset_keyword: Option<String>,
    pub current_version: Option<String>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub enum StoreSource {
    Repo,
    Flathub,
    Aur,
    Snap,
    AppImageHub,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct StorePackage {
    pub id: String,
    pub name: String,
    pub summary: String,
    pub icon_url: Option<String>,
    pub version: Option<String>,
    pub source: StoreSource,
    pub install_cmd: String,
    pub is_installed: bool,
    #[serde(default)]
    pub votes: Option<u64>,
    #[serde(default)]
    pub popularity: Option<String>,
    #[serde(default)]
    pub out_of_date: bool,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct BackupBundle {
    pub export_date: DateTime<Utc>,
    #[serde(default)]
    pub distro_id: Option<String>,
    #[serde(default)]
    pub arch_packages: Vec<String>,
    #[serde(default)]
    pub aur_packages: Vec<String>,
    #[serde(default)]
    pub apt_packages: Vec<String>,
    #[serde(default)]
    pub dnf_packages: Vec<String>,
    #[serde(default)]
    pub zypper_packages: Vec<String>,
    #[serde(default)]
    pub flatpaks: Vec<String>,
    #[serde(default)]
    pub managed_apps: Vec<InstalledApp>,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, Default)]
pub enum ThemeStyle {
    #[default]
    TonalSpot,
    Expressive,
    Vibrant,
    Monochrome,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct UiPrefs {
    pub dark_mode: bool,
    pub accent_seed: Option<u32>,
    #[serde(default)]
    pub theme_style: ThemeStyle,
    #[serde(default)]
    pub pinned_ids: Vec<String>,
    #[serde(default)]
    pub preferred_aur_helper: Option<String>,
}

impl Default for UiPrefs {
    fn default() -> Self {
        Self {
            dark_mode: true,
            accent_seed: None,
            theme_style: ThemeStyle::TonalSpot,
            pinned_ids: Vec::new(),
            preferred_aur_helper: None,
        }
    }
}
