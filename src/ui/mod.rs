mod modals;
pub mod theme;

use std::collections::HashSet;
use std::path::{Path, PathBuf};
use std::process::Command;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{mpsc, Arc};
use std::thread;
use std::time::Duration;

use gpui::{
    div, img, list, prelude::*, px, rgb, uniform_list, AnyElement, Context, Entity,
    ExternalPaths, FocusHandle, FontWeight, IntoElement, KeyDownEvent, ListAlignment, ListState,
    MouseButton, ObjectFit, ParentElement, Render, Styled, UniformListScrollHandle, Window,
};
use gpui_m3::theme::alpha;
use gpui::SharedString;
use gpui_m3::{
    Badge, Button, ButtonSize, Chip, ColorSwatches, Command as PaletteCommand, CommandPalette,
    CommandPaletteEvent, Divider, DividerInset, DropZone, FavStar, HsvPicker, Icon, IconButton,
    ListGroup, LoadingIndicator, M3ButtonSize, NavItem, Scheme, Segment, SegmentedButtons,
    SettingRow, Shape, ShapeName, Switch, TextField, TextFieldEvent, Theme, Toast, Tone,
    WavyCircularProgress, WavyProgress,
};

use crate::catalog::backup::{self, RestorePlan};
use crate::catalog::cleaner::{self, CleanTarget};
use crate::catalog::permissions::{self, FlatpakPermissionItem};
use crate::catalog::{desktop_parser, release_updater, scan_all_apps, store, updates};
use crate::db;
use crate::distro::{self, PackageManagerKind};
use crate::installer;
use crate::models::{
    AppReleaseSource, AppResiduals, AppSource, AvailableUpdate, FileKind, InstallCandidate,
    InstalledApp, ReleaseProvider, StorePackage, StoreSource, ThemeStyle, UiPrefs,
};
use crate::runner::ProgressSnapshot;

use theme::{
    accent_swatch_colors, clean_app_description, format_file_size, hero_banner_bg,
    icon_button_tile, render_app_icon_sized, render_page_heading, render_source_badge,
    scheme_for_prefs, ACCENT_PRESETS,
};

#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum NavTab {
    Apps,
    Managed,
    Updates,
    Discover,
    DropInstall,
    Settings,
}

#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum FilterChip {
    All,
    Pinned,
    Managed,
    System,
    Aur,
    AppImage,
    Flatpak,
    Snap,
    Local,
}

#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum UpdateFilter {
    All,
    Releases,
    System,
    Aur,
    Flatpak,
    Snap,
}

#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum StoreFilter {
    All,
    Repo,
    Aur,
    Flathub,
    Snap,
}

#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum SortMode {
    Name,
    Source,
}

#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum ViewMode {
    Grid,
    List,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub enum JobKind {
    CheckUpdates,
    UpdatePackage(String),
    UpdateAll,
    InstallCandidate,
    InstallRepoUrl,
    StoreSearch,
    StoreInstall(String),
    FetchPkgbuild(String),
    LoadFlatpakPerms,
    #[allow(dead_code)]
    ScanResiduals,
    UninstallApp(String),
    CheckSingleRelease(String),
    BackupExport,
    PlanRestore,
    RestoreBackup,
    CleanSystem,
    DesktopDbRefresh,
    FilePicker,
}

impl JobKind {
    fn is_read_only(&self) -> bool {
        matches!(
            self,
            Self::StoreSearch
                | Self::FetchPkgbuild(_)
                | Self::LoadFlatpakPerms
                | Self::ScanResiduals
                | Self::CheckSingleRelease(_)
                | Self::PlanRestore
                | Self::FilePicker
        )
    }
}

fn hsla_to_hex(color: gpui::Hsla) -> u32 {
    let rgba = gpui::Rgba::from(color);
    let r = (rgba.r.clamp(0.0, 1.0) * 255.0).round() as u32;
    let g = (rgba.g.clamp(0.0, 1.0) * 255.0).round() as u32;
    let b = (rgba.b.clamp(0.0, 1.0) * 255.0).round() as u32;
    (r << 16) | (g << 8) | b
}

#[derive(Clone)]
enum PaletteAction {
    SwitchTab(NavTab, FilterChip),
    CheckUpdates,
    ToggleTheme,
    ChoosePackage,
    ExportBackup,
    OpenRestore,
    OpenCleaner,
    OpenLogs,
    OpenApp(InstalledApp),
}

#[derive(Clone, Debug)]
pub struct ActiveJob {
    pub id: u64,
    pub kind: JobKind,
    pub progress: ProgressSnapshot,
    pub cancel: Arc<AtomicBool>,
}

enum JobEvent<T> {
    Progress(ProgressSnapshot),
    Done(T),
}

#[derive(Default, Clone, Copy, PartialEq, Eq)]
struct SourceCounts {
    total: usize,
    pinned: usize,
    managed: usize,
    system: usize,
    aur: usize,
    appimage: usize,
    flatpak: usize,
    snap: usize,
    local: usize,
}

#[derive(Default, Clone, Copy, PartialEq, Eq)]
struct UpdateCounts {
    all: usize,
    releases: usize,
    system: usize,
    aur: usize,
    flatpak: usize,
    snap: usize,
}

pub struct AppView {
    focus_handle: FocusHandle,
    active_tab: NavTab,
    active_filter: FilterChip,
    update_filter: UpdateFilter,
    store_filter: StoreFilter,
    sort_mode: SortMode,
    view_mode: ViewMode,
    dark_mode: bool,
    accent_seed: Option<u32>,
    theme_style: ThemeStyle,
    custom_hsv_open: bool,
    pinned_ids: HashSet<String>,
    preferred_aur_helper: Option<String>,

    palette: Entity<CommandPalette>,
    palette_open: bool,
    palette_actions: Vec<PaletteAction>,

    apps: Vec<InstalledApp>,
    filtered_indices: Vec<usize>,
    source_counts: SourceCounts,
    initial_loading: bool,

    grid_cols: usize,
    last_list_sig: (usize, usize, bool, ViewMode, bool),
    app_list_state: ListState,
    updates_scroll: UniformListScrollHandle,

    scanned_candidates: Vec<InstallCandidate>,
    selected_candidate: Option<InstallCandidate>,

    available_updates: Vec<AvailableUpdate>,
    update_counts: UpdateCounts,
    has_checked_updates: bool,
    pub(super) inspecting_update: Option<AvailableUpdate>,

    store_packages: Vec<StorePackage>,
    store_last_query: String,
    pkgbuild_target: Option<String>,
    pub(super) pkgbuild_loading: bool,
    pub(super) pkgbuild_content: Option<String>,

    search_field: Entity<TextField>,
    search_query: String,
    repo_url_field: Entity<TextField>,

    pub(super) selected_app: Option<InstalledApp>,
    pub(super) selected_app_source: Option<AppReleaseSource>,
    pub(super) update_source_field: Entity<TextField>,
    pub(super) editing_update_source: bool,
    pub(super) app_update_info: Option<AvailableUpdate>,
    pub(super) details_notes_open: bool,
    pub(super) selected_app_rollback: Option<release_updater::RollbackRecord>,
    pub(super) details_launch_open: bool,
    pub(super) launch_name_field: Entity<TextField>,
    pub(super) launch_exec_field: Entity<TextField>,
    pub(super) details_perms_open: bool,
    pub(super) flatpak_permissions: Vec<FlatpakPermissionItem>,
    pub(super) flatpak_perms_loading: bool,

    uninstall_target: Option<InstalledApp>,
    pub(super) uninstall_residuals: Option<AppResiduals>,
    pub(super) selected_residual_indices: HashSet<usize>,
    pub(super) residual_scan_loading: bool,
    residual_scan_cancel: Option<Arc<AtomicBool>>,

    pub(super) log_sheet_open: bool,
    pub(super) job_log_title: String,
    pub(super) job_log_lines: Vec<String>,

    restore_plan: Option<RestorePlan>,
    pub(super) restore_include_system: bool,
    pub(super) restore_include_aur: bool,
    pub(super) restore_include_flatpak: bool,

    cleaner_open: bool,
    pub(super) cleaner_loading: bool,
    pub(super) cleaner_targets: Vec<CleanTarget>,
    pub(super) selected_cleaner_indices: HashSet<usize>,
    cleaner_cancel: Option<Arc<AtomicBool>>,

    health_status: Option<distro::HealthStatus>,
    timer_enabled: bool,

    pub(super) active_job: Option<ActiveJob>,
    next_job_id: u64,
    apps_refresh_gen: u64,
    backup_status: Option<String>,
    toast: Option<(String, bool)>,
    toast_gen: u64,
}

impl AppView {
    pub fn new(initial_file: Option<String>, cx: &mut Context<Self>) -> Self {
        let focus_handle = cx.focus_handle();

        let search_field = cx.new(|cx| {
            TextField::new(cx)
                .placeholder("Search installed apps, updates, or packages…")
                .bare()
                .height(px(34.))
        });
        cx.subscribe(
            &search_field,
            |this, _field, ev: &TextFieldEvent, cx| match ev {
                TextFieldEvent::Changed(text) => {
                    this.on_search_changed(text.to_string(), cx);
                }
                TextFieldEvent::Submitted(text) => {
                    this.on_search_submitted(text.to_string(), cx);
                }
                TextFieldEvent::Cancelled => {}
            },
        )
        .detach();

        let update_source_field = cx.new(|cx| {
            TextField::new(cx)
                .placeholder("owner/repo or https://github.com/owner/repo")
                .bare()
                .height(px(34.))
        });
        cx.subscribe(
            &update_source_field,
            |this, _field, ev: &TextFieldEvent, cx| match ev {
                TextFieldEvent::Submitted(_) => {
                    this.save_current_app_update_source(cx);
                }
                TextFieldEvent::Cancelled => {
                    this.editing_update_source = false;
                    cx.notify();
                }
                TextFieldEvent::Changed(_) => {}
            },
        )
        .detach();

        let repo_url_field = cx.new(|cx| {
            TextField::new(cx)
                .placeholder("owner/repo, https://github.com/owner/repo, or GitLab URL")
                .bare()
                .height(px(36.))
        });
        cx.subscribe(
            &repo_url_field,
            |this, _field, ev: &TextFieldEvent, cx| {
                if matches!(ev, TextFieldEvent::Submitted(_)) {
                    this.install_from_repo_url(cx);
                }
            },
        )
        .detach();

        let launch_name_field = cx.new(|cx| {
            TextField::new(cx)
                .placeholder("Application display name")
                .bare()
                .height(px(32.))
        });
        let launch_exec_field = cx.new(|cx| {
            TextField::new(cx)
                .placeholder("Exec command and flags")
                .bare()
                .height(px(32.))
        });

        let prefs = db::load_ui_prefs();

        let palette = cx.new(|cx| {
            CommandPalette::new(cx)
                .placeholder("Jump to app, switch view, or run action…", cx)
                .empty_text("No matching apps or commands")
        });
        cx.subscribe(&palette, |this, _, ev: &CommandPaletteEvent, cx| match ev {
            CommandPaletteEvent::Run(idx) => {
                this.palette_open = false;
                this.run_palette_action(*idx, cx);
            }
            CommandPaletteEvent::Dismissed => {
                this.palette_open = false;
                cx.notify();
            }
        })
        .detach();

        let mut active_tab = NavTab::Apps;
        let mut selected_candidate = None;
        let mut startup_toast = None;
        if let Some(ref path_str) = initial_file {
            active_tab = NavTab::DropInstall;
            match installer::detect_candidate(Path::new(path_str)) {
                Ok(cand) => selected_candidate = Some(cand),
                Err(err) => startup_toast = Some((err, true)),
            }
        }

        let pinned_ids: HashSet<String> = prefs.pinned_ids.into_iter().collect();

        let mut view = Self {
            focus_handle,
            active_tab,
            active_filter: FilterChip::All,
            update_filter: UpdateFilter::All,
            store_filter: StoreFilter::All,
            sort_mode: SortMode::Name,
            view_mode: ViewMode::Grid,
            dark_mode: prefs.dark_mode,
            accent_seed: prefs.accent_seed,
            theme_style: prefs.theme_style,
            custom_hsv_open: false,
            pinned_ids,
            preferred_aur_helper: prefs.preferred_aur_helper,

            palette,
            palette_open: false,
            palette_actions: Vec::new(),

            apps: Vec::new(),
            filtered_indices: Vec::new(),
            source_counts: SourceCounts::default(),
            initial_loading: true,

            grid_cols: 3,
            last_list_sig: (0, 3, false, ViewMode::Grid, prefs.dark_mode),
            app_list_state: ListState::new(0, ListAlignment::Top, px(240.)),
            updates_scroll: UniformListScrollHandle::new(),

            scanned_candidates: Vec::new(),
            selected_candidate,

            available_updates: Vec::new(),
            update_counts: UpdateCounts::default(),
            has_checked_updates: false,
            inspecting_update: None,

            store_packages: store::featured_store_templates(),
            store_last_query: String::new(),
            pkgbuild_target: None,
            pkgbuild_loading: false,
            pkgbuild_content: None,

            search_field,
            search_query: String::new(),
            repo_url_field,

            selected_app: None,
            selected_app_source: None,
            update_source_field,
            editing_update_source: false,
            app_update_info: None,
            details_notes_open: false,
            selected_app_rollback: None,
            details_launch_open: false,
            launch_name_field,
            launch_exec_field,
            details_perms_open: false,
            flatpak_permissions: Vec::new(),
            flatpak_perms_loading: false,

            uninstall_target: None,
            uninstall_residuals: None,
            selected_residual_indices: HashSet::new(),
            residual_scan_loading: false,
            residual_scan_cancel: None,

            log_sheet_open: false,
            job_log_title: String::new(),
            job_log_lines: Vec::new(),

            restore_plan: None,
            restore_include_system: true,
            restore_include_aur: true,
            restore_include_flatpak: true,

            cleaner_open: false,
            cleaner_loading: false,
            cleaner_targets: Vec::new(),
            selected_cleaner_indices: HashSet::new(),
            cleaner_cancel: None,

            health_status: None,
            timer_enabled: false,

            active_job: None,
            next_job_id: 1,
            apps_refresh_gen: 0,
            backup_status: None,
            toast: startup_toast,
            toast_gen: 0,
        };

        view.spawn_initial_scan(cx);
        view
    }

    fn spawn_initial_scan(&mut self, cx: &mut Context<Self>) {
        self.apps_refresh_gen += 1;
        let scan_gen = self.apps_refresh_gen;
        let (tx, rx) = mpsc::channel();
        thread::spawn(move || {
            db::ensure_default_sources();
            let (apps, candidates, featured, health) = thread::scope(|s| {
                let h_apps = s.spawn(scan_all_apps);
                let h_cands = s.spawn(installer::scan_downloaded_packages);
                let h_store = s.spawn(store::get_featured_store_packages);
                let h_health = s.spawn(distro::check_health_status);
                (
                    h_apps.join().unwrap_or_default(),
                    h_cands.join().unwrap_or_default(),
                    h_store.join().unwrap_or_else(|_| store::featured_store_templates()),
                    h_health.join().ok(),
                )
            });
            let _ = tx.send((apps, candidates, featured, health));
        });

        cx.spawn(async move |this, cx| loop {
            cx.background_executor()
                .timer(Duration::from_millis(35))
                .await;
            match rx.try_recv() {
                Ok((apps, candidates, featured, health)) => {
                    let _ = this.update(cx, |this, cx| {
                        this.initial_loading = false;
                        if let Some(h) = health {
                            this.timer_enabled = h.timer_enabled;
                            this.health_status = Some(h);
                        }
                        if scan_gen >= this.apps_refresh_gen {
                            this.apps = apps;
                            this.scanned_candidates = candidates;
                            if this.store_last_query.is_empty() {
                                this.store_packages = featured;
                            }
                            this.recompute_app_counts();
                            this.rebuild_filtered_apps();
                        }
                        cx.notify();
                    });
                    break;
                }
                Err(mpsc::TryRecvError::Disconnected) => {
                    let _ = this.update(cx, |this, cx| {
                        this.initial_loading = false;
                        cx.notify();
                    });
                    break;
                }
                Err(mpsc::TryRecvError::Empty) => {}
            }
        })
        .detach();
    }

    pub fn refresh_apps(&mut self, cx: &mut Context<Self>) {
        self.refresh_apps_internal(true, cx);
    }

    fn refresh_apps_silent(&mut self, cx: &mut Context<Self>) {
        self.refresh_apps_internal(false, cx);
    }

    fn refresh_apps_internal(&mut self, notify_toast: bool, cx: &mut Context<Self>) {
        self.apps_refresh_gen += 1;
        let scan_gen = self.apps_refresh_gen;
        let (tx, rx) = mpsc::channel();
        thread::spawn(move || {
            let (apps, candidates) = thread::scope(|s| {
                let h_apps = s.spawn(scan_all_apps);
                let h_cands = s.spawn(installer::scan_downloaded_packages);
                (
                    h_apps.join().unwrap_or_default(),
                    h_cands.join().unwrap_or_default(),
                )
            });
            let _ = tx.send((apps, candidates));
        });

        cx.spawn(async move |this, cx| loop {
            cx.background_executor()
                .timer(Duration::from_millis(35))
                .await;
            match rx.try_recv() {
                Ok((apps, candidates)) => {
                    let _ = this.update(cx, |this, cx| {
                        if scan_gen >= this.apps_refresh_gen {
                            this.initial_loading = false;
                            let count = apps.len();
                            this.apps = apps;
                            this.scanned_candidates = candidates;
                            this.recompute_app_counts();
                            this.rebuild_filtered_apps();
                            if notify_toast {
                                this.show_toast(
                                    format!("Loaded {count} applications"),
                                    false,
                                    cx,
                                );
                            }
                        }
                        cx.notify();
                    });
                    break;
                }
                Err(mpsc::TryRecvError::Disconnected) => break,
                Err(mpsc::TryRecvError::Empty) => {}
            }
        })
        .detach();
    }

    fn spawn_job<T: Send + 'static>(
        &mut self,
        kind: JobKind,
        initial_label: impl Into<String>,
        work: impl FnOnce(Arc<AtomicBool>, mpsc::Sender<JobEvent<T>>) + Send + 'static,
        on_done: impl FnOnce(&mut Self, T, &mut Context<Self>) + 'static,
        cx: &mut Context<Self>,
    ) -> bool {
        if let Some(ref existing) = self.active_job {
            if !existing.kind.is_read_only() {
                self.show_toast(
                    format!("{} is already running — cancel it or wait to finish.", existing.progress.label),
                    true,
                    cx,
                );
                cx.notify();
                return false;
            }
            if kind.is_read_only() {
                existing.cancel.store(true, Ordering::Relaxed);
                self.active_job = None;
            } else {
                existing.cancel.store(true, Ordering::Relaxed);
                self.active_job = None;
            }
        }

        let job_id = self.next_job_id;
        self.next_job_id += 1;
        let cancel = Arc::new(AtomicBool::new(false));
        let (tx, rx) = mpsc::channel();
        let label_str: String = initial_label.into();

        if !kind.is_read_only() {
            self.job_log_title = label_str.clone();
            self.job_log_lines.clear();
            self.job_log_lines.push(format!("> {label_str}"));
        }

        self.active_job = Some(ActiveJob {
            id: job_id,
            kind,
            progress: ProgressSnapshot {
                label: label_str,
                detail: String::new(),
                fraction: None,
            },
            cancel: cancel.clone(),
        });
        cx.notify();

        thread::spawn(move || {
            work(cancel, tx);
        });

        let mut on_done_opt = Some(on_done);
        cx.spawn(async move |this, cx| loop {
            cx.background_executor()
                .timer(Duration::from_millis(45))
                .await;

            let mut progress_batch: Vec<ProgressSnapshot> = Vec::new();
            let mut finished: Option<T> = None;
            let mut disconnected = false;

            loop {
                match rx.try_recv() {
                    Ok(JobEvent::Progress(p)) => progress_batch.push(p),
                    Ok(JobEvent::Done(val)) => {
                        finished = Some(val);
                        break;
                    }
                    Err(mpsc::TryRecvError::Empty) => break,
                    Err(mpsc::TryRecvError::Disconnected) => {
                        disconnected = true;
                        break;
                    }
                }
            }

            if !progress_batch.is_empty() {
                let mut still_active = true;
                let _ = this.update(cx, |this, cx| {
                    let track_logs = this
                        .active_job
                        .as_ref()
                        .filter(|j| j.id == job_id)
                        .map(|j| !j.kind.is_read_only());

                    match track_logs {
                        Some(track) => {
                            if track {
                                for snap in &progress_batch {
                                    this.append_job_log(&snap.detail);
                                }
                            }
                            if let (Some(j), Some(last)) =
                                (this.active_job.as_mut(), progress_batch.pop())
                            {
                                j.progress = last;
                            }
                            cx.notify();
                        }
                        None => {
                            still_active = false;
                        }
                    }
                });
                if !still_active && finished.is_none() {
                    break;
                }
            }

            if let Some(res) = finished {
                let cb = on_done_opt.take();
                let _ = this.update(cx, |this, cx| {
                    let is_same = this.active_job.as_ref().is_some_and(|j| j.id == job_id);
                    if is_same {
                        this.active_job = None;
                        if let Some(f) = cb {
                            f(this, res, cx);
                        }
                    }
                    cx.notify();
                });
                break;
            }

            if disconnected {
                let _ = this.update(cx, |this, cx| {
                    if this.active_job.as_ref().is_some_and(|j| j.id == job_id) {
                        this.active_job = None;
                        cx.notify();
                    }
                });
                break;
            }
        })
        .detach();

        true
    }

    fn append_job_log(&mut self, line: &str) {
        let trimmed = line.trim();
        if trimmed.is_empty() {
            return;
        }
        if self.job_log_lines.last().map(String::as_str) == Some(trimmed) {
            return;
        }
        self.job_log_lines.push(trimmed.to_string());
        if self.job_log_lines.len() > 500 {
            self.job_log_lines.drain(..100);
        }
    }

    pub(super) fn is_job_running(&self, pred: impl FnOnce(&JobKind) -> bool) -> bool {
        self.active_job.as_ref().is_some_and(|j| pred(&j.kind))
    }

    pub(super) fn cancel_active_job(&mut self, cx: &mut Context<Self>) {
        if let Some(job) = self.active_job.take() {
            job.cancel.store(true, Ordering::Relaxed);
            self.show_toast(format!("Cancelled {}", job.progress.label), false, cx);
            cx.notify();
        }
    }

    fn show_toast(&mut self, message: impl Into<String>, is_error: bool, cx: &mut Context<Self>) {
        self.toast_gen += 1;
        let stamp = self.toast_gen;
        self.toast = Some((message.into(), is_error));
        cx.notify();

        if !is_error {
            cx.spawn(async move |this, cx| {
                cx.background_executor().timer(Duration::from_secs(5)).await;
                let _ = this.update(cx, |this, cx| {
                    if this.toast_gen == stamp {
                        this.toast = None;
                        cx.notify();
                    }
                });
            })
            .detach();
        }
    }

    pub(super) fn is_app_pinned(&self, app_id: &str) -> bool {
        self.pinned_ids.contains(app_id)
    }

    pub(super) fn toggle_pin_app(&mut self, app_id: &str, cx: &mut Context<Self>) {
        if !self.pinned_ids.insert(app_id.to_string()) {
            self.pinned_ids.remove(app_id);
        }
        self.save_ui_prefs();
        self.recompute_app_counts();
        self.rebuild_filtered_apps();
        cx.notify();
    }

    fn recompute_app_counts(&mut self) {
        let mut counts = SourceCounts {
            total: self.apps.len(),
            ..Default::default()
        };
        for app in &self.apps {
            if self.is_app_pinned(&app.id) {
                counts.pinned += 1;
            }
            if app.is_managed_by_installxs {
                counts.managed += 1;
            }
            if app.source.is_system_repo() {
                counts.system += 1;
            } else {
                match app.source {
                    AppSource::Aur => counts.aur += 1,
                    AppSource::AppImage | AppSource::InstallXs => counts.appimage += 1,
                    AppSource::Flatpak => counts.flatpak += 1,
                    AppSource::Snap => counts.snap += 1,
                    AppSource::Manual | AppSource::Tarball | AppSource::Deb => counts.local += 1,
                    AppSource::Pacman | AppSource::Apt | AppSource::Dnf | AppSource::Zypper => {}
                }
            }
        }
        self.source_counts = counts;
    }

    fn rebuild_filtered_apps(&mut self) {
        let query = self.search_query.trim().to_lowercase();
        let active_filter = if self.active_tab == NavTab::Managed {
            FilterChip::Managed
        } else {
            self.active_filter
        };

        let mut indices: Vec<usize> = self
            .apps
            .iter()
            .enumerate()
            .filter(|(_, app)| {
                let filter_ok = match active_filter {
                    FilterChip::All => true,
                    FilterChip::Pinned => self.is_app_pinned(&app.id),
                    FilterChip::Managed => app.is_managed_by_installxs,
                    FilterChip::System => app.source.is_system_repo(),
                    FilterChip::Aur => app.source == AppSource::Aur,
                    FilterChip::AppImage => {
                        app.source == AppSource::AppImage || app.source == AppSource::InstallXs
                    }
                    FilterChip::Flatpak => app.source == AppSource::Flatpak,
                    FilterChip::Snap => app.source == AppSource::Snap,
                    FilterChip::Local => matches!(
                        app.source,
                        AppSource::Manual | AppSource::Tarball | AppSource::Deb
                    ),
                };
                if !filter_ok {
                    return false;
                }
                if query.is_empty() {
                    return true;
                }
                app.name.to_lowercase().contains(&query)
                    || app.id.to_lowercase().contains(&query)
                    || app
                        .comment
                        .as_deref()
                        .unwrap_or("")
                        .to_lowercase()
                        .contains(&query)
                    || app
                        .package_name
                        .as_deref()
                        .unwrap_or("")
                        .to_lowercase()
                        .contains(&query)
            })
            .map(|(idx, _)| idx)
            .collect();

        match self.sort_mode {
            SortMode::Name => indices.sort_by(|&a, &b| {
                let pa = self.is_app_pinned(&self.apps[a].id);
                let pb = self.is_app_pinned(&self.apps[b].id);
                pb.cmp(&pa).then_with(|| {
                    self.apps[a]
                        .name
                        .to_lowercase()
                        .cmp(&self.apps[b].name.to_lowercase())
                })
            }),
            SortMode::Source => indices.sort_by(|&a, &b| {
                let pa = self.is_app_pinned(&self.apps[a].id);
                let pb = self.is_app_pinned(&self.apps[b].id);
                pb.cmp(&pa)
                    .then_with(|| self.apps[a].source.label().cmp(self.apps[b].source.label()))
                    .then_with(|| {
                        self.apps[a]
                            .name
                            .to_lowercase()
                            .cmp(&self.apps[b].name.to_lowercase())
                    })
            }),
        }

        self.filtered_indices = indices;
        self.sync_list_state(false);
    }

    fn show_library_hero(&self) -> bool {
        self.active_tab == NavTab::Apps
            && self.active_filter == FilterChip::All
            && self.search_query.trim().is_empty()
    }

    fn list_row_count(&self) -> usize {
        let hero_rows = usize::from(self.show_library_hero());
        let cols = self.grid_cols.max(1);
        let data_rows = match self.view_mode {
            ViewMode::Grid => self.filtered_indices.len().div_ceil(cols),
            ViewMode::List => self.filtered_indices.len(),
        };
        hero_rows + data_rows
    }

    fn sync_list_state(&mut self, force_reset: bool) {
        let sig = (
            self.filtered_indices.len(),
            self.grid_cols,
            self.show_library_hero(),
            self.view_mode,
            self.dark_mode,
        );
        if force_reset || sig != self.last_list_sig {
            self.last_list_sig = sig;
            self.app_list_state.reset(self.list_row_count());
        }
    }

    fn recompute_update_counts(&mut self) {
        let mut c = UpdateCounts {
            all: self.available_updates.len(),
            ..Default::default()
        };
        for upd in &self.available_updates {
            if upd.download_url.is_some() {
                c.releases += 1;
            } else if upd.source.is_system_repo() {
                c.system += 1;
            } else {
                match upd.source {
                    AppSource::Aur => c.aur += 1,
                    AppSource::Flatpak => c.flatpak += 1,
                    AppSource::Snap => c.snap += 1,
                    _ => {}
                }
            }
        }
        self.update_counts = c;
    }

    fn filtered_updates(&self) -> Vec<&AvailableUpdate> {
        let query = self.search_query.trim().to_lowercase();
        self.available_updates
            .iter()
            .filter(|upd| {
                let source_ok = match self.update_filter {
                    UpdateFilter::All => true,
                    UpdateFilter::Releases => upd.download_url.is_some(),
                    UpdateFilter::System => {
                        upd.download_url.is_none() && upd.source.is_system_repo()
                    }
                    UpdateFilter::Aur => upd.download_url.is_none() && upd.source == AppSource::Aur,
                    UpdateFilter::Flatpak => {
                        upd.download_url.is_none() && upd.source == AppSource::Flatpak
                    }
                    UpdateFilter::Snap => {
                        upd.download_url.is_none() && upd.source == AppSource::Snap
                    }
                };
                if !source_ok {
                    return false;
                }
                if query.is_empty() {
                    return true;
                }
                upd.package_name.to_lowercase().contains(&query)
                    || upd
                        .repository
                        .as_deref()
                        .unwrap_or("")
                        .to_lowercase()
                        .contains(&query)
            })
            .collect()
    }

    fn on_search_changed(&mut self, text: String, cx: &mut Context<Self>) {
        self.search_query = text;
        if matches!(self.active_tab, NavTab::Apps | NavTab::Managed) {
            self.rebuild_filtered_apps();
        }
        cx.notify();
    }

    fn on_search_submitted(&mut self, text: String, cx: &mut Context<Self>) {
        self.search_query = text.clone();
        if self.active_tab == NavTab::Discover {
            self.run_store_search(text, cx);
        } else {
            self.rebuild_filtered_apps();
            cx.notify();
        }
    }

    fn clear_search(&mut self, cx: &mut Context<Self>) {
        self.search_query.clear();
        self.search_field.update(cx, |f, cx| f.set_text("", cx));
        if matches!(self.active_tab, NavTab::Apps | NavTab::Managed) {
            self.rebuild_filtered_apps();
        } else if self.active_tab == NavTab::Discover && !self.store_last_query.is_empty() {
            self.store_last_query.clear();
            self.store_packages = store::featured_store_templates();
        }
        cx.notify();
    }

    fn switch_nav(&mut self, tab: NavTab, filter: FilterChip, cx: &mut Context<Self>) {
        self.active_tab = tab;
        self.active_filter = filter;
        if matches!(tab, NavTab::Apps | NavTab::Managed) {
            self.rebuild_filtered_apps();
        }
        cx.notify();
    }

    pub fn open_app_details(&mut self, app: InstalledApp, cx: &mut Context<Self>) {
        let src = db::get_update_source(&app.id, &app.name);
        let repo_text = src
            .as_ref()
            .map(|s| s.repo_or_url.clone())
            .unwrap_or_default();
        let rollback = release_updater::get_rollback_info(&app.id, &app.name);
        let launch_name = app.name.clone();
        let launch_exec = app.exec.clone().unwrap_or_default();

        self.app_update_info = self
            .available_updates
            .iter()
            .find(|u| {
                u.target_app_id.as_deref() == Some(app.id.as_str())
                    || u.package_name.eq_ignore_ascii_case(&app.name)
                    || app
                        .package_name
                        .as_deref()
                        .is_some_and(|p| p.eq_ignore_ascii_case(&u.package_name))
            })
            .cloned();

        self.selected_app_source = src;
        self.selected_app_rollback = rollback;
        self.selected_app = Some(app);
        self.editing_update_source = false;
        self.details_notes_open = false;
        self.details_launch_open = false;
        self.details_perms_open = false;
        self.flatpak_permissions.clear();
        self.flatpak_perms_loading = false;
        self.update_source_field
            .update(cx, |f, cx| f.set_text(repo_text, cx));
        self.launch_name_field
            .update(cx, |f, cx| f.set_text(launch_name, cx));
        self.launch_exec_field
            .update(cx, |f, cx| f.set_text(launch_exec, cx));
        cx.notify();
    }

    pub(super) fn close_app_details(&mut self, cx: &mut Context<Self>) {
        if self.selected_app.is_some() {
            self.selected_app = None;
            self.selected_app_source = None;
            self.selected_app_rollback = None;
            self.editing_update_source = false;
            self.details_launch_open = false;
            self.details_perms_open = false;
            self.flatpak_permissions.clear();
            self.flatpak_perms_loading = false;
            cx.notify();
        }
    }

    pub(super) fn rollback_current_app(&mut self, cx: &mut Context<Self>) {
        let Some(app) = self.selected_app.clone() else {
            return;
        };
        let app_id = app.id.clone();
        let app_name = app.name.clone();
        self.spawn_job(
            JobKind::UpdatePackage(app_name.clone()),
            format!("Rolling back {app_name}"),
            move |_, tx| {
                let res = release_updater::rollback_appimage_update(&app_id, &app_name);
                let _ = tx.send(JobEvent::Done(res));
            },
            |this, res, cx| match res {
                Ok(msg) => {
                    this.selected_app_rollback = this
                        .selected_app
                        .as_ref()
                        .and_then(|a| release_updater::get_rollback_info(&a.id, &a.name));
                    this.show_toast(msg, false, cx);
                    this.refresh_apps_silent(cx);
                }
                Err(e) => this.show_toast(e, true, cx),
            },
            cx,
        );
    }

    pub(super) fn append_launch_flag(&mut self, flag: &str, cx: &mut Context<Self>) {
        let current = self.launch_exec_field.read(cx).text().to_string();
        if current.split_whitespace().any(|tok| tok == flag) {
            return;
        }
        let tokens: Vec<&str> = current.split_whitespace().collect();
        let next = if let Some(last) = tokens.last().copied() {
            if matches!(last, "%u" | "%U" | "%f" | "%F") && tokens.len() > 1 {
                let head = tokens[..tokens.len() - 1].join(" ");
                format!("{head} {flag} {last}")
            } else {
                format!("{} {flag}", current.trim())
            }
        } else {
            flag.to_string()
        };
        self.launch_exec_field
            .update(cx, |f, cx| f.set_text(next.trim().to_string(), cx));
        cx.notify();
    }

    pub(super) fn save_desktop_launch_options(&mut self, cx: &mut Context<Self>) {
        let Some(app) = self.selected_app.clone() else {
            return;
        };
        let Some(desktop_path) = app.desktop_file.clone() else {
            self.show_toast("This application has no .desktop launcher file", true, cx);
            return;
        };
        let new_name = self.launch_name_field.read(cx).text().trim().to_string();
        let new_exec = self.launch_exec_field.read(cx).text().trim().to_string();
        if new_name.is_empty() || new_exec.is_empty() {
            self.show_toast("Launcher Name and Exec command cannot be empty", true, cx);
            return;
        }
        let (tx, rx) = mpsc::channel();
        let name_save = new_name.clone();
        let exec_save = new_exec.clone();
        thread::spawn(move || {
            let res = desktop_parser::update_desktop_launch_options(
                &desktop_path,
                &name_save,
                &exec_save,
            );
            let _ = tx.send(res);
        });
        cx.spawn(async move |this, cx| loop {
            cx.background_executor()
                .timer(Duration::from_millis(30))
                .await;
            if let Ok(res) = rx.try_recv() {
                let _ = this.update(cx, |this, cx| match res {
                    Ok(saved_path) => {
                        if let Some(ref mut cur) = this.selected_app {
                            cur.name = new_name.clone();
                            cur.exec = Some(new_exec.clone());
                            cur.desktop_file = Some(saved_path);
                        }
                        this.show_toast("Saved custom launcher options", false, cx);
                        this.refresh_apps_silent(cx);
                    }
                    Err(e) => this.show_toast(e, true, cx),
                });
                break;
            }
        })
        .detach();
    }

    pub(super) fn load_selected_flatpak_permissions(
        &mut self,
        app_id: String,
        cx: &mut Context<Self>,
    ) {
        self.flatpak_perms_loading = true;
        cx.notify();
        self.spawn_job(
            JobKind::LoadFlatpakPerms,
            "Loading Flatpak sandbox permissions",
            move |cancel, tx| {
                let res = permissions::load_flatpak_permissions(&app_id, Some(&cancel));
                let _ = tx.send(JobEvent::Done(res));
            },
            |this, res, cx| {
                this.flatpak_perms_loading = false;
                match res {
                    Ok(items) => this.flatpak_permissions = items,
                    Err(e) => this.show_toast(e, true, cx),
                }
                cx.notify();
            },
            cx,
        );
    }

    pub(super) fn toggle_flatpak_perm(
        &mut self,
        idx: usize,
        next: bool,
        flag: &'static str,
        cx: &mut Context<Self>,
    ) {
        let Some(app) = self.selected_app.as_ref() else {
            return;
        };
        let app_id = app
            .package_name
            .clone()
            .unwrap_or_else(|| app.id.clone());
        if let Some(item) = self.flatpak_permissions.get_mut(idx) {
            item.enabled = next;
        }
        cx.notify();

        let (tx, rx) = mpsc::channel();
        thread::spawn(move || {
            let res = permissions::apply_flatpak_override(&app_id, flag);
            let _ = tx.send(res);
        });
        cx.spawn(async move |this, cx| loop {
            cx.background_executor()
                .timer(Duration::from_millis(25))
                .await;
            if let Ok(res) = rx.try_recv() {
                let _ = this.update(cx, |this, cx| match res {
                    Ok(()) => this.show_toast(format!("Applied {flag}"), false, cx),
                    Err(e) => {
                        if let Some(item) = this.flatpak_permissions.get_mut(idx) {
                            item.enabled = !next;
                        }
                        this.show_toast(e, true, cx);
                    }
                });
                break;
            }
        })
        .detach();
    }

    pub(super) fn begin_edit_update_source(&mut self, repo: String, cx: &mut Context<Self>) {
        self.editing_update_source = true;
        self.update_source_field
            .update(cx, |f, cx| f.set_text(repo, cx));
        cx.notify();
    }

    pub(super) fn save_current_app_update_source(&mut self, cx: &mut Context<Self>) {
        let Some(app) = self.selected_app.clone() else {
            return;
        };
        let raw = self.update_source_field.read(cx).text().trim().to_string();
        let Some((provider, owner, repo)) = release_updater::parse_repo_string(&raw) else {
            self.show_toast(
                "Enter a valid GitHub/GitLab repository (e.g. owner/repo or https://gitlab.com/owner/repo)",
                true,
                cx,
            );
            return;
        };

        let normalized_repo = match provider {
            ReleaseProvider::GitHub => format!("{owner}/{repo}"),
            ReleaseProvider::GitLab => format!("https://gitlab.com/{owner}/{repo}"),
            ReleaseProvider::DirectUrl => raw,
        };

        let source = AppReleaseSource {
            app_id: app.id.clone(),
            app_name: app.name.clone(),
            provider,
            repo_or_url: normalized_repo,
            asset_keyword: None,
            current_version: app.version.clone(),
        };

        match db::set_update_source(source.clone()) {
            Ok(()) => {
                self.selected_app_source = Some(source);
                self.editing_update_source = false;
                self.app_update_info = None;
                self.show_toast(format!("Linked release source for {}", app.name), false, cx);
                self.check_single_app_update(cx);
            }
            Err(e) => {
                self.show_toast(format!("Failed to save source: {e}"), true, cx);
            }
        }
    }

    pub(super) fn unlink_update_source(&mut self, cx: &mut Context<Self>) {
        let Some(app) = self.selected_app.clone() else {
            return;
        };
        let _ = db::remove_update_source(&app.id, &app.name);
        self.selected_app_source = None;
        self.app_update_info = None;
        self.editing_update_source = false;
        self.update_source_field
            .update(cx, |f, cx| f.set_text("", cx));
        self.show_toast(format!("Unlinked release channel for {}", app.name), false, cx);
        cx.notify();
    }

    pub(super) fn check_single_app_update(&mut self, cx: &mut Context<Self>) {
        let Some(app) = self.selected_app.clone() else {
            return;
        };
        let Some(src) = self.selected_app_source.clone() else {
            return;
        };
        let app_name = app.name.clone();
        let app_id = app.id.clone();

        self.spawn_job(
            JobKind::CheckSingleRelease(app_name.clone()),
            format!("Checking {app_name} releases"),
            move |cancel, tx| {
                let res = release_updater::check_single_release_source_cancellable(&src, Some(&cancel));
                let _ = tx.send(JobEvent::Done(res));
            },
            move |this, res, cx| match res {
                Ok(Some(upd)) => {
                    if this.selected_app.as_ref().is_some_and(|a| a.id == app_id) {
                        this.app_update_info = Some(upd.clone());
                    }
                    this.available_updates
                        .retain(|u| u.target_app_id.as_deref() != Some(app_id.as_str()));
                    this.available_updates.insert(0, upd.clone());
                    this.recompute_update_counts();
                    this.show_toast(
                        format!("{} {} available", app_name, upd.new_version),
                        false,
                        cx,
                    );
                }
                Ok(None) => {
                    if this.selected_app.as_ref().is_some_and(|a| a.id == app_id) {
                        this.app_update_info = None;
                    }
                    this.show_toast(format!("{} is on the latest release", app_name), false, cx);
                }
                Err(e) => {
                    this.show_toast(format!("Release check failed: {e}"), true, cx);
                }
            },
            cx,
        );
    }

    pub fn check_updates(&mut self, cx: &mut Context<Self>) {
        self.spawn_job(
            JobKind::CheckUpdates,
            "Checking system & release updates",
            |cancel, tx| {
                let list = updates::check_system_updates_with_progress(Some(&cancel), |step| {
                    let _ = tx.send(JobEvent::Progress(ProgressSnapshot {
                        label: "Checking for updates".to_string(),
                        detail: step.to_string(),
                        fraction: None,
                    }));
                });
                let cancelled = cancel.load(Ordering::Relaxed);
                let _ = tx.send(JobEvent::Done((cancelled, list)));
            },
            |this, (cancelled, list), cx| {
                if cancelled {
                    return;
                }
                this.has_checked_updates = true;
                let count = list.len();
                this.available_updates = list;
                this.recompute_update_counts();

                if let Some(ref open_app) = this.selected_app {
                    this.app_update_info = this
                        .available_updates
                        .iter()
                        .find(|u| {
                            u.target_app_id.as_deref() == Some(open_app.id.as_str())
                                || u.package_name.eq_ignore_ascii_case(&open_app.name)
                        })
                        .cloned();
                }

                if count == 0 {
                    this.show_toast("All packages are up to date", false, cx);
                } else {
                    this.show_toast(format!("{count} update(s) available"), false, cx);
                }
            },
            cx,
        );
    }

    pub(super) fn update_single_package(&mut self, upd: AvailableUpdate, cx: &mut Context<Self>) {
        let pkg_label = upd.package_name.clone();
        let target_id = upd.target_app_id.clone();
        let new_ver = upd.new_version.clone();
        let upd_clone = upd.clone();

        self.spawn_job(
            JobKind::UpdatePackage(pkg_label.clone()),
            format!("Updating {pkg_label}"),
            move |cancel, tx| {
                let res = updates::run_package_update_with_progress(
                    &upd_clone,
                    Some(&cancel),
                    |snap| {
                        let _ = tx.send(JobEvent::Progress(snap));
                    },
                );
                let _ = tx.send(JobEvent::Done(res));
            },
            move |this, res, cx| match res {
                Ok(()) => {
                    this.available_updates.retain(|u| {
                        !(u.package_name == pkg_label
                            && u.source == upd.source
                            && u.target_app_id == target_id)
                    });
                    this.recompute_update_counts();

                    if this.app_update_info.as_ref().is_some_and(|u| {
                        u.package_name == pkg_label && u.target_app_id == target_id
                    }) {
                        this.app_update_info = None;
                    }
                    if let Some(ref mut app) = this.selected_app {
                        if target_id.as_deref() == Some(app.id.as_str())
                            || app.name.eq_ignore_ascii_case(&pkg_label)
                        {
                            app.version = Some(new_ver.clone());
                            this.selected_app_source = db::get_update_source(&app.id, &app.name);
                        }
                    }

                    this.show_toast(format!("Updated {pkg_label} to {new_ver}"), false, cx);
                    this.refresh_apps_silent(cx);
                }
                Err(e) => {
                    this.show_toast(format!("Update failed for {pkg_label}: {e}"), true, cx);
                }
            },
            cx,
        );
    }

    fn update_all_visible(&mut self, cx: &mut Context<Self>) {
        let batch: Vec<AvailableUpdate> = self.filtered_updates().into_iter().cloned().collect();
        if batch.is_empty() {
            return;
        }
        let batch_keys: Vec<(String, AppSource, Option<String>)> = batch
            .iter()
            .map(|u| (u.package_name.clone(), u.source.clone(), u.target_app_id.clone()))
            .collect();
        let total = batch.len();

        self.spawn_job(
            JobKind::UpdateAll,
            format!("Updating {total} packages"),
            move |cancel, tx| {
                let res = updates::run_batch_updates(&batch, Some(&cancel), |snap| {
                    let _ = tx.send(JobEvent::Progress(snap));
                });
                let _ = tx.send(JobEvent::Done(res));
            },
            move |this, res, cx| match res {
                Ok(done_count) => {
                    this.available_updates.retain(|u| {
                        !batch_keys.iter().any(|(name, src, tid)| {
                            &u.package_name == name && &u.source == src && &u.target_app_id == tid
                        })
                    });
                    this.recompute_update_counts();
                    this.app_update_info = None;
                    this.show_toast(format!("Updated {done_count} package(s)"), false, cx);
                    this.refresh_apps_silent(cx);
                }
                Err(e) => {
                    this.show_toast(format!("Batch update stopped: {e}"), true, cx);
                }
            },
            cx,
        );
    }

    pub(super) fn prepare_uninstall(&mut self, app: InstalledApp, cx: &mut Context<Self>) {
        if let Some(prev) = self.residual_scan_cancel.take() {
            prev.store(true, Ordering::Relaxed);
        }

        let app_id = app.id.clone();
        let app_for_thread = app.clone();
        let cancel = Arc::new(AtomicBool::new(false));
        let cancel_worker = cancel.clone();

        self.uninstall_target = Some(app);
        self.uninstall_residuals = None;
        self.selected_residual_indices.clear();
        self.residual_scan_loading = true;
        self.residual_scan_cancel = Some(cancel);
        cx.notify();

        let (tx, rx) = mpsc::channel();
        thread::spawn(move || {
            let residuals =
                installer::uninstaller::detect_residuals_cancellable(&app_for_thread, Some(&cancel_worker));
            let _ = tx.send(residuals);
        });

        cx.spawn(async move |this, cx| loop {
            cx.background_executor()
                .timer(Duration::from_millis(35))
                .await;
            match rx.try_recv() {
                Ok(residuals) => {
                    let _ = this.update(cx, |this, cx| {
                        if this
                            .uninstall_target
                            .as_ref()
                            .is_some_and(|a| a.id == app_id)
                        {
                            this.residual_scan_loading = false;
                            // Select all discovered residuals by default for clean uninstalls
                            // (user can uncheck ~/.config folders individually).
                            let indices: HashSet<usize> = (0..residuals.targets.len()).collect();
                            this.selected_residual_indices = indices;
                            this.uninstall_residuals = Some(residuals);
                            cx.notify();
                        }
                    });
                    break;
                }
                Err(mpsc::TryRecvError::Disconnected) => {
                    let _ = this.update(cx, |this, cx| {
                        if this
                            .uninstall_target
                            .as_ref()
                            .is_some_and(|a| a.id == app_id)
                        {
                            this.residual_scan_loading = false;
                            cx.notify();
                        }
                    });
                    break;
                }
                Err(mpsc::TryRecvError::Empty) => {}
            }
        })
        .detach();
    }

    pub(super) fn close_uninstall_modal(&mut self, cx: &mut Context<Self>) {
        if let Some(prev) = self.residual_scan_cancel.take() {
            prev.store(true, Ordering::Relaxed);
        }
        if self.uninstall_target.is_some() {
            self.uninstall_target = None;
            self.uninstall_residuals = None;
            self.selected_residual_indices.clear();
            self.residual_scan_loading = false;
            cx.notify();
        }
    }

    pub(super) fn execute_deep_uninstall(&mut self, purge_residuals: bool, cx: &mut Context<Self>) {
        let Some(app) = self.uninstall_target.clone() else {
            return;
        };
        let app_name = app.name.clone();
        let app_id = app.id.clone();

        let paths: Vec<PathBuf> = if purge_residuals {
            self.uninstall_residuals
                .as_ref()
                .map(|r| {
                    r.targets
                        .iter()
                        .enumerate()
                        .filter(|(i, _)| self.selected_residual_indices.contains(i))
                        .map(|(_, t)| t.path.clone())
                        .collect()
                })
                .unwrap_or_default()
        } else {
            Vec::new()
        };

        self.spawn_job(
            JobKind::UninstallApp(app_name.clone()),
            format!("Uninstalling {app_name}"),
            move |cancel, tx| {
                let res = installer::uninstaller::uninstall_with_residuals_cancellable(
                    &app,
                    &paths,
                    Some(&cancel),
                    &mut |step| {
                        let _ = tx.send(JobEvent::Progress(ProgressSnapshot {
                            label: format!("Uninstalling {}", app.name),
                            detail: step.to_string(),
                            fraction: None,
                        }));
                    },
                );
                let _ = tx.send(JobEvent::Done(res));
            },
            move |this, res, cx| match res {
                Ok(freed) => {
                    this.close_uninstall_modal(cx);
                    if this.selected_app.as_ref().is_some_and(|a| a.id == app_id) {
                        this.close_app_details(cx);
                    }
                    let msg = if freed > 0 {
                        format!("Removed {app_name} and freed {}", format_file_size(freed))
                    } else {
                        format!("Removed {app_name}")
                    };
                    this.show_toast(msg, false, cx);
                    this.refresh_apps_silent(cx);
                }
                Err(e) => {
                    this.show_toast(format!("Uninstall failed: {e}"), true, cx);
                }
            },
            cx,
        );
    }

    fn install_current_candidate(&mut self, cx: &mut Context<Self>) {
        let Some(cand) = self.selected_candidate.clone() else {
            return;
        };
        let name = cand.suggested_name.clone();

        self.spawn_job(
            JobKind::InstallCandidate,
            format!("Installing {name}"),
            move |cancel, tx| {
                let res = installer::install_candidate_with_progress(&cand, Some(&cancel), |step| {
                    let _ = tx.send(JobEvent::Progress(ProgressSnapshot {
                        label: format!("Installing {name}"),
                        detail: step.to_string(),
                        fraction: None,
                    }));
                });
                let _ = tx.send(JobEvent::Done(res));
            },
            |this, res, cx| match res {
                Ok(app) => {
                    this.selected_candidate = None;
                    this.show_toast(format!("Installed {}", app.name), false, cx);
                    this.refresh_apps_silent(cx);
                }
                Err(e) => {
                    this.show_toast(format!("Install failed: {e}"), true, cx);
                }
            },
            cx,
        );
    }

    fn run_store_search(&mut self, query: String, cx: &mut Context<Self>) {
        let trimmed = query.trim().to_string();
        if trimmed.is_empty() {
            self.store_last_query.clear();
            self.store_packages = store::get_featured_store_packages();
            cx.notify();
            return;
        }
        self.store_last_query = trimmed.clone();

        self.spawn_job(
            JobKind::StoreSearch,
            format!("Searching \"{trimmed}\""),
            move |cancel, tx| {
                let pkgs = store::search_store(&trimmed, Some(&cancel));
                let cancelled = cancel.load(Ordering::Relaxed);
                let _ = tx.send(JobEvent::Done((cancelled, pkgs)));
            },
            |this, (cancelled, pkgs), cx| {
                if !cancelled {
                    this.store_packages = pkgs;
                    cx.notify();
                }
            },
            cx,
        );
    }

    pub(super) fn open_pkgbuild_sheet(&mut self, pkg_name: String, cx: &mut Context<Self>) {
        self.pkgbuild_target = Some(pkg_name.clone());
        self.pkgbuild_loading = true;
        self.pkgbuild_content = None;
        cx.notify();

        self.spawn_job(
            JobKind::FetchPkgbuild(pkg_name.clone()),
            format!("Fetching PKGBUILD for {pkg_name}"),
            move |cancel, tx| {
                let res = store::fetch_aur_pkgbuild(&pkg_name, Some(&cancel));
                let _ = tx.send(JobEvent::Done(res));
            },
            |this, res, cx| {
                this.pkgbuild_loading = false;
                match res {
                    Ok(content) => {
                        this.pkgbuild_content = Some(content);
                    }
                    Err(e) => {
                        this.pkgbuild_target = None;
                        this.show_toast(e, true, cx);
                    }
                }
                cx.notify();
            },
            cx,
        );
    }

    pub(super) fn close_pkgbuild_sheet(&mut self, cx: &mut Context<Self>) {
        if self.pkgbuild_target.is_some() {
            self.pkgbuild_target = None;
            self.pkgbuild_loading = false;
            self.pkgbuild_content = None;
            cx.notify();
        }
    }

    fn install_from_repo_url(&mut self, cx: &mut Context<Self>) {
        let raw = self.repo_url_field.read(cx).text().trim().to_string();
        if raw.is_empty() {
            self.show_toast("Paste a GitHub/GitLab repository URL or owner/repo", true, cx);
            return;
        }
        self.spawn_job(
            JobKind::InstallRepoUrl,
            format!("Installing from {raw}"),
            move |cancel, tx| {
                let res = release_updater::install_from_repo_url(&raw, Some(&cancel), |snap| {
                    let _ = tx.send(JobEvent::Progress(snap));
                });
                let _ = tx.send(JobEvent::Done(res));
            },
            |this, res, cx| match res {
                Ok(app) => {
                    this.repo_url_field.update(cx, |f, cx| f.set_text("", cx));
                    this.show_toast(
                        format!(
                            "Installed {} with release tracking & SHA256 check",
                            app.name
                        ),
                        false,
                        cx,
                    );
                    this.refresh_apps_silent(cx);
                }
                Err(e) => this.show_toast(e, true, cx),
            },
            cx,
        );
    }

    fn install_from_store(&mut self, pkg: StorePackage, cx: &mut Context<Self>) {
        let pkg_name = pkg.name.clone();
        let pkg_name_job = pkg_name.clone();
        let pkg_id = pkg.id.clone();

        self.spawn_job(
            JobKind::StoreInstall(pkg_id.clone()),
            format!("Installing {pkg_name}"),
            move |cancel, tx| {
                let res = store::install_store_package_with_progress(&pkg, Some(&cancel), |line| {
                    let _ = tx.send(JobEvent::Progress(ProgressSnapshot {
                        label: format!("Installing {pkg_name_job}"),
                        detail: line.to_string(),
                        fraction: None,
                    }));
                });
                let _ = tx.send(JobEvent::Done(res));
            },
            move |this, res, cx| match res {
                Ok(()) => {
                    for p in &mut this.store_packages {
                        if p.id == pkg_id {
                            p.is_installed = true;
                        }
                    }
                    this.show_toast(format!("Installed {pkg_name}"), false, cx);
                    this.refresh_apps_silent(cx);
                }
                Err(e) => {
                    this.show_toast(e, true, cx);
                }
            },
            cx,
        );
    }

    fn export_machine_backup(&mut self, cx: &mut Context<Self>) {
        let Some(home) = dirs::home_dir() else {
            self.show_toast("Could not locate home directory", true, cx);
            return;
        };
        let dest = home.join("installxs-backup.json");

        self.spawn_job(
            JobKind::BackupExport,
            "Exporting backup bundle",
            move |_, tx| {
                let res = backup::export_backup_to_file(&dest);
                let _ = tx.send(JobEvent::Done(res));
            },
            |this, res, cx| match res {
                Ok(p) => {
                    let msg = format!("Saved to {}", p.display());
                    this.backup_status = Some(msg.clone());
                    this.show_toast(msg, false, cx);
                }
                Err(e) => {
                    this.backup_status = Some(format!("Failed: {e}"));
                    this.show_toast(e, true, cx);
                }
            },
            cx,
        );
    }

    fn refresh_desktop_database(&mut self, cx: &mut Context<Self>) {
        let dir = db::user_applications_dir();
        self.spawn_job(
            JobKind::DesktopDbRefresh,
            "Refreshing desktop launcher cache",
            move |cancel, tx| {
                let mut cmd = Command::new("update-desktop-database");
                cmd.arg(dir);
                let res = crate::runner::run_output(&mut cmd, Some(&cancel), Duration::from_secs(15))
                    .map(|_| ());
                let _ = tx.send(JobEvent::Done(res));
            },
            |this, res, cx| match res {
                Ok(()) => this.show_toast("Desktop launcher database refreshed", false, cx),
                Err(e) => this.show_toast(format!("Refresh failed: {e}"), true, cx),
            },
            cx,
        );
    }

    fn pick_file(&mut self, cx: &mut Context<Self>) {
        self.spawn_job(
            JobKind::FilePicker,
            "Choosing package file",
            |_, tx| {
                let picked = rfd::FileDialog::new()
                    .set_title("Select Package (.AppImage, .tar, .zip, .deb, .rpm, .pkg.tar.zst)")
                    .add_filter(
                        "Linux App Packages",
                        &[
                            "AppImage", "tar.gz", "tgz", "tar.xz", "txz", "tar.zst", "zst",
                            "zip", "deb", "rpm", "bin", "desktop",
                        ],
                    )
                    .pick_file();
                let res = picked.map(|p| installer::detect_candidate(&p));
                let _ = tx.send(JobEvent::Done(res));
            },
            |this, res, cx| match res {
                Some(Ok(cand)) => {
                    this.active_tab = NavTab::DropInstall;
                    this.selected_candidate = Some(cand);
                    cx.notify();
                }
                Some(Err(e)) => this.show_toast(e, true, cx),
                None => {}
            },
            cx,
        );
    }

    fn handle_file_drop(&mut self, paths: &ExternalPaths, cx: &mut Context<Self>) {
        if let Some(path) = paths.paths().first() {
            match installer::detect_candidate(path) {
                Ok(cand) => {
                    self.active_tab = NavTab::DropInstall;
                    self.selected_candidate = Some(cand);
                    cx.notify();
                }
                Err(e) => self.show_toast(e, true, cx),
            }
        }
    }

    fn save_ui_prefs(&self) {
        let mut pinned: Vec<String> = self.pinned_ids.iter().cloned().collect();
        pinned.sort();
        let _ = db::save_ui_prefs(&UiPrefs {
            dark_mode: self.dark_mode,
            accent_seed: self.accent_seed,
            theme_style: self.theme_style,
            pinned_ids: pinned,
            preferred_aur_helper: self.preferred_aur_helper.clone(),
        });
    }

    fn apply_theme_prefs(&mut self, cx: &mut Context<Self>) {
        Theme::set_scheme(
            scheme_for_prefs(self.dark_mode, self.accent_seed, self.theme_style),
            self.dark_mode,
            cx,
        );
        self.save_ui_prefs();
        self.sync_list_state(true);
        cx.notify();
    }

    fn toggle_theme(&mut self, cx: &mut Context<Self>) {
        self.set_dark_mode(!self.dark_mode, cx);
    }

    fn set_dark_mode(&mut self, dark: bool, cx: &mut Context<Self>) {
        if self.dark_mode == dark {
            return;
        }
        self.dark_mode = dark;
        self.apply_theme_prefs(cx);
    }

    fn set_accent_swatch(&mut self, color: gpui::Hsla, cx: &mut Context<Self>) {
        let target = gpui::Rgba::from(color);
        let mut best_idx = 0usize;
        let mut best_dist = f32::MAX;
        for (i, swatch) in accent_swatch_colors().into_iter().enumerate() {
            let sw = gpui::Rgba::from(swatch);
            let d = (sw.r - target.r).abs() + (sw.g - target.g).abs() + (sw.b - target.b).abs();
            if d < best_dist {
                best_dist = d;
                best_idx = i;
            }
        }
        let next_seed = ACCENT_PRESETS[best_idx];
        if self.accent_seed != next_seed {
            self.accent_seed = next_seed;
            self.apply_theme_prefs(cx);
        }
    }

    fn set_custom_accent_color(&mut self, color: gpui::Hsla, cx: &mut Context<Self>) {
        let hex = hsla_to_hex(color);
        if self.accent_seed != Some(hex) {
            self.accent_seed = Some(hex);
            self.apply_theme_prefs(cx);
        }
    }

    fn set_theme_style(&mut self, style: ThemeStyle, cx: &mut Context<Self>) {
        if self.theme_style != style {
            self.theme_style = style;
            self.apply_theme_prefs(cx);
        }
    }

    fn set_aur_helper(&mut self, helper: Option<String>, cx: &mut Context<Self>) {
        if self.preferred_aur_helper != helper {
            self.preferred_aur_helper = helper;
            self.save_ui_prefs();
            cx.notify();
        }
    }

    fn toggle_update_timer(&mut self, enabled: bool, cx: &mut Context<Self>) {
        self.timer_enabled = enabled;
        cx.notify();
        let (tx, rx) = mpsc::channel();
        thread::spawn(move || {
            let res = distro::set_update_timer_enabled(enabled);
            let health = distro::check_health_status();
            let _ = tx.send((res, health));
        });
        cx.spawn(async move |this, cx| loop {
            cx.background_executor()
                .timer(Duration::from_millis(25))
                .await;
            if let Ok((res, health)) = rx.try_recv() {
                let _ = this.update(cx, |this, cx| {
                    this.timer_enabled = health.timer_enabled;
                    this.health_status = Some(health);
                    match res {
                        Ok(()) => this.show_toast(
                            if enabled {
                                "Enabled 6-hour background update notifier"
                            } else {
                                "Disabled background update notifier"
                            },
                            false,
                            cx,
                        ),
                        Err(e) => {
                            this.timer_enabled = !enabled;
                            this.show_toast(e, true, cx);
                        }
                    }
                    cx.notify();
                });
                break;
            }
        })
        .detach();
    }

    fn unlock_pacman_db(&mut self, cx: &mut Context<Self>) {
        let (tx, rx) = mpsc::channel();
        thread::spawn(move || {
            let res = distro::clear_stale_pacman_lock();
            let health = distro::check_health_status();
            let _ = tx.send((res, health));
        });
        cx.spawn(async move |this, cx| loop {
            cx.background_executor()
                .timer(Duration::from_millis(35))
                .await;
            if let Ok((res, health)) = rx.try_recv() {
                let _ = this.update(cx, |this, cx| {
                    this.health_status = Some(health);
                    match res {
                        Ok(()) => this.show_toast("Cleared stale Pacman db.lck", false, cx),
                        Err(e) => this.show_toast(e, true, cx),
                    }
                    cx.notify();
                });
                break;
            }
        })
        .detach();
    }

    fn open_command_palette(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let mut cmds = Vec::new();
        let mut actions = Vec::new();

        let static_entries = [
            ("blocks", "Go to Applications", "View", PaletteAction::SwitchTab(NavTab::Apps, FilterChip::All)),
            ("refresh", "Go to Updates", "View", PaletteAction::SwitchTab(NavTab::Updates, FilterChip::All)),
            ("spark", "Go to Discover (Store)", "View", PaletteAction::SwitchTab(NavTab::Discover, FilterChip::All)),
            ("import", "Go to Drop & Install", "View", PaletteAction::SwitchTab(NavTab::DropInstall, FilterChip::All)),
            ("gear", "Go to Settings", "View", PaletteAction::SwitchTab(NavTab::Settings, FilterChip::All)),
            ("refresh", "Check for system & release updates", "Action", PaletteAction::CheckUpdates),
            ("folder-open", "Install package file…", "Action", PaletteAction::ChoosePackage),
            ("trash", "Open System Cache & Orphan Sweeper", "Maintenance", PaletteAction::OpenCleaner),
            ("export", "Export backup bundle (~/installxs-backup.json)", "Backup", PaletteAction::ExportBackup),
            ("import", "Restore from backup JSON…", "Backup", PaletteAction::OpenRestore),
            ("terminal", "View live task output logs", "Logs", PaletteAction::OpenLogs),
            ("palette", "Toggle Dark / Light theme", "Theme", PaletteAction::ToggleTheme),
        ];

        for (icon, label, hint, action) in static_entries {
            cmds.push(PaletteCommand::new(icon, label).hint(hint));
            actions.push(action);
        }

        for app in &self.apps {
            cmds.push(PaletteCommand::new("box", app.name.clone()).hint(app.source.label()));
            actions.push(PaletteAction::OpenApp(app.clone()));
        }

        self.palette_actions = actions;
        self.palette.update(cx, |p, cx| {
            p.set_commands(cmds, cx);
            p.reset(cx);
        });
        self.palette_open = true;
        self.palette.read(cx).focus(window, cx);
        cx.notify();
    }

    fn run_palette_action(&mut self, idx: usize, cx: &mut Context<Self>) {
        let Some(action) = self.palette_actions.get(idx).cloned() else {
            return;
        };
        match action {
            PaletteAction::SwitchTab(tab, filter) => self.switch_nav(tab, filter, cx),
            PaletteAction::CheckUpdates => {
                self.switch_nav(NavTab::Updates, FilterChip::All, cx);
                self.check_updates(cx);
            }
            PaletteAction::ToggleTheme => self.toggle_theme(cx),
            PaletteAction::ChoosePackage => self.pick_file(cx),
            PaletteAction::ExportBackup => self.export_machine_backup(cx),
            PaletteAction::OpenRestore => self.pick_restore_file(cx),
            PaletteAction::OpenCleaner => self.open_cleaner_modal(cx),
            PaletteAction::OpenLogs => {
                self.log_sheet_open = true;
                cx.notify();
            }
            PaletteAction::OpenApp(app) => self.open_app_details(app, cx),
        }
    }

    fn pick_restore_file(&mut self, cx: &mut Context<Self>) {
        let default_dir = dirs::home_dir();
        self.spawn_job(
            JobKind::PlanRestore,
            "Scanning backup bundle",
            move |_, tx| {
                let mut dlg = rfd::FileDialog::new()
                    .set_title("Select InstallXS Backup Bundle (.json)")
                    .add_filter("InstallXS Backup", &["json"]);
                if let Some(dir) = default_dir {
                    dlg = dlg.set_directory(dir);
                }
                let picked = dlg.pick_file();
                let res = picked.map(|p| backup::load_and_plan_restore(&p));
                let _ = tx.send(JobEvent::Done(res));
            },
            |this, res, cx| match res {
                Some(Ok(plan)) => {
                    this.restore_include_system = !plan.missing_system.is_empty();
                    this.restore_include_aur = !plan.missing_aur.is_empty();
                    this.restore_include_flatpak = !plan.missing_flatpaks.is_empty();
                    this.restore_plan = Some(plan);
                    cx.notify();
                }
                Some(Err(e)) => this.show_toast(e, true, cx),
                None => {}
            },
            cx,
        );
    }

    pub(super) fn close_restore_modal(&mut self, cx: &mut Context<Self>) {
        if self.restore_plan.is_some() {
            self.restore_plan = None;
            cx.notify();
        }
    }

    pub(super) fn execute_restore(&mut self, cx: &mut Context<Self>) {
        let Some(plan) = self.restore_plan.clone() else {
            return;
        };
        let inc_sys = self.restore_include_system;
        let inc_aur = self.restore_include_aur;
        let inc_flat = self.restore_include_flatpak;

        self.spawn_job(
            JobKind::RestoreBackup,
            "Restoring packages from backup",
            move |cancel, tx| {
                let res = backup::execute_restore_plan(
                    &plan,
                    inc_sys,
                    inc_aur,
                    inc_flat,
                    Some(&cancel),
                    |snap| {
                        let _ = tx.send(JobEvent::Progress(snap));
                    },
                );
                let _ = tx.send(JobEvent::Done(res));
            },
            |this, res, cx| match res {
                Ok(n) => {
                    this.restore_plan = None;
                    this.show_toast(format!("Restored {n} package(s) from backup"), false, cx);
                    this.refresh_apps_silent(cx);
                }
                Err(e) => {
                    this.show_toast(format!("Restore failed: {e}"), true, cx);
                }
            },
            cx,
        );
    }

    pub(super) fn open_cleaner_modal(&mut self, cx: &mut Context<Self>) {
        if let Some(prev) = self.cleaner_cancel.take() {
            prev.store(true, Ordering::Relaxed);
        }
        let apps_snapshot = self.apps.clone();
        let cancel = Arc::new(AtomicBool::new(false));
        let cancel_worker = cancel.clone();

        self.cleaner_open = true;
        self.cleaner_loading = true;
        self.cleaner_targets.clear();
        self.selected_cleaner_indices.clear();
        self.cleaner_cancel = Some(cancel);
        cx.notify();

        let (tx, rx) = mpsc::channel();
        thread::spawn(move || {
            let hits = cleaner::scan_system_cleanup(&apps_snapshot, Some(&cancel_worker));
            let _ = tx.send(hits);
        });

        cx.spawn(async move |this, cx| loop {
            cx.background_executor()
                .timer(Duration::from_millis(35))
                .await;
            match rx.try_recv() {
                Ok(targets) => {
                    let _ = this.update(cx, |this, cx| {
                        if this.cleaner_open {
                            this.cleaner_loading = false;
                            this.selected_cleaner_indices = (0..targets.len()).collect();
                            this.cleaner_targets = targets;
                            cx.notify();
                        }
                    });
                    break;
                }
                Err(mpsc::TryRecvError::Disconnected) => {
                    let _ = this.update(cx, |this, cx| {
                        if this.cleaner_open {
                            this.cleaner_loading = false;
                            cx.notify();
                        }
                    });
                    break;
                }
                Err(mpsc::TryRecvError::Empty) => {}
            }
        })
        .detach();
    }

    pub(super) fn close_cleaner_modal(&mut self, cx: &mut Context<Self>) {
        if let Some(prev) = self.cleaner_cancel.take() {
            prev.store(true, Ordering::Relaxed);
        }
        if self.cleaner_open {
            self.cleaner_open = false;
            self.cleaner_loading = false;
            cx.notify();
        }
    }

    pub(super) fn execute_system_cleanup(&mut self, cx: &mut Context<Self>) {
        let targets: Vec<CleanTarget> = self
            .cleaner_targets
            .iter()
            .enumerate()
            .filter(|(i, _)| self.selected_cleaner_indices.contains(i))
            .map(|(_, t)| t.clone())
            .collect();
        if targets.is_empty() {
            return;
        }

        self.spawn_job(
            JobKind::CleanSystem,
            "Cleaning caches and orphans",
            move |cancel, tx| {
                let res = cleaner::execute_cleanup(&targets, Some(&cancel), |snap| {
                    let _ = tx.send(JobEvent::Progress(snap));
                });
                let _ = tx.send(JobEvent::Done(res));
            },
            |this, res, cx| match res {
                Ok(freed) => {
                    this.show_toast(
                        format!("Reclaimed {}", format_file_size(freed)),
                        false,
                        cx,
                    );
                    this.open_cleaner_modal(cx);
                }
                Err(e) => {
                    this.show_toast(format!("Cleanup stopped: {e}"), true, cx);
                }
            },
            cx,
        );
    }

    pub(super) fn launch_app(&self, app: &InstalledApp) {
        if let Some(ref exec) = app.exec {
            let cmd_clean = exec
                .split_whitespace()
                .filter(|part| !part.starts_with('%'))
                .collect::<Vec<_>>()
                .join(" ");
            if !cmd_clean.is_empty() {
                let _ = Command::new("sh")
                    .arg("-c")
                    .arg(format!("nohup {} >/dev/null 2>&1 &", cmd_clean))
                    .spawn();
                return;
            }
        }
        if let Some(ref desktop) = app.desktop_file {
            if let Some(stem) = desktop.file_stem().and_then(|s| s.to_str()) {
                let _ = Command::new("gtk-launch").arg(stem).spawn();
            }
        }
    }

    pub(super) fn reveal_folder(&self, app: &InstalledApp) {
        let target = app
            .install_path
            .as_ref()
            .or(app.desktop_file.as_ref())
            .and_then(|p| if p.is_dir() { Some(p.as_path()) } else { p.parent() });
        if let Some(dir) = target {
            let _ = Command::new("xdg-open").arg(dir).spawn();
        }
    }

    fn render_sidebar(&self, cx: &mut Context<Self>, s: Scheme) -> impl IntoElement {
        let d = distro::detect_distro();
        let c = self.source_counts;
        let is_apps_tab = self.active_tab == NavTab::Apps;
        let is_drop = self.active_tab == NavTab::DropInstall;
        let upd_meta = if self.update_counts.all > 0 {
            Some(self.update_counts.all.to_string())
        } else {
            None
        };
        let discover_badge = if d.pm == PackageManagerKind::Pacman || !d.aur_helpers.is_empty() {
            "AUR+"
        } else if d.has_flatpak {
            "Hub"
        } else {
            "Store"
        };

        let mut source_items: Vec<(&'static str, &'static str, &'static str, FilterChip, usize)> = Vec::new();
        if d.pm != PackageManagerKind::Universal || c.system > 0 {
            source_items.push(("src_system", d.pm.label(), "box", FilterChip::System, c.system));
        }
        if d.pm == PackageManagerKind::Pacman || !d.aur_helpers.is_empty() || c.aur > 0 {
            source_items.push(("src_aur", "AUR", "branch", FilterChip::Aur, c.aur));
        }
        source_items.push(("src_appimage", "AppImage", "layers", FilterChip::AppImage, c.appimage));
        if d.has_flatpak || c.flatpak > 0 {
            source_items.push(("src_flatpak", "Flatpak", "shield", FilterChip::Flatpak, c.flatpak));
        }
        if d.has_snap || c.snap > 0 {
            source_items.push(("src_snap", "Snap", "spark", FilterChip::Snap, c.snap));
        }
        source_items.push(("src_local", "Local", "folder", FilterChip::Local, c.local));

        div()
            .w(px(236.))
            .h_full()
            .flex_shrink_0()
            .bg(s.surface_container_low)
            .border_r_1()
            .border_color(s.outline_variant)
            .px_3()
            .py_3p5()
            .flex()
            .flex_col()
            .justify_between()
            .child(
                div()
                    .flex()
                    .flex_col()
                    .gap_4()
                    // App identity header
                    .child(
                        div()
                            .px_2()
                            .py_1()
                            .flex()
                            .items_center()
                            .gap_2p5()
                            .child(
                                Shape::new(ShapeName::Cookie7)
                                    .size(px(36.))
                                    .color(s.primary_container)
                                    .child(
                                        Icon::new("layers")
                                            .size(px(17.))
                                            .color(s.on_primary_container),
                                    ),
                            )
                            .child(
                                div()
                                    .flex()
                                    .flex_col()
                                    .child(
                                        div()
                                            .font_weight(FontWeight::BOLD)
                                            .text_size(px(15.))
                                            .text_color(s.on_surface)
                                            .child("InstallXS"),
                                    )
                                    .child(
                                        div()
                                            .truncate()
                                            .text_size(px(11.))
                                            .text_color(s.on_surface_variant)
                                            .child(d.hub_subtitle()),
                                    ),
                            ),
                    )
                    // Primary views
                    .child(
                        div()
                            .flex()
                            .flex_col()
                            .gap_1()
                            .child(
                                NavItem::new("nav_apps", "Applications")
                                    .icon("blocks")
                                    .meta(c.total.to_string())
                                    .selected(is_apps_tab && self.active_filter == FilterChip::All)
                                    .on_click(cx.listener(|this, _, _, cx| {
                                        this.switch_nav(NavTab::Apps, FilterChip::All, cx);
                                    })),
                            )
                            .child(
                                NavItem::new("nav_managed", "Managed")
                                    .icon("check")
                                    .meta(c.managed.to_string())
                                    .selected(
                                        self.active_tab == NavTab::Managed
                                            || (is_apps_tab
                                                && self.active_filter == FilterChip::Managed),
                                    )
                                    .on_click(cx.listener(|this, _, _, cx| {
                                        this.switch_nav(NavTab::Managed, FilterChip::Managed, cx);
                                    })),
                            )
                            .child({
                                let mut item = NavItem::new("nav_updates", "Updates")
                                    .icon("refresh")
                                    .selected(self.active_tab == NavTab::Updates)
                                    .on_click(cx.listener(|this, _, _, cx| {
                                        this.switch_nav(NavTab::Updates, FilterChip::All, cx);
                                    }));
                                if let Some(m) = upd_meta {
                                    item = item.trailing(Badge::new(m).strong(Tone::Tertiary));
                                }
                                item
                            })
                            .child(
                                NavItem::new("nav_discover", "Discover")
                                    .icon("spark")
                                    .meta(discover_badge)
                                    .selected(self.active_tab == NavTab::Discover)
                                    .on_click(cx.listener(|this, _, _, cx| {
                                        this.switch_nav(NavTab::Discover, FilterChip::All, cx);
                                    })),
                            ),
                    )
                    // Source quick filters
                    .child(
                        div()
                            .flex()
                            .flex_col()
                            .gap_1()
                            .child(
                                div()
                                    .px_3()
                                    .pb_1()
                                    .text_size(px(11.))
                                    .font_weight(FontWeight::SEMIBOLD)
                                    .text_color(s.on_surface_variant)
                                    .child("Sources"),
                            )
                            .children(source_items.into_iter().map(|(id, label, icon, filter, count)| {
                                NavItem::new(id, label)
                                    .icon(icon)
                                    .meta(count.to_string())
                                    .dense(true)
                                    .selected(is_apps_tab && self.active_filter == filter)
                                    .on_click(cx.listener(move |this, _, _, cx| {
                                        this.switch_nav(NavTab::Apps, filter, cx);
                                    }))
                            })),
                    ),
            )
            // Bottom CTA + Settings
            .child(
                div()
                    .flex()
                    .flex_col()
                    .gap_2p5()
                    .child(Divider::horizontal().inset(DividerInset::Middle))
                    .child(
                        Button::new("nav_drop_install", "Drop & Install")
                            .filled()
                            .m3_size(M3ButtonSize::S)
                            .icon("import")
                            .full_width(true)
                            .selected(is_drop)
                            .on_click(cx.listener(|this, _, _, cx| {
                                this.switch_nav(NavTab::DropInstall, FilterChip::All, cx);
                            })),
                    )
                    .child(
                        NavItem::new("nav_settings", "Settings")
                            .icon("gear")
                            .selected(self.active_tab == NavTab::Settings)
                            .on_click(cx.listener(|this, _, _, cx| {
                                this.switch_nav(NavTab::Settings, FilterChip::All, cx);
                            })),
                    ),
            )
    }

    fn render_header(&self, cx: &mut Context<Self>, s: Scheme) -> impl IntoElement {
        let has_query = !self.search_query.is_empty();
        let is_discover = self.active_tab == NavTab::Discover;

        div()
            .w_full()
            .flex_shrink_0()
            .bg(s.surface)
            .flex()
            .flex_col()
            .child(
                div()
                    .w_full()
                    .h(px(60.))
                    .px_6()
                    .flex()
                    .items_center()
                    .justify_between()
                    .gap_4()
                    // Search input pill
                    .child(
                        div()
                            .flex_1()
                            .max_w(px(460.))
                            .h(px(38.))
                            .px_3p5()
                            .rounded_full()
                            .bg(s.surface_container_high)
                            .border_1()
                            .border_color(s.outline_variant)
                            .flex()
                            .items_center()
                            .gap_2()
                            .child(Icon::new("search").size(px(16.)).color(s.on_surface_variant))
                            .child(div().flex_1().min_w_0().child(self.search_field.clone()))
                            .when(is_discover && has_query, |pill| {
                                let q = self.search_query.clone();
                                pill.child(
                                    Button::new("header_discover_go", "Search")
                                        .tonal()
                                        .size(ButtonSize::Tiny)
                                        .on_click(cx.listener(move |this, _, _, cx| {
                                            this.run_store_search(q.clone(), cx);
                                        })),
                                )
                            })
                            .when(has_query, |pill| {
                                pill.child(
                                    IconButton::new("header_search_clear", "x")
                                        .size(px(26.))
                                        .tooltip("Clear search")
                                        .on_click(cx.listener(|this, _, _, cx| {
                                            this.clear_search(cx);
                                        })),
                                )
                            }),
                    )
                    // Right status & utility buttons
                    .child(
                        div()
                            .flex()
                            .items_center()
                            .gap_2()
                            .when_some(self.active_job.as_ref(), |row, job| {
                                let pct = job
                                    .progress
                                    .fraction
                                    .map(|f| format!(" · {}%", (f.clamp(0.0, 1.0) * 100.0) as u32))
                                    .unwrap_or_default();
                                let spinner = if job.progress.fraction.is_some() {
                                    WavyCircularProgress::new("hdr_job_spin", job.progress.fraction)
                                        .size(px(16.))
                                        .stroke(2.0)
                                        .into_any_element()
                                } else {
                                    LoadingIndicator::new()
                                        .size(px(18.))
                                        .into_any_element()
                                };
                                row.child(
                                    div()
                                        .id("hdr_active_job_pill")
                                        .px_3()
                                        .h(px(32.))
                                        .rounded_full()
                                        .bg(s.secondary_container)
                                        .hover(|h| h.bg(s.surface_container_highest))
                                        .cursor_pointer()
                                        .on_click(cx.listener(|this, _, _, cx| {
                                            this.log_sheet_open = true;
                                            cx.notify();
                                        }))
                                        .flex()
                                        .items_center()
                                        .gap_2()
                                        .child(spinner)
                                        .child(
                                            div()
                                                .max_w(px(210.))
                                                .truncate()
                                                .text_size(px(12.))
                                                .font_weight(FontWeight::MEDIUM)
                                                .text_color(s.on_secondary_container)
                                                .child(format!("{}{pct}", job.progress.label)),
                                        )
                                        .child(
                                            IconButton::new("hdr_cancel_job", "x")
                                                .size(px(22.))
                                                .tooltip("Cancel active task")
                                                .on_click(cx.listener(|this, _, _, cx| {
                                                    cx.stop_propagation();
                                                    this.cancel_active_job(cx);
                                                })),
                                        ),
                                )
                            })
                            .child(
                                Button::new("hdr_palette_btn", "Ctrl+K")
                                    .outlined()
                                    .size(ButtonSize::Tiny)
                                    .icon("search")
                                    .tooltip("Open Command Palette (Ctrl+K)")
                                    .on_click(cx.listener(|this, _, window, cx| {
                                        this.open_command_palette(window, cx);
                                    })),
                            )
                            .child(
                                IconButton::new("hdr_logs_btn", "terminal")
                                    .tooltip("View task logs")
                                    .selected(self.log_sheet_open)
                                    .on_click(cx.listener(|this, _, _, cx| {
                                        this.log_sheet_open = !this.log_sheet_open;
                                        cx.notify();
                                    })),
                            )
                            .child(
                                IconButton::new("hdr_refresh_btn", "refresh")
                                    .tooltip("Refresh installed apps")
                                    .on_click(cx.listener(|this, _, _, cx| {
                                        this.refresh_apps(cx);
                                    })),
                            )
                            .child(
                                IconButton::new(
                                    "hdr_theme_btn",
                                    if self.dark_mode { "sun" } else { "moon" },
                                )
                                .tooltip(if self.dark_mode {
                                    "Switch to Light mode"
                                } else {
                                    "Switch to Dark mode"
                                })
                                .on_click(cx.listener(|this, _, _, cx| {
                                    this.toggle_theme(cx);
                                })),
                            ),
                    ),
            )
            .child(Divider::horizontal())
    }

    fn render_hero_banner(&self, cx: &mut Context<Self>, s: Scheme) -> impl IntoElement {
        let d = distro::detect_distro();
        let wave_path = PathBuf::from(format!("{}/assets/hero_wave.png", env!("CARGO_MANIFEST_DIR")));
        let is_dark = s.surface.l < 0.4;
        let mask_color = gpui_m3::theme::mix(
            s.surface_container_high,
            s.primary_container,
            if is_dark { 0.50 } else { 0.56 },
        );
        let mut sources_desc: Vec<&str> = Vec::new();
        if d.pm != PackageManagerKind::Universal {
            sources_desc.push(d.pm.label());
        }
        if !d.aur_helpers.is_empty() {
            sources_desc.push("AUR");
        }
        if d.has_flatpak {
            sources_desc.push("Flatpak");
        }
        if d.has_snap {
            sources_desc.push("Snap");
        }
        sources_desc.push("AppImage & local launchers");

        div()
            .w_full()
            .pb_4()
            .child(
                div()
                    .relative()
                    .w_full()
                    .min_h(px(136.))
                    .rounded(px(28.))
                    .overflow_hidden()
                    .bg(hero_banner_bg(&s))
                    .border_1()
                    .border_color(alpha(s.primary, 0.24))
                    // Expressive M3 decorative floating shapes
                    .child(
                        div()
                            .absolute()
                            .right(px(220.))
                            .top(px(-26.))
                            .child(
                                Shape::new(ShapeName::Cookie9)
                                    .size(px(130.))
                                    .drift(5., 11.)
                                    .color(alpha(s.primary, 0.08)),
                            ),
                    )
                    .child(
                        div()
                            .absolute()
                            .right(px(90.))
                            .bottom(px(-30.))
                            .child(
                                Shape::new(ShapeName::Flower)
                                    .size(px(96.))
                                    .drift(4., 13.)
                                    .color(alpha(s.primary, 0.06)),
                            ),
                    )
                    // Smoothly blended right wave artwork
                    .when(wave_path.exists(), |card| {
                        card.child(
                            div()
                                .absolute()
                                .right_0()
                                .top_0()
                                .bottom_0()
                                .w(px(460.))
                                .opacity(if is_dark { 0.85 } else { 0.24 })
                                .child(
                                    img(wave_path)
                                        .w_full()
                                        .h_full()
                                        .object_fit(ObjectFit::Cover),
                                )
                                .child(
                                    div()
                                        .absolute()
                                        .inset_0()
                                        .bg(gpui::linear_gradient(
                                            90.,
                                            gpui::linear_color_stop(mask_color, 0.0),
                                            gpui::linear_color_stop(gpui::hsla(0., 0., 0., 0.), 0.65),
                                        )),
                                ),
                        )
                    })
                    .child(
                        div()
                            .relative()
                            .w_full()
                            .p_6()
                            .flex()
                            .flex_wrap()
                            .items_center()
                            .justify_between()
                            .gap_4()
                            .child(
                                div()
                                    .flex_1()
                                    .min_w(px(260.))
                                    .flex()
                                    .flex_col()
                                    .gap_1p5()
                                    .child(
                                        div()
                                            .text_size(px(11.))
                                            .font_weight(FontWeight::BOLD)
                                            .text_color(s.primary)
                                            .child(format!(
                                                "{} · UNIVERSAL APP HUB",
                                                d.os_name.to_uppercase()
                                            )),
                                    )
                                    .child(
                                        div()
                                            .text_size(px(22.))
                                            .font_weight(FontWeight::BOLD)
                                            .text_color(s.on_surface)
                                            .child("Your applications, clean and fast"),
                                    )
                                    .child(
                                        div()
                                            .text_size(px(13.))
                                            .text_color(s.on_surface_variant)
                                            .child(format!(
                                                "{} installed across {}.",
                                                self.source_counts.total,
                                                sources_desc.join(", ")
                                            )),
                                    ),
                            )
                            .child(
                                div()
                                    .flex()
                                    .items_center()
                                    .gap_2()
                                    .child(
                                        Button::new("hero_check_upd_btn", "Check updates")
                                            .tonal()
                                            .icon("refresh")
                                            .on_click(cx.listener(|this, _, _, cx| {
                                                this.switch_nav(NavTab::Updates, FilterChip::All, cx);
                                                this.check_updates(cx);
                                            })),
                                    )
                                    .child(
                                        Button::new("hero_drop_btn", "Install package")
                                            .filled()
                                            .icon("import")
                                            .on_click(cx.listener(|this, _, _, cx| {
                                                this.switch_nav(
                                                    NavTab::DropInstall,
                                                    FilterChip::All,
                                                    cx,
                                                );
                                            })),
                                    ),
                            ),
                    ),
            )
    }

    fn render_library_toolbar(&self, cx: &mut Context<Self>) -> impl IntoElement {
        let c = self.source_counts;
        let current_filter = if self.active_tab == NavTab::Managed {
            FilterChip::Managed
        } else {
            self.active_filter
        };

        let d = distro::detect_distro();
        let mut chips: Vec<(&str, FilterChip, usize)> = vec![
            ("All", FilterChip::All, c.total),
        ];
        if c.pinned > 0 || current_filter == FilterChip::Pinned {
            chips.push(("Pinned", FilterChip::Pinned, c.pinned));
        }
        chips.push(("Managed", FilterChip::Managed, c.managed));
        if d.pm != PackageManagerKind::Universal || c.system > 0 {
            chips.push((d.pm.label(), FilterChip::System, c.system));
        }
        if d.pm == PackageManagerKind::Pacman || !d.aur_helpers.is_empty() || c.aur > 0 {
            chips.push(("AUR", FilterChip::Aur, c.aur));
        }
        chips.push(("AppImage", FilterChip::AppImage, c.appimage));
        if d.has_flatpak || c.flatpak > 0 {
            chips.push(("Flatpak", FilterChip::Flatpak, c.flatpak));
        }
        if d.has_snap || c.snap > 0 {
            chips.push(("Snap", FilterChip::Snap, c.snap));
        }
        chips.push(("Local", FilterChip::Local, c.local));

        div()
            .w_full()
            .flex_shrink_0()
            .flex()
            .flex_col()
            .child(
                div()
                    .w_full()
                    .px_6()
                    .py_3()
                    .flex()
                    .flex_wrap()
                    .items_center()
                    .justify_between()
                    .gap_3()
                    .child(
                        div()
                            .flex()
                            .flex_wrap()
                            .items_center()
                            .gap_2()
                            .children(chips.into_iter().map(|(label, kind, count)| {
                                let selected = current_filter == kind;
                                Chip::new(
                                    ("lib_chip", kind as u8 as usize),
                                    format!("{label} ({count})"),
                                )
                                .filter(selected)
                                .on_click(cx.listener(move |this, _, _, cx| {
                                    let target_tab = if kind == FilterChip::Managed {
                                        NavTab::Managed
                                    } else {
                                        NavTab::Apps
                                    };
                                    this.switch_nav(target_tab, kind, cx);
                                }))
                            })),
                    )
                    .child(
                        div()
                            .flex()
                            .items_center()
                            .gap_2p5()
                            .child(
                                Button::new(
                                    "lib_sort_btn",
                                    match self.sort_mode {
                                        SortMode::Name => "Sort: Name",
                                        SortMode::Source => "Sort: Source",
                                    },
                                )
                                .text()
                                .size(ButtonSize::Small)
                                .on_click(cx.listener(|this, _, _, cx| {
                                    this.sort_mode = match this.sort_mode {
                                        SortMode::Name => SortMode::Source,
                                        SortMode::Source => SortMode::Name,
                                    };
                                    this.rebuild_filtered_apps();
                                    cx.notify();
                                })),
                            )
                            .child({
                                let view = cx.entity().downgrade();
                                SegmentedButtons::new(
                                    "lib_view_seg",
                                    [Segment::icon("blocks"), Segment::icon("files")],
                                    usize::from(self.view_mode == ViewMode::List),
                                )
                                .sliding(true)
                                .on_change(move |ix, _, cx| {
                                    let _ = view.update(cx, |this, cx| {
                                        let target =
                                            if ix == 0 { ViewMode::Grid } else { ViewMode::List };
                                        if this.view_mode != target {
                                            this.view_mode = target;
                                            this.sync_list_state(true);
                                            cx.notify();
                                        }
                                    });
                                })
                            }),
                    ),
            )
            .child(Divider::horizontal())
    }

    fn render_grid_card(&self, app_idx: usize, cx: &mut Context<Self>, s: Scheme) -> AnyElement {
        let app = &self.apps[app_idx];
        let app_for_details = app.clone();
        let app_for_launch = app.clone();
        let desc = clean_app_description(app);
        let ver_line = app
            .version
            .clone()
            .unwrap_or_else(|| "installed".to_string());
        let size_meta = app
            .installed_size
            .filter(|&sz| sz > 0)
            .map(format_file_size);
        let pinned = self.is_app_pinned(&app.id);
        let card_group: SharedString = format!("app_card_grp_{app_idx}").into();
        let pin_id = app.id.clone();
        let pin_view = cx.entity().downgrade();

        div()
            .id(("app_card", app_idx))
            .group(card_group.clone())
            .flex_1()
            .min_w_0()
            .h(px(164.))
            .p_4()
            .rounded(px(20.))
            .bg(s.surface_container_low)
            .border_1()
            .border_color(if pinned { alpha(s.primary, 0.35) } else { s.outline_variant })
            .hover(|h| h.bg(s.surface_container_high).border_color(s.outline))
            .cursor_pointer()
            .on_click(cx.listener(move |this, _, _, cx| {
                this.open_app_details(app_for_details.clone(), cx);
            }))
            .flex()
            .flex_col()
            .justify_between()
            .gap_3()
            // Top section: Icon + Name + Pin + Version + Description
            .child(
                div()
                    .flex()
                    .flex_col()
                    .gap_2()
                    .min_w_0()
                    .child(
                        div()
                            .flex()
                            .items_center()
                            .gap_3()
                            .min_w_0()
                            .child(render_app_icon_sized(app.icon.as_ref(), &app.name, &s, 42.))
                            .child(
                                div()
                                    .flex_1()
                                    .min_w_0()
                                    .flex()
                                    .flex_col()
                                    .gap_0p5()
                                    .child(
                                        div()
                                            .truncate()
                                            .font_weight(FontWeight::SEMIBOLD)
                                            .text_size(px(14.5))
                                            .text_color(s.on_surface)
                                            .child(app.name.clone()),
                                    )
                                    .child(
                                        div()
                                            .truncate()
                                            .text_size(px(11.5))
                                            .text_color(s.on_surface_variant)
                                            .child(ver_line),
                                    ),
                            )
                            .child(
                                div()
                                    .id(("card_pin_guard", app_idx))
                                    .flex_shrink_0()
                                    .on_mouse_down(MouseButton::Left, |_, _, cx| cx.stop_propagation())
                                    .on_click(|_, _, cx| cx.stop_propagation())
                                    .child(
                                        FavStar::new(("card_pin", app_idx), pinned)
                                            .hover_group(card_group)
                                            .on_toggle(move |_, _, cx| {
                                                let _ = pin_view.update(cx, |this, cx| {
                                                    this.toggle_pin_app(&pin_id, cx);
                                                });
                                            }),
                                    ),
                            ),
                    )
                    .child(
                        div()
                            .line_clamp(2)
                            .text_size(px(12.5))
                            .text_color(s.on_surface_variant)
                            .child(desc),
                    ),
            )
            // Bottom bar: Source pill + size + Open action
            .child(
                div()
                    .flex()
                    .items_center()
                    .justify_between()
                    .gap_2()
                    .child(
                        div()
                            .flex()
                            .items_center()
                            .gap_2()
                            .min_w_0()
                            .child(render_source_badge(&app.source, s))
                            .when_some(size_meta, |row, sz| {
                                row.child(
                                    div()
                                        .truncate()
                                        .text_size(px(11.))
                                        .text_color(s.on_surface_variant)
                                        .child(sz),
                                )
                            }),
                    )
                    .child(
                        div()
                            .id(("card_open_guard", app_idx))
                            .on_mouse_down(MouseButton::Left, |_, _, cx| cx.stop_propagation())
                            .on_click(|_, _, cx| cx.stop_propagation())
                            .child(
                                Button::new(("card_open", app_idx), "Open")
                                    .tonal()
                                    .size(ButtonSize::Tiny)
                                    .on_click(cx.listener(move |this, _, _, _| {
                                        this.launch_app(&app_for_launch);
                                    })),
                            ),
                    ),
            )
            .into_any_element()
    }

    fn render_list_row_item(&self, app_idx: usize, cx: &mut Context<Self>, s: Scheme) -> AnyElement {
        let app = &self.apps[app_idx];
        let app_for_details = app.clone();
        let app_for_launch = app.clone();
        let desc = clean_app_description(app);

        div()
            .w_full()
            .pb_2()
            .child(
                div()
                    .id(("app_list_row", app_idx))
                    .w_full()
                    .h(px(62.))
                    .px_4()
                    .rounded(px(14.))
                    .bg(s.surface_container_low)
                    .border_1()
                    .border_color(s.outline_variant)
                    .hover(|h| h.bg(s.surface_container))
                    .cursor_pointer()
                    .on_click(cx.listener(move |this, _, _, cx| {
                        this.open_app_details(app_for_details.clone(), cx);
                    }))
                    .flex()
                    .items_center()
                    .justify_between()
                    .gap_4()
                    .child(
                        div()
                            .flex_1()
                            .min_w_0()
                            .flex()
                            .items_center()
                            .gap_3()
                            .child(render_app_icon_sized(app.icon.as_ref(), &app.name, &s, 36.))
                            .child(
                                div()
                                    .flex_1()
                                    .min_w_0()
                                    .flex()
                                    .flex_col()
                                    .child(
                                        div()
                                            .truncate()
                                            .font_weight(FontWeight::SEMIBOLD)
                                            .text_size(px(13.5))
                                            .text_color(s.on_surface)
                                            .child(app.name.clone()),
                                    )
                                    .child(
                                        div()
                                            .truncate()
                                            .text_size(px(12.))
                                            .text_color(s.on_surface_variant)
                                            .child(desc),
                                    ),
                            ),
                    )
                    .child(
                        div()
                            .flex()
                            .items_center()
                            .gap_3()
                            .flex_shrink_0()
                            .when_some(app.version.clone(), |row, v| {
                                row.child(
                                    div()
                                        .max_w(px(140.))
                                        .truncate()
                                        .text_size(px(12.))
                                        .text_color(s.on_surface_variant)
                                        .child(v),
                                )
                            })
                            .child(render_source_badge(&app.source, s))
                            .child(
                                div()
                                    .id(("row_open_guard", app_idx))
                                    .on_mouse_down(MouseButton::Left, |_, _, cx| {
                                        cx.stop_propagation()
                                    })
                                    .on_click(|_, _, cx| cx.stop_propagation())
                                    .child(
                                        Button::new(("row_open", app_idx), "Open")
                                            .tonal()
                                            .size(ButtonSize::Tiny)
                                            .on_click(cx.listener(move |this, _, _, _| {
                                                this.launch_app(&app_for_launch);
                                            })),
                                    ),
                            ),
                    ),
            )
            .into_any_element()
    }

    fn render_library_view(&self, cx: &mut Context<Self>, s: Scheme) -> impl IntoElement {
        let is_empty = self.filtered_indices.is_empty();

        div()
            .flex_1()
            .min_h_0()
            .flex()
            .flex_col()
            .child(self.render_library_toolbar(cx))
            .when(self.initial_loading && is_empty, |col| {
                col.child(
                    div()
                        .flex_1()
                        .flex()
                        .flex_col()
                        .items_center()
                        .justify_center()
                        .gap_3()
                        .child(LoadingIndicator::new().size(px(48.)).contained(true))
                        .child(
                            div()
                                .text_size(px(13.5))
                                .text_color(s.on_surface_variant)
                                .child("Scanning installed applications…"),
                        ),
                )
            })
            .when(!self.initial_loading && is_empty, |col| {
                col.child(
                    div()
                        .flex_1()
                        .px_6()
                        .py_6()
                        .flex()
                        .flex_col()
                        .gap_4()
                        .when(self.show_library_hero(), |el| {
                            el.child(self.render_hero_banner(cx, s))
                        })
                        .child(
                            div()
                                .p_8()
                                .rounded(px(18.))
                                .bg(s.surface_container_low)
                                .border_1()
                                .border_color(s.outline_variant)
                                .flex()
                                .flex_col()
                                .items_center()
                                .gap_3()
                                .child(icon_button_tile("search", s))
                                .child(
                                    div()
                                        .font_weight(FontWeight::SEMIBOLD)
                                        .text_size(px(15.))
                                        .text_color(s.on_surface)
                                        .child("No matching applications"),
                                )
                                .child(
                                    div()
                                        .text_size(px(13.))
                                        .text_color(s.on_surface_variant)
                                        .child("Try another search term or switch source filter."),
                                )
                                .when(
                                    !self.search_query.is_empty()
                                        || self.active_filter != FilterChip::All,
                                    |box_el| {
                                        box_el.child(
                                            Button::new("empty_reset_filters", "Show all apps")
                                                .tonal()
                                                .on_click(cx.listener(|this, _, _, cx| {
                                                    this.search_query.clear();
                                                    this.search_field
                                                        .update(cx, |f, cx| f.set_text("", cx));
                                                    this.switch_nav(
                                                        NavTab::Apps,
                                                        FilterChip::All,
                                                        cx,
                                                    );
                                                })),
                                        )
                                    },
                                ),
                        ),
                )
            })
            .when(!is_empty, |col| {
                col.child(
                    div()
                        .flex_1()
                        .min_h_0()
                        .px_6()
                        .pt_4()
                        .pb_2()
                        .child(
                            list(
                                self.app_list_state.clone(),
                                cx.processor(|this: &mut Self, ix: usize, _window, cx| {
                                    let s = *Theme::of(cx);
                                    let hero_offset = usize::from(this.show_library_hero());
                                    if hero_offset == 1 && ix == 0 {
                                        return this.render_hero_banner(cx, s).into_any_element();
                                    }
                                    let data_ix = ix - hero_offset;
                                    match this.view_mode {
                                        ViewMode::List => {
                                            let app_idx = this.filtered_indices[data_ix];
                                            this.render_list_row_item(app_idx, cx, s)
                                                .into_any_element()
                                        }
                                        ViewMode::Grid => {
                                            let cols = this.grid_cols.max(1);
                                            let start = data_ix * cols;
                                            let end = (start + cols).min(this.filtered_indices.len());
                                            let empty_slots = cols.saturating_sub(end - start);

                                            div()
                                                .w_full()
                                                .pb_3()
                                                .flex()
                                                .gap_3()
                                                .children(
                                                    this.filtered_indices[start..end].iter().map(
                                                        |&app_idx| {
                                                            this.render_grid_card(app_idx, cx, s)
                                                        },
                                                    ),
                                                )
                                                .children((0..empty_slots).map(|_| div().flex_1()))
                                                .into_any_element()
                                        }
                                    }
                                }),
                            )
                            .size_full(),
                        ),
                )
            })
    }

    fn render_updates_view(&self, cx: &mut Context<Self>, s: Scheme) -> impl IntoElement {
        let uc = self.update_counts;
        let visible_updates: Vec<AvailableUpdate> =
            self.filtered_updates().into_iter().cloned().collect();
        let visible_count = visible_updates.len();
        let job_busy = self.active_job.as_ref().is_some_and(|j| !j.kind.is_read_only());

        let d = distro::detect_distro();
        let is_checking = self.is_job_running(|k| matches!(k, JobKind::CheckUpdates));
        let subtitle = if is_checking {
            "Checking system packages, Flatpak, Snap, and tracked releases…"
        } else if !self.has_checked_updates {
            "Run a check to scan system repos, Flatpak, Snap, and tracked GitHub/GitLab releases"
        } else if uc.all == 0 {
            "Everything is up to date"
        } else {
            "Updates available — in-place release updates keep ~/.config untouched"
        };

        let header_actions = div()
            .flex()
            .items_center()
            .gap_2()
            .child(
                Button::new(
                    "upd_check_btn",
                    if is_checking { "Checking…" } else { "Check for updates" },
                )
                .tonal()
                .icon("refresh")
                .disabled(job_busy)
                .on_click(cx.listener(|this, _, _, cx| {
                    this.check_updates(cx);
                })),
            )
            .when(visible_count > 0, |row| {
                row.child(
                    Button::new("upd_all_btn", format!("Update all ({visible_count})"))
                        .filled()
                        .disabled(job_busy)
                        .on_click(cx.listener(|this, _, _, cx| {
                            this.update_all_visible(cx);
                        })),
                )
            })
            .into_any_element();

        let update_job_banner = self.active_job.as_ref().and_then(|job| match job.kind {
            JobKind::CheckUpdates | JobKind::UpdateAll | JobKind::UpdatePackage(_) => {
                Some(job.progress.clone())
            }
            _ => None,
        });

        let mut filter_chips: Vec<(&str, UpdateFilter, usize)> = vec![
            ("All", UpdateFilter::All, uc.all),
            ("Releases", UpdateFilter::Releases, uc.releases),
        ];
        if d.pm != PackageManagerKind::Universal || uc.system > 0 {
            filter_chips.push((d.pm.label(), UpdateFilter::System, uc.system));
        }
        if d.pm == PackageManagerKind::Pacman || !d.aur_helpers.is_empty() || uc.aur > 0 {
            filter_chips.push(("AUR", UpdateFilter::Aur, uc.aur));
        }
        if d.has_flatpak || uc.flatpak > 0 {
            filter_chips.push(("Flatpak", UpdateFilter::Flatpak, uc.flatpak));
        }
        if d.has_snap || uc.snap > 0 {
            filter_chips.push(("Snap", UpdateFilter::Snap, uc.snap));
        }

        div()
            .flex_1()
            .min_h_0()
            .px_6()
            .py_5()
            .flex()
            .flex_col()
            .gap_4()
            .child(render_page_heading(
                "Updates",
                subtitle,
                Some(header_actions),
                s,
            ))
            // Active job progress bar
            .when_some(update_job_banner, |col, prog| {
                col.child(
                    div()
                        .p_4()
                        .rounded(px(16.))
                        .bg(s.surface_container)
                        .border_1()
                        .border_color(s.outline_variant)
                        .flex()
                        .flex_col()
                        .gap_2()
                        .child(
                            div()
                                .flex()
                                .items_center()
                                .justify_between()
                                .gap_2()
                                .child(
                                    div()
                                        .font_weight(FontWeight::SEMIBOLD)
                                        .text_size(px(13.))
                                        .text_color(s.primary)
                                        .child(prog.label),
                                )
                                .child(
                                    Button::new("upd_cancel_job", "Cancel")
                                        .outlined()
                                        .size(ButtonSize::Small)
                                        .on_click(cx.listener(|this, _, _, cx| {
                                            this.cancel_active_job(cx);
                                        })),
                                ),
                        )
                        .child(WavyProgress::new("upd_page_prog", prog.fraction))
                        .when(!prog.detail.is_empty(), |box_el| {
                            box_el.child(
                                div()
                                    .truncate()
                                    .text_size(px(11.5))
                                    .text_color(s.on_surface_variant)
                                    .child(prog.detail),
                            )
                        }),
                )
            })
            // Source filter chips
            .child(
                div()
                    .flex()
                    .flex_wrap()
                    .items_center()
                    .gap_2()
                    .children(filter_chips.into_iter().map(|(label, kind, count)| {
                        Chip::new(("upd_chip", kind as u8 as usize), format!("{label} ({count})"))
                            .filter(self.update_filter == kind)
                            .on_click(cx.listener(move |this, _, _, cx| {
                                this.update_filter = kind;
                                cx.notify();
                            }))
                    })),
            )
            .when(visible_updates.is_empty(), |col| {
                let (title, body, show_cta) = if is_checking {
                    (
                        "Checking repositories…",
                        "Fetching latest versions across system repos, AUR, Flatpak, Snap, and releases.",
                        false,
                    )
                } else if !self.has_checked_updates {
                    (
                        "No update scan yet",
                        "Check for updates to see available system packages and tracked AppImage releases.",
                        true,
                    )
                } else if uc.all > 0 {
                    (
                        "No updates match this filter",
                        "Switch back to All or clear the search filter.",
                        false,
                    )
                } else {
                    (
                        "All packages are up to date",
                        "No pending updates found in system repos, Flatpak, Snap, or linked releases.",
                        false,
                    )
                };
                col.child(
                    div()
                        .p_8()
                        .rounded(px(18.))
                        .bg(s.surface_container_low)
                        .border_1()
                        .border_color(s.outline_variant)
                        .flex()
                        .flex_col()
                        .items_center()
                        .gap_3()
                        .child(icon_button_tile("refresh", s))
                        .child(
                            div()
                                .font_weight(FontWeight::SEMIBOLD)
                                .text_size(px(15.))
                                .text_color(s.on_surface)
                                .child(title),
                        )
                        .child(
                            div()
                                .text_size(px(13.))
                                .text_color(s.on_surface_variant)
                                .child(body),
                        )
                        .when(show_cta, |b| {
                            b.child(
                                Button::new("empty_upd_check", "Check now")
                                    .filled()
                                    .on_click(cx.listener(|this, _, _, cx| {
                                        this.check_updates(cx);
                                    })),
                            )
                        }),
                )
            })
            .when(!visible_updates.is_empty(), |col| {
                let list_updates = visible_updates;
                col.child(
                    div()
                        .flex_1()
                        .min_h_0()
                        .child(
                            uniform_list(
                                "updates_uniform_list",
                                visible_count,
                                cx.processor(move |_this: &mut Self, range: std::ops::Range<usize>, _window, cx| {
                                    let s = *Theme::of(cx);
                                    let busy = _this
                                        .active_job
                                        .as_ref()
                                        .is_some_and(|j| !j.kind.is_read_only());

                                    range
                                        .map(|idx| {
                                            let upd = &list_updates[idx];
                                            let upd_for_btn = upd.clone();
                                            let upd_for_notes = upd.clone();
                                            let has_notes = upd.release_notes.is_some()
                                                || upd.download_url.is_some();
                                            let repo_label = upd
                                                .repository
                                                .clone()
                                                .unwrap_or_else(|| upd.source.label().to_string());
                                            let size_label = upd.download_size.map(format_file_size);

                                            div()
                                                .w_full()
                                                .h(px(74.))
                                                .pb(px(8.))
                                                .child(
                                                    div()
                                                        .w_full()
                                                        .h(px(66.))
                                                        .px_4()
                                                        .rounded(px(14.))
                                                        .bg(s.surface_container_low)
                                                        .border_1()
                                                        .border_color(s.outline_variant)
                                                        .flex()
                                                        .items_center()
                                                        .justify_between()
                                                        .gap_3()
                                                        .child(
                                                            div()
                                                                .flex_1()
                                                                .min_w_0()
                                                                .flex()
                                                                .flex_col()
                                                                .gap_0p5()
                                                                .child(
                                                                    div()
                                                                        .flex()
                                                                        .items_center()
                                                                        .gap_2()
                                                                        .min_w_0()
                                                                        .child(
                                                                            div()
                                                                                .truncate()
                                                                                .font_weight(FontWeight::SEMIBOLD)
                                                                                .text_size(px(14.))
                                                                                .text_color(s.on_surface)
                                                                                .child(upd.package_name.clone()),
                                                                        )
                                                                        .child(render_source_badge(&upd.source, s)),
                                                                )
                                                                .child(
                                                                    div()
                                                                        .truncate()
                                                                        .text_size(px(12.))
                                                                        .text_color(s.on_surface_variant)
                                                                        .child(format!(
                                                                            "{} -> {} · {}",
                                                                            upd.current_version,
                                                                            upd.new_version,
                                                                            repo_label
                                                                        )),
                                                                ),
                                                        )
                                                        .child(
                                                            div()
                                                                .flex()
                                                                .items_center()
                                                                .gap_2()
                                                                .flex_shrink_0()
                                                                .when(upd.checksum_url.is_some(), |row| {
                                                                    row.child(Badge::tonal(Tone::Tertiary, "SHA256"))
                                                                })
                                                                .when_some(size_label, |row, sz| {
                                                                    row.child(
                                                                        div()
                                                                            .text_size(px(11.5))
                                                                            .text_color(s.on_surface_variant)
                                                                            .child(sz),
                                                                    )
                                                                })
                                                                .when(has_notes, |row| {
                                                                    row.child(
                                                                        Button::new(("upd_notes", idx), "Notes")
                                                                            .text()
                                                                            .size(ButtonSize::Tiny)
                                                                            .on_click(cx.listener(move |this, _, _, cx| {
                                                                                this.inspecting_update = Some(upd_for_notes.clone());
                                                                                cx.notify();
                                                                            })),
                                                                    )
                                                                })
                                                                .child(
                                                                    Button::new(("upd_one", idx), "Update")
                                                                        .tonal()
                                                                        .size(ButtonSize::Small)
                                                                        .disabled(busy)
                                                                        .on_click(cx.listener(move |this, _, _, cx| {
                                                                            this.update_single_package(
                                                                                upd_for_btn.clone(),
                                                                                cx,
                                                                            );
                                                                        })),
                                                                ),
                                                        ),
                                                )
                                                .into_any_element()
                                        })
                                        .collect()
                                }),
                            )
                            .track_scroll(self.updates_scroll.clone())
                            .size_full(),
                        ),
                )
            })
    }

    fn render_discover_view(&self, cx: &mut Context<Self>, s: Scheme) -> impl IntoElement {
        let d = distro::detect_distro();
        let is_searching = self.is_job_running(|k| matches!(k, JobKind::StoreSearch));
        let store_progress = self.active_job.as_ref().and_then(|j| match j.kind {
            JobKind::StoreSearch | JobKind::StoreInstall(_) | JobKind::FetchPkgbuild(_) => {
                Some(j.progress.clone())
            }
            _ => None,
        });
        let job_busy = self.active_job.as_ref().is_some_and(|j| !j.kind.is_read_only());

        let presets = ["zed", "vesktop", "obsidian", "ghostty", "vlc", "krita"];
        let cols = self.grid_cols.clamp(1, 3);

        // Local source & search sub-filter
        let local_q = self.search_query.trim().to_lowercase();
        let visible_pkgs: Vec<&StorePackage> = self
            .store_packages
            .iter()
            .filter(|p| {
                let src_ok = match self.store_filter {
                    StoreFilter::All => true,
                    StoreFilter::Repo => p.source == StoreSource::Repo,
                    StoreFilter::Aur => p.source == StoreSource::Aur,
                    StoreFilter::Flathub => {
                        p.source == StoreSource::Flathub || p.source == StoreSource::AppImageHub
                    }
                    StoreFilter::Snap => p.source == StoreSource::Snap,
                };
                if !src_ok {
                    return false;
                }
                local_q.is_empty()
                    || !self.store_last_query.is_empty()
                    || p.name.to_lowercase().contains(&local_q)
                    || p.summary.to_lowercase().contains(&local_q)
            })
            .collect();

        let mut store_chips: Vec<(&str, StoreFilter)> = vec![("All", StoreFilter::All)];
        if d.pm != PackageManagerKind::Universal {
            store_chips.push((d.pm.label(), StoreFilter::Repo));
        }
        if d.pm == PackageManagerKind::Pacman || !d.aur_helpers.is_empty() {
            store_chips.push(("AUR", StoreFilter::Aur));
        }
        if d.has_flatpak {
            store_chips.push(("Flathub", StoreFilter::Flathub));
        }
        if d.has_snap {
            store_chips.push(("Snap", StoreFilter::Snap));
        }

        let subtitle = if !self.store_last_query.is_empty() {
            format!(
                "Search results for \"{}\" ({} packages)",
                self.store_last_query,
                visible_pkgs.len()
            )
        } else {
            format!(
                "Search {} repos, Flathub & Snap — type in top search bar and press Enter",
                d.pm.label()
            )
        };

        div()
            .id("discover_scroll")
            .flex_1()
            .min_h_0()
            .overflow_y_scroll()
            .px_6()
            .py_5()
            .flex()
            .flex_col()
            .gap_4()
            .child(render_page_heading("Discover", subtitle, None, s))
            // Quick search suggestion chips
            .child(
                div()
                    .flex()
                    .flex_wrap()
                    .items_center()
                    .gap_2()
                    .child(
                        div()
                            .text_size(px(12.))
                            .text_color(s.on_surface_variant)
                            .child("Quick search:"),
                    )
                    .children(presets.into_iter().enumerate().map(|(idx, term)| {
                        let term_str = term.to_string();
                        Chip::new(("disc_preset", idx), term)
                            .filter(self.store_last_query.eq_ignore_ascii_case(term))
                            .on_click(cx.listener(move |this, _, _, cx| {
                                let q = term_str.clone();
                                this.search_query = q.clone();
                                this.search_field
                                    .update(cx, |f, cx| f.set_text(q.clone(), cx));
                                this.run_store_search(q, cx);
                            }))
                    })),
            )
            // Source filter chips for Discover
            .child(
                div()
                    .flex()
                    .flex_wrap()
                    .items_center()
                    .gap_2()
                    .children(store_chips.into_iter().map(|(label, filter)| {
                        Chip::new(("disc_src", filter as u8 as usize), label)
                            .filter(self.store_filter == filter)
                            .on_click(cx.listener(move |this, _, _, cx| {
                                this.store_filter = filter;
                                cx.notify();
                            }))
                    })),
            )
            .when_some(store_progress, |col, prog| {
                col.child(
                    div()
                        .p_4()
                        .rounded(px(16.))
                        .bg(s.surface_container)
                        .border_1()
                        .border_color(s.outline_variant)
                        .flex()
                        .flex_col()
                        .gap_2()
                        .child(
                            div()
                                .flex()
                                .items_center()
                                .justify_between()
                                .child(
                                    div()
                                        .font_weight(FontWeight::SEMIBOLD)
                                        .text_size(px(13.))
                                        .text_color(s.primary)
                                        .child(prog.label),
                                )
                                .child(
                                    Button::new("disc_cancel_btn", "Cancel")
                                        .outlined()
                                        .size(ButtonSize::Small)
                                        .on_click(cx.listener(|this, _, _, cx| {
                                            this.cancel_active_job(cx);
                                        })),
                                ),
                        )
                        .child(WavyProgress::new("disc_prog", prog.fraction))
                        .when(!prog.detail.is_empty(), |box_el| {
                            box_el.child(
                                div()
                                    .truncate()
                                    .text_size(px(11.5))
                                    .text_color(s.on_surface_variant)
                                    .child(prog.detail),
                            )
                        }),
                )
            })
            .when(visible_pkgs.is_empty() && !is_searching, |col| {
                col.child(
                    div()
                        .p_8()
                        .rounded(px(18.))
                        .bg(s.surface_container_low)
                        .border_1()
                        .border_color(s.outline_variant)
                        .flex()
                        .flex_col()
                        .items_center()
                        .gap_3()
                        .child(icon_button_tile("search", s))
                        .child(
                            div()
                                .font_weight(FontWeight::SEMIBOLD)
                                .text_size(px(15.))
                                .text_color(s.on_surface)
                                .child("No packages found"),
                        )
                        .child(
                            div()
                                .text_size(px(13.))
                                .text_color(s.on_surface_variant)
                                .child("Try pressing Enter in the search bar to query system repos, AUR, Flathub, and Snap."),
                        ),
                )
            })
            .when(!visible_pkgs.is_empty(), |col| {
                col.children(visible_pkgs.chunks(cols).enumerate().map(|(row_idx, chunk)| {
                    let empty_slots = cols.saturating_sub(chunk.len());
                    div()
                        .id(("disc_row", row_idx))
                        .w_full()
                        .flex()
                        .gap_3()
                        .children(chunk.iter().enumerate().map(|(c_idx, pkg)| {
                            let pkg_clone = (*pkg).clone();
                            let pkg_for_pkgbuild = pkg.name.clone();
                            let is_aur = pkg.source == StoreSource::Aur;
                            let src_badge = match pkg.source {
                                StoreSource::Repo => d.pm.system_source(),
                                StoreSource::Aur => AppSource::Aur,
                                StoreSource::Flathub => AppSource::Flatpak,
                                StoreSource::Snap => AppSource::Snap,
                                StoreSource::AppImageHub => AppSource::AppImage,
                            };

                            div()
                                .flex_1()
                                .min_w_0()
                                .h(px(174.))
                                .p_4()
                                .rounded(px(18.))
                                .bg(s.surface_container_low)
                                .border_1()
                                .border_color(s.outline_variant)
                                .flex()
                                .flex_col()
                                .justify_between()
                                .gap_2p5()
                                .child(
                                    div()
                                        .flex()
                                        .flex_col()
                                        .gap_1p5()
                                        .min_w_0()
                                        .child(
                                            div()
                                                .flex()
                                                .items_center()
                                                .justify_between()
                                                .gap_2()
                                                .child(
                                                    div()
                                                        .truncate()
                                                        .font_weight(FontWeight::SEMIBOLD)
                                                        .text_size(px(14.5))
                                                        .text_color(s.on_surface)
                                                        .child(pkg.name.clone()),
                                                )
                                                .child(render_source_badge(&src_badge, s)),
                                        )
                                        .child(
                                            div()
                                                .flex()
                                                .items_center()
                                                .gap_1p5()
                                                .min_w_0()
                                                .when_some(pkg.version.clone(), |el, ver| {
                                                    el.child(
                                                        div()
                                                            .truncate()
                                                            .text_size(px(11.5))
                                                            .text_color(s.on_surface_variant)
                                                            .child(ver),
                                                    )
                                                })
                                                .when_some(pkg.votes, |el, v| {
                                                    el.child(Badge::tonal(
                                                        Tone::Primary,
                                                        format!("{v} votes"),
                                                    ))
                                                })
                                                .when(pkg.out_of_date, |el| {
                                                    el.child(
                                                        div()
                                                            .px_2()
                                                            .py_0p5()
                                                            .rounded_full()
                                                            .bg(s.error_container)
                                                            .text_size(px(10.5))
                                                            .font_weight(FontWeight::SEMIBOLD)
                                                            .text_color(s.on_error_container)
                                                            .child("Out of date"),
                                                    )
                                                }),
                                        )
                                        .child(
                                            div()
                                                .line_clamp(2)
                                                .text_size(px(12.5))
                                                .text_color(s.on_surface_variant)
                                                .child(pkg.summary.clone()),
                                        ),
                                )
                                .child(
                                    div()
                                        .flex()
                                        .items_center()
                                        .justify_between()
                                        .gap_2()
                                        .child(
                                            div()
                                                .truncate()
                                                .text_size(px(11.5))
                                                .text_color(s.on_surface_variant)
                                                .child(pkg.id.clone()),
                                        )
                                        .child(
                                            div()
                                                .flex()
                                                .items_center()
                                                .gap_1p5()
                                                .flex_shrink_0()
                                                .when(is_aur, |row| {
                                                    row.child(
                                                        Button::new(
                                                            ("disc_pkgb", row_idx * 10 + c_idx),
                                                            "PKGBUILD",
                                                        )
                                                        .text()
                                                        .size(ButtonSize::Tiny)
                                                        .on_click(cx.listener(move |this, _, _, cx| {
                                                            this.open_pkgbuild_sheet(
                                                                pkg_for_pkgbuild.clone(),
                                                                cx,
                                                            );
                                                        })),
                                                    )
                                                })
                                                .child(
                                                    Button::new(
                                                        ("disc_inst", row_idx * 10 + c_idx),
                                                        if pkg.is_installed {
                                                            "Installed"
                                                        } else {
                                                            "Install"
                                                        },
                                                    )
                                                    .tonal()
                                                    .size(ButtonSize::Small)
                                                    .disabled(pkg.is_installed || job_busy)
                                                    .on_click(cx.listener(move |this, _, _, cx| {
                                                        this.install_from_store(pkg_clone.clone(), cx);
                                                    })),
                                                ),
                                        ),
                                )
                        }))
                        .children((0..empty_slots).map(|_| div().flex_1()))
                }))
            })
    }

    fn render_installer_view(&self, cx: &mut Context<Self>, s: Scheme) -> impl IntoElement {
        let install_progress = self.active_job.as_ref().and_then(|j| match j.kind {
            JobKind::InstallCandidate | JobKind::InstallRepoUrl => Some(j.progress.clone()),
            _ => None,
        });
        let job_busy = self.active_job.as_ref().is_some_and(|j| !j.kind.is_read_only());

        let managed_apps: Vec<(usize, &InstalledApp)> = self
            .apps
            .iter()
            .enumerate()
            .filter(|(_, a)| a.is_managed_by_installxs)
            .collect();

        div()
            .id("installer_scroll")
            .flex_1()
            .min_h_0()
            .overflow_y_scroll()
            .px_6()
            .py_5()
            .flex()
            .flex_col()
            .gap_5()
            .child(render_page_heading(
                "Drop & Install",
                "Install AppImages, archives, .deb, .rpm, .pkg.tar.zst, binaries, or directly from GitHub/GitLab",
                None,
                s,
            ))
            // Active install progress OR selected candidate OR drop card
            .when_some(install_progress.clone(), |col, prog| {
                col.child(
                    div()
                        .p_6()
                        .rounded(px(20.))
                        .bg(s.surface_container)
                        .border_1()
                        .border_color(s.primary)
                        .flex()
                        .flex_col()
                        .gap_3()
                        .child(
                            div()
                                .flex()
                                .items_center()
                                .justify_between()
                                .child(
                                    div()
                                        .font_weight(FontWeight::BOLD)
                                        .text_size(px(15.))
                                        .text_color(s.on_surface)
                                        .child(prog.label),
                                )
                                .child(
                                    Button::new("inst_cancel_btn", "Cancel")
                                        .outlined()
                                        .size(ButtonSize::Small)
                                        .on_click(cx.listener(|this, _, _, cx| {
                                            this.cancel_active_job(cx);
                                        })),
                                ),
                        )
                        .child(WavyProgress::new("inst_prog", prog.fraction))
                        .when(!prog.detail.is_empty(), |box_el| {
                            box_el.child(
                                div()
                                    .truncate()
                                    .text_size(px(12.))
                                    .text_color(s.on_surface_variant)
                                    .child(prog.detail),
                            )
                        }),
                )
            })
            .when(install_progress.is_none() && self.selected_candidate.is_some(), |col| {
                let cand = self.selected_candidate.as_ref().expect("checked");
                let kind_label = match cand.kind {
                    FileKind::AppImage => "AppImage",
                    FileKind::TarGz => ".tar.gz Archive",
                    FileKind::TarXz => ".tar.xz Archive",
                    FileKind::TarBz2 => ".tar.bz2 Archive",
                    FileKind::Zip => ".zip Archive",
                    FileKind::Deb => ".deb Package",
                    FileKind::Rpm => ".rpm Package",
                    FileKind::ArchPkg => ".pkg.tar.zst Package",
                    FileKind::ExecutableBinary => "Executable Binary",
                    FileKind::DesktopFile => "Desktop Entry",
                    FileKind::Unknown => "Unknown File",
                };
                col.child(
                    div()
                        .p_6()
                        .rounded(px(20.))
                        .bg(s.surface_container)
                        .border_1()
                        .border_color(s.primary)
                        .flex()
                        .flex_col()
                        .gap_4()
                        .child(
                            div()
                                .flex()
                                .items_center()
                                .justify_between()
                                .gap_3()
                                .child(
                                    div()
                                        .flex()
                                        .items_center()
                                        .gap_3()
                                        .min_w_0()
                                        .child(icon_button_tile("import", s))
                                        .child(
                                            div()
                                                .flex_1()
                                                .min_w_0()
                                                .flex()
                                                .flex_col()
                                                .gap_0p5()
                                                .child(
                                                    div()
                                                        .truncate()
                                                        .font_weight(FontWeight::BOLD)
                                                        .text_size(px(16.))
                                                        .text_color(s.on_surface)
                                                        .child(cand.suggested_name.clone()),
                                                )
                                                .child(
                                                    div()
                                                        .truncate()
                                                        .text_size(px(12.))
                                                        .text_color(s.on_surface_variant)
                                                        .child(format!(
                                                            "{} · {kind_label} · {} · {}",
                                                            cand.file_name,
                                                            format_file_size(cand.file_size),
                                                            cand.source_path.display()
                                                        )),
                                                ),
                                        ),
                                )
                                .child(
                                    div()
                                        .flex()
                                        .items_center()
                                        .gap_2()
                                        .child(
                                            Button::new("cand_clear_btn", "Clear")
                                                .text()
                                                .on_click(cx.listener(|this, _, _, cx| {
                                                    this.selected_candidate = None;
                                                    cx.notify();
                                                })),
                                        )
                                        .child(
                                            Button::new("cand_install_btn", "Install package")
                                                .filled()
                                                .disabled(job_busy)
                                                .on_click(cx.listener(|this, _, _, cx| {
                                                    this.install_current_candidate(cx);
                                                })),
                                        ),
                                ),
                        ),
                )
            })
            .when(install_progress.is_none() && self.selected_candidate.is_none(), |col| {
                col.child(
                    DropZone::new("studio_drop_zone")
                        .icon("import")
                        .label("Drop package to inspect & install")
                        .radius(px(28.))
                        .on_drop(cx.listener(|this, paths: &ExternalPaths, _, cx| {
                            this.handle_file_drop(paths, cx);
                        }))
                        .child(
                            div()
                                .w_full()
                                .py_10()
                                .px_6()
                                .rounded(px(28.))
                                .bg(s.surface_container_low)
                                .border_1()
                                .border_color(alpha(s.primary, 0.42))
                                .flex()
                                .flex_col()
                                .items_center()
                                .gap_3p5()
                                .child(
                                    Shape::new(ShapeName::Cookie7)
                                        .breathe(ShapeName::SoftBoom, 7.0)
                                        .size(px(64.))
                                        .color(s.primary_container)
                                        .child(
                                            Icon::new("import")
                                                .size(px(26.))
                                                .color(s.on_primary_container),
                                        ),
                                )
                                .child(
                                    div()
                                        .font_weight(FontWeight::BOLD)
                                        .text_size(px(18.))
                                        .text_color(s.on_surface)
                                        .child("Drop a package anywhere to install"),
                                )
                                .child(
                                    div()
                                        .text_size(px(13.))
                                        .text_color(s.on_surface_variant)
                                        .child("Supports .AppImage, .tar.*, .zip, .deb, .rpm, .pkg.tar.zst, or binaries"),
                                )
                                .child(
                                    div()
                                        .pt_1()
                                        .child(
                                            Button::new("browse_packages_btn", "Choose file from computer")
                                                .filled()
                                                .icon("folder-open")
                                                .on_click(cx.listener(|this, _, _, cx| {
                                                    this.pick_file(cx);
                                                })),
                                        ),
                                ),
                        ),
                )
            })
            // Direct GitHub / GitLab release installer card
            .child(
                div()
                    .w_full()
                    .p_4()
                    .rounded(px(18.))
                    .bg(s.surface_container_low)
                    .border_1()
                    .border_color(s.outline_variant)
                    .flex()
                    .flex_col()
                    .gap_2p5()
                    .child(
                        div()
                            .flex()
                            .items_center()
                            .justify_between()
                            .gap_2()
                            .child(
                                div()
                                    .font_weight(FontWeight::SEMIBOLD)
                                    .text_size(px(13.5))
                                    .text_color(s.on_surface)
                                    .child("Install directly from GitHub or GitLab"),
                            )
                            .child(Badge::tonal(Tone::Tertiary, "Auto-tracked + SHA256")),
                    )
                    .child(
                        div()
                            .flex()
                            .items_center()
                            .gap_2()
                            .child(
                                div()
                                    .flex_1()
                                    .min_w_0()
                                    .px_3()
                                    .rounded(px(12.))
                                    .bg(s.surface_container)
                                    .border_1()
                                    .border_color(s.outline_variant)
                                    .child(self.repo_url_field.clone()),
                            )
                            .child(
                                Button::new("inst_repo_url_btn", "Fetch & Install")
                                    .tonal()
                                    .icon("import")
                                    .disabled(job_busy)
                                    .on_click(cx.listener(|this, _, _, cx| {
                                        this.install_from_repo_url(cx);
                                    })),
                            ),
                    ),
            )
            // Capabilities summary cards
            .child(
                div()
                    .w_full()
                    .flex()
                    .flex_wrap()
                    .gap_3()
                    .child(
                        div()
                            .flex_1()
                            .min_w(px(260.))
                            .p_4()
                            .rounded(px(16.))
                            .bg(s.surface_container_low)
                            .border_1()
                            .border_color(s.outline_variant)
                            .flex()
                            .items_start()
                            .gap_3()
                            .child(icon_button_tile("bolt", s))
                            .child(
                                div()
                                    .flex_1()
                                    .min_w_0()
                                    .flex()
                                    .flex_col()
                                    .gap_0p5()
                                    .child(
                                        div()
                                            .font_weight(FontWeight::SEMIBOLD)
                                            .text_size(px(13.5))
                                            .text_color(s.on_surface)
                                            .child("Automated integration"),
                                    )
                                    .child(
                                        div()
                                            .text_size(px(12.))
                                            .text_color(s.on_surface_variant)
                                            .child("Extracts into ~/.local/share/installxs, links commands in ~/.local/bin, and builds desktop launchers."),
                                    ),
                            ),
                    )
                    .child(
                        div()
                            .flex_1()
                            .min_w(px(260.))
                            .p_4()
                            .rounded(px(16.))
                            .bg(s.surface_container_low)
                            .border_1()
                            .border_color(s.outline_variant)
                            .flex()
                            .items_start()
                            .gap_3()
                            .child(icon_button_tile("shield", s))
                            .child(
                                div()
                                    .flex_1()
                                    .min_w_0()
                                    .flex()
                                    .flex_col()
                                    .gap_0p5()
                                    .child(
                                        div()
                                            .font_weight(FontWeight::SEMIBOLD)
                                            .text_size(px(13.5))
                                            .text_color(s.on_surface)
                                            .child("Tracked clean uninstall"),
                                    )
                                    .child(
                                        div()
                                            .text_size(px(12.))
                                            .text_color(s.on_surface_variant)
                                            .child("Records every installed file in your manifest and lets you remove leftover cache or config safely."),
                                    ),
                            ),
                    ),
            )
            // Recent packages detected in ~/Downloads
            .when(!self.scanned_candidates.is_empty(), |col| {
                col.child(
                    div()
                        .flex()
                        .flex_col()
                        .gap_2()
                        .child(
                            div()
                                .font_weight(FontWeight::SEMIBOLD)
                                .text_size(px(14.))
                                .text_color(s.on_surface)
                                .child("Detected in ~/Downloads"),
                        )
                        .children(self.scanned_candidates.iter().take(6).enumerate().map(|(i, cand)| {
                            let cand_select = cand.clone();
                            div()
                                .id(("dl_cand", i))
                                .p_3()
                                .rounded(px(14.))
                                .bg(s.surface_container_low)
                                .border_1()
                                .border_color(s.outline_variant)
                                .flex()
                                .items_center()
                                .justify_between()
                                .gap_3()
                                .child(
                                    div()
                                        .flex_1()
                                        .min_w_0()
                                        .flex()
                                        .flex_col()
                                        .child(
                                            div()
                                                .truncate()
                                                .font_weight(FontWeight::SEMIBOLD)
                                                .text_size(px(13.))
                                                .text_color(s.on_surface)
                                                .child(cand.suggested_name.clone()),
                                        )
                                        .child(
                                            div()
                                                .truncate()
                                                .text_size(px(11.5))
                                                .text_color(s.on_surface_variant)
                                                .child(format!(
                                                    "{} · {}",
                                                    format_file_size(cand.file_size),
                                                    cand.source_path.display()
                                                )),
                                        ),
                                )
                                .child(
                                    Button::new(("dl_select", i), "Prepare")
                                        .tonal()
                                        .size(ButtonSize::Small)
                                        .on_click(cx.listener(move |this, _, _, cx| {
                                            this.selected_candidate = Some(cand_select.clone());
                                            cx.notify();
                                        })),
                                )
                        })),
                )
            })
            // Managed by InstallXS quick list
            .child(
                div()
                    .flex()
                    .flex_col()
                    .gap_2()
                    .child(
                        div()
                            .font_weight(FontWeight::SEMIBOLD)
                            .text_size(px(14.))
                            .text_color(s.on_surface)
                            .child(format!("Managed by InstallXS ({})", managed_apps.len())),
                    )
                    .when(managed_apps.is_empty(), |el| {
                        el.child(
                            div()
                                .p_4()
                                .rounded(px(14.))
                                .bg(s.surface_container_low)
                                .border_1()
                                .border_color(s.outline_variant)
                                .text_size(px(13.))
                                .text_color(s.on_surface_variant)
                                .child("No manually dropped packages yet. Installed packages appear here."),
                        )
                    })
                    .children(managed_apps.into_iter().map(|(idx, _)| {
                        self.render_list_row_item(idx, cx, s)
                    })),
            )
    }

    fn render_settings_view(&self, cx: &mut Context<Self>, s: Scheme) -> impl IntoElement {
        let d = distro::detect_distro();
        let is_exporting = self.is_job_running(|k| matches!(k, JobKind::BackupExport));
        let is_refreshing_db = self.is_job_running(|k| matches!(k, JobKind::DesktopDbRefresh));
        let theme_view = cx.entity().downgrade();
        let theme_switch = Switch::new("set_theme_switch", self.dark_mode)
            .icons(true)
            .on_toggle(move |dark, _, cx| {
                let _ = theme_view.update(cx, |this, cx| {
                    this.set_dark_mode(dark, cx);
                });
            });

        let swatch_view = cx.entity().downgrade();
        let custom_toggle_view = cx.entity().downgrade();
        let current_swatch: gpui::Hsla = match self.accent_seed {
            Some(hex) => rgb(hex).into(),
            None => rgb(0xd0bcff).into(),
        };
        let accent_swatches = ColorSwatches::new("theme_accent_swatches", accent_swatch_colors())
            .current(current_swatch)
            .custom(move |_, _, cx| {
                let _ = custom_toggle_view.update(cx, |this, cx| {
                    this.custom_hsv_open = !this.custom_hsv_open;
                    cx.notify();
                });
            })
            .on_change(move |color, _, cx| {
                let _ = swatch_view.update(cx, |this, cx| {
                    this.set_accent_swatch(color, cx);
                });
            });

        let hsv_view = cx.entity().downgrade();
        let hsv_picker = HsvPicker::new("theme_hsv_picker", current_swatch)
            .width(px(260.))
            .on_change(move |color, _, cx| {
                let _ = hsv_view.update(cx, |this, cx| {
                    this.set_custom_accent_color(color, cx);
                });
            });

        let style_view = cx.entity().downgrade();
        let style_idx = match self.theme_style {
            ThemeStyle::TonalSpot => 0,
            ThemeStyle::Expressive => 1,
            ThemeStyle::Vibrant => 2,
            ThemeStyle::Monochrome => 3,
        };
        let style_control = SegmentedButtons::new(
            "set_theme_style_seg",
            [
                Segment::label("Tonal"),
                Segment::label("Expressive"),
                Segment::label("Vibrant"),
                Segment::label("Mono"),
            ],
            style_idx,
        )
        .sliding(true)
        .on_change(move |ix, _, cx| {
            let next = match ix {
                1 => ThemeStyle::Expressive,
                2 => ThemeStyle::Vibrant,
                3 => ThemeStyle::Monochrome,
                _ => ThemeStyle::TonalSpot,
            };
            let _ = style_view.update(cx, |this, cx| {
                this.set_theme_style(next, cx);
            });
        });

        let timer_view = cx.entity().downgrade();
        let timer_switch = Switch::new("set_timer_switch", self.timer_enabled)
            .icons(true)
            .on_toggle(move |enabled, _, cx| {
                let _ = timer_view.update(cx, |this, cx| {
                    this.toggle_update_timer(enabled, cx);
                });
            });

        let sweeper_desc = match d.pm {
            PackageManagerKind::Pacman => {
                "Clean old /var/cache/pacman/pkg archives, orphan deps, unused Flatpaks, and stale caches."
            }
            PackageManagerKind::Apt => {
                "Clean APT package caches, autoremovable orphan packages, unused Flatpaks, and stale caches."
            }
            PackageManagerKind::Dnf => {
                "Clean DNF metadata/package caches, unneeded dependencies, unused Flatpaks, and stale caches."
            }
            PackageManagerKind::Zypper => {
                "Clean Zypper package caches, unused Flatpaks, and stale user application caches."
            }
            PackageManagerKind::Universal => {
                "Clean unused Flatpak runtimes and stale user application caches."
            }
        };

        let health_control = if let Some(ref h) = self.health_status {
            let mut row = div().flex().items_center().gap_2();
            if h.has_polkit_agent {
                row = row.child(Badge::tonal(Tone::Tertiary, "Polkit ready"));
            } else {
                row = row.child(Badge::tonal(Tone::Secondary, "No Polkit agent"));
            }
            if !d.has_sha256sum {
                row = row.child(Badge::tonal(Tone::Secondary, "No sha256sum"));
            }
            if h.pacman_running {
                row = row.child(Badge::tonal(Tone::Secondary, "Pacman busy"));
            } else if h.pacman_lock_stale {
                row = row.child(
                    Button::new("set_unlock_db", "Clear stale db.lck")
                        .tonal()
                        .size(ButtonSize::Small)
                        .on_click(cx.listener(|this, _, _, cx| {
                            this.unlock_pacman_db(cx);
                        })),
                );
            } else if d.pm == PackageManagerKind::Pacman {
                row = row.child(Badge::tonal(Tone::Primary, "Pacman unlocked"));
            }
            row.into_any_element()
        } else {
            Badge::tonal(Tone::Primary, "Checking…").into_any_element()
        };

        let sweeper_btn = Button::new("set_open_cleaner", "Sweep…")
            .tonal()
            .size(ButtonSize::Small)
            .on_click(cx.listener(|this, _, _, cx| {
                this.open_cleaner_modal(cx);
            }));

        let restore_btn = Button::new("set_import_backup", "Restore JSON…")
            .tonal()
            .size(ButtonSize::Small)
            .on_click(cx.listener(|this, _, _, cx| {
                this.pick_restore_file(cx);
            }));

        let refresh_db_btn = Button::new(
            "set_desktop_db",
            if is_refreshing_db { "Refreshing…" } else { "Refresh" },
        )
        .tonal()
        .size(ButtonSize::Small)
        .disabled(is_refreshing_db)
        .on_click(cx.listener(|this, _, _, cx| {
            this.refresh_desktop_database(cx);
        }));

        let rescan_btn = Button::new("set_rescan_apps", "Rescan")
            .tonal()
            .size(ButtonSize::Small)
            .on_click(cx.listener(|this, _, _, cx| {
                this.refresh_apps(cx);
            }));

        let export_btn = Button::new(
            "set_export_backup",
            if is_exporting { "Exporting…" } else { "Export JSON" },
        )
        .filled()
        .size(ButtonSize::Small)
        .disabled(is_exporting)
        .on_click(cx.listener(|this, _, _, cx| {
            this.export_machine_backup(cx);
        }));

        div()
            .id("settings_scroll")
            .flex_1()
            .min_h_0()
            .overflow_y_scroll()
            .px_6()
            .py_5()
            .flex()
            .flex_col()
            .gap_5()
            .child(render_page_heading(
                "Settings",
                "Appearance, launcher maintenance, and machine backup",
                None,
                s,
            ))
            .child(
                div()
                    .w_full()
                    .max_w(px(760.))
                    .flex()
                    .flex_col()
                    .gap_5()
                    .child(
                        ListGroup::new()
                            .title("Appearance")
                            .custom_row(
                                SettingRow::new("row_theme", "Dark theme")
                                    .icon("palette")
                                    .description("Switch between Material 3 dark and light palettes.")
                                    .control(theme_switch),
                            )
                            .custom_row(
                                SettingRow::new("row_accent", "Material You accent")
                                    .icon("spark")
                                    .description("Pick a preset or click the custom swatch to tune any HSV seed color.")
                                    .control(
                                        div()
                                            .flex()
                                            .flex_col()
                                            .items_end()
                                            .gap_2p5()
                                            .child(accent_swatches)
                                            .when(self.custom_hsv_open, |box_el| box_el.child(hsv_picker)),
                                    ),
                            )
                            .custom_row(
                                SettingRow::new("row_theme_style", "Material palette style")
                                    .icon("layers")
                                    .description("Control contrast and chroma character across cards and controls.")
                                    .control(style_control),
                            ),
                    )
                    .child({
                        let mut grp = ListGroup::new().title("Automation & System Health");
                        grp = grp.custom_row(
                            SettingRow::new("row_notify_timer", "Background update notifications")
                                .icon("refresh")
                                .description(if d.has_systemctl {
                                    "Runs `installxs --notify-updates` every 6 hours via systemd user timer."
                                } else {
                                    "Requires systemd user session (`systemctl --user`) for scheduled checks."
                                })
                                .control(timer_switch),
                        );
                        if d.aur_helpers.len() > 1 {
                            let active_helper = d
                                .active_aur_helper(self.preferred_aur_helper.as_deref())
                                .unwrap_or(d.aur_helpers[0].as_str());
                            let helper_idx = d
                                .aur_helpers
                                .iter()
                                .position(|h| h == active_helper)
                                .unwrap_or(0);
                            let helpers_list = d.aur_helpers.clone();
                            let aur_view = cx.entity().downgrade();
                            let seg = SegmentedButtons::new(
                                "set_aur_helper_seg",
                                d.aur_helpers.iter().map(|h| Segment::label(h.clone())),
                                helper_idx,
                            )
                            .sliding(true)
                            .on_change(move |ix, _, cx| {
                                let chosen = helpers_list.get(ix).cloned();
                                let _ = aur_view.update(cx, |this, cx| {
                                    this.set_aur_helper(chosen.clone(), cx);
                                });
                            });
                            grp = grp.custom_row(
                                SettingRow::new("row_aur_helper", "Preferred AUR helper")
                                    .icon("branch")
                                    .description("Choose which AUR helper InstallXS uses for searches and upgrades.")
                                    .control(seg),
                            );
                        }
                        grp.custom_row(
                            SettingRow::new("row_health", "System privileges & database lock")
                                .icon("shield")
                                .description("Checks Polkit graphical auth agent and detects stale Pacman db.lck locks.")
                                .control(health_control),
                        )
                    })
                    .child(
                        ListGroup::new()
                            .title("System & Launcher")
                            .custom_row(
                                SettingRow::new("row_sweeper", "System cache & orphan sweeper")
                                    .icon("trash")
                                    .description(sweeper_desc)
                                    .control(sweeper_btn),
                            )
                            .custom_row(
                                SettingRow::new("row_desktop_db", "Desktop launcher database")
                                    .icon("refresh")
                                    .description("Rebuild ~/.local/share/applications desktop entry cache.")
                                    .control(refresh_db_btn),
                            )
                            .custom_row(
                                SettingRow::new("row_rescan", "Installed catalog")
                                    .icon("blocks")
                                    .description(format!(
                                        "{} apps currently indexed across all package sources.",
                                        self.source_counts.total
                                    ))
                                    .control(rescan_btn),
                            ),
                    )
                    .child(
                        ListGroup::new()
                            .title("Backup & Portability")
                            .custom_row(
                                SettingRow::new("row_backup", "Export machine bundle")
                                    .icon("export")
                                    .description(self.backup_status.clone().unwrap_or_else(|| {
                                        "Save system packages, AUR, Flatpak & managed apps to ~/installxs-backup.json"
                                            .to_string()
                                    }))
                                    .control(export_btn),
                            )
                            .custom_row(
                                SettingRow::new("row_restore", "Restore from backup")
                                    .icon("import")
                                    .description("Compare a backup JSON against this machine and install missing apps.")
                                    .control(restore_btn),
                            ),
                    )
                    .child(
                        ListGroup::new()
                            .title("About InstallXS")
                            .row("Version", env!("CARGO_PKG_VERSION"))
                            .row(
                                "Detected OS",
                                format!("{} ({})", d.os_name, d.pm.label()),
                            )
                            .row(
                                "Data folder",
                                db::data_dir().to_string_lossy().to_string(),
                            ),
                    ),
            )
    }

    fn render_toast(&self, cx: &mut Context<Self>, s: Scheme) -> Option<AnyElement> {
        let (msg, is_error) = self.toast.as_ref()?;
        if !*is_error {
            return Some(
                div()
                    .absolute()
                    .bottom_5()
                    .right_6()
                    .max_w(px(460.))
                    .child(
                        Toast::new("app_toast", msg.clone()).action(
                            "Dismiss",
                            cx.listener(|this, _, _, cx| {
                                this.toast = None;
                                cx.notify();
                            }),
                        ),
                    )
                    .into_any_element(),
            );
        }

        Some(
            div()
                .absolute()
                .bottom_5()
                .right_6()
                .max_w(px(460.))
                .px_4()
                .py_3()
                .rounded(px(14.))
                .bg(s.error_container)
                .shadow(theme::modal_shadow())
                .flex()
                .items_center()
                .justify_between()
                .gap_3()
                .child(
                    div()
                        .flex_1()
                        .min_w_0()
                        .text_size(px(13.))
                        .font_weight(FontWeight::MEDIUM)
                        .text_color(s.on_error_container)
                        .child(msg.clone()),
                )
                .child(
                    IconButton::new("toast_close_btn", "x")
                        .size(px(24.))
                        .on_click(cx.listener(|this, _, _, cx| {
                            this.toast = None;
                            cx.notify();
                        })),
                )
                .into_any_element(),
        )
    }
}

impl Render for AppView {
    fn render(&mut self, window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let s = *Theme::of(cx);
        let vw: f32 = window.viewport_size().width.into();
        let content_w = (vw - 236.0 - 48.0).max(280.0);
        let computed_cols = (((content_w + 12.0) / 292.0).floor() as usize).clamp(1, 4);
        if computed_cols != self.grid_cols {
            self.grid_cols = computed_cols;
            self.sync_list_state(false);
        }

        let toast_el = self.render_toast(cx, s);
        let details_modal = self
            .selected_app
            .clone()
            .map(|app| self.render_app_details_modal(window, app, cx, s));
        let uninstall_modal = self
            .uninstall_target
            .clone()
            .map(|app| self.render_uninstall_modal(window, app, cx, s));
        let restore_modal = self
            .restore_plan
            .clone()
            .map(|plan| self.render_restore_modal(window, plan, cx, s));
        let cleaner_modal = self
            .cleaner_open
            .then(|| self.render_cleaner_modal(window, cx, s));
        let notes_sheet = self
            .inspecting_update
            .clone()
            .map(|upd| self.render_update_notes_sheet(upd, cx, s));
        let pkgbuild_sheet = self
            .pkgbuild_target
            .clone()
            .map(|pkg| self.render_pkgbuild_sheet(pkg, cx, s));
        let log_sheet = self.log_sheet_open.then(|| self.render_log_sheet(cx, s));

        div()
            .id("installxs_root")
            .track_focus(&self.focus_handle)
            .size_full()
            .relative()
            .bg(s.surface)
            .text_color(s.on_surface)
            .on_drop::<ExternalPaths>(cx.listener(|this, paths: &ExternalPaths, _, cx| {
                this.handle_file_drop(paths, cx);
            }))
            .on_key_down(cx.listener(|this, ev: &KeyDownEvent, window, cx| {
                if ev.keystroke.modifiers.control && ev.keystroke.key.eq_ignore_ascii_case("k") {
                    if this.palette_open {
                        this.palette_open = false;
                        cx.notify();
                    } else {
                        this.open_command_palette(window, cx);
                    }
                    return;
                }
                if ev.keystroke.key == "escape" {
                    if this.palette_open {
                        this.palette_open = false;
                        cx.notify();
                    } else if this.cleaner_open {
                        this.close_cleaner_modal(cx);
                    } else if this.restore_plan.is_some() {
                        this.close_restore_modal(cx);
                    } else if this.pkgbuild_target.is_some() {
                        this.close_pkgbuild_sheet(cx);
                    } else if this.log_sheet_open {
                        this.log_sheet_open = false;
                        cx.notify();
                    } else if this.inspecting_update.is_some() {
                        this.inspecting_update = None;
                        cx.notify();
                    } else if this.uninstall_target.is_some() {
                        this.close_uninstall_modal(cx);
                    } else if this.selected_app.is_some() {
                        if this.editing_update_source {
                            this.editing_update_source = false;
                            cx.notify();
                        } else {
                            this.close_app_details(cx);
                        }
                    } else if this.toast.is_some() {
                        this.toast = None;
                        cx.notify();
                    }
                }
            }))
            .flex()
            .child(self.render_sidebar(cx, s))
            .child(
                div()
                    .flex_1()
                    .min_w_0()
                    .h_full()
                    .flex()
                    .flex_col()
                    .child(self.render_header(cx, s))
                    .child(match self.active_tab {
                        NavTab::Apps | NavTab::Managed => {
                            self.render_library_view(cx, s).into_any_element()
                        }
                        NavTab::Updates => self.render_updates_view(cx, s).into_any_element(),
                        NavTab::Discover => self.render_discover_view(cx, s).into_any_element(),
                        NavTab::DropInstall => {
                            self.render_installer_view(cx, s).into_any_element()
                        }
                        NavTab::Settings => self.render_settings_view(cx, s).into_any_element(),
                    }),
            )
            .when_some(toast_el, |root, t| root.child(t))
            .when_some(details_modal, |root, modal| root.child(modal))
            .when_some(uninstall_modal, |root, modal| root.child(modal))
            .when_some(restore_modal, |root, modal| root.child(modal))
            .when_some(cleaner_modal, |root, modal| root.child(modal))
            .when_some(notes_sheet, |root, sheet| root.child(sheet))
            .when_some(pkgbuild_sheet, |root, sheet| root.child(sheet))
            .when_some(log_sheet, |root, sheet| root.child(sheet))
            .when(self.palette_open, |root| root.child(self.palette.clone()))
    }
}
