use gpui::{
    div, prelude::*, px, AnyElement, ClipboardItem, Context, FontWeight, IntoElement, MouseButton,
    ParentElement, Styled, Window,
};
use gpui_m3::motion::{self, Spring};
use gpui_m3::theme::alpha;
use gpui_m3::{
    Badge, BottomSheet, Button, ButtonSize, Checkbox, CodeBlock, CodeOutput, Divider,
    ExpandableCard, FavStar, Icon, LoadingIndicator, Markdown, Scheme, Switch, Tone,
    WavyProgress,
};

use crate::catalog::backup::RestorePlan;
use crate::models::{AppSource, AvailableUpdate, InstalledApp};

use super::theme::{
    format_file_size, modal_shadow, render_app_icon_sized, render_source_badge,
};
use super::{AppView, JobKind};

impl AppView {
    pub(super) fn render_app_details_modal(
        &self,
        window: &mut Window,
        app: InstalledApp,
        cx: &mut Context<Self>,
        s: Scheme,
    ) -> AnyElement {
        let viewport = window.viewport_size();
        let app_for_uninstall = app.clone();
        let app_for_launch = app.clone();
        let app_for_folder = app.clone();
        let p = motion::entrance("app_details_modal", Spring::SPATIAL_FAST, 0., window, cx);

        let is_checking_release = self.is_job_running(|k| {
            matches!(k, JobKind::CheckSingleRelease(name) if name == &app.name)
        });
        let updating_progress = self.active_job.as_ref().and_then(|job| match &job.kind {
            JobKind::UpdatePackage(name) if name == &app.name => Some(job.progress.clone()),
            _ => None,
        });

        let has_update = self.app_update_info.is_some();
        let is_pinned = self.is_app_pinned(&app.id);
        let pin_id = app.id.clone();
        let pin_view = cx.entity().downgrade();

        div()
            .id("details_modal_scrim")
            .absolute()
            .inset_0()
            .bg(alpha(s.scrim, 0.55))
            .flex()
            .items_center()
            .justify_center()
            .on_click(cx.listener(|this, _, _, cx| {
                this.close_app_details(cx);
            }))
            .child(
                div()
                    .id("details_modal_card")
                    .relative()
                    .top(px((1. - p) * 14.))
                    .opacity(p.clamp(0., 1.))
                    .w(px(560.))
                    .max_w(viewport.width - px(48.))
                    .max_h(viewport.height - px(56.))
                    .p_6()
                    .rounded(px(28.))
                    .bg(s.surface_container_high)
                    .border_1()
                    .border_color(s.outline_variant)
                    .shadow(modal_shadow())
                    .flex()
                    .flex_col()
                    .gap_4()
                    .on_mouse_down(MouseButton::Left, |_, _, cx| cx.stop_propagation())
                    .on_click(|_, _, cx| cx.stop_propagation())
                    // Pinned Header
                    .child(
                        div()
                            .flex_none()
                            .flex()
                            .items_center()
                            .justify_between()
                            .gap_3()
                            .child(
                                div()
                                    .flex_1()
                                    .min_w_0()
                                    .flex()
                                    .items_center()
                                    .gap_3p5()
                                    .child(render_app_icon_sized(app.icon.as_ref(), &app.name, &s, 48.))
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
                                                            .font_weight(FontWeight::BOLD)
                                                            .text_size(px(18.))
                                                            .text_color(s.on_surface)
                                                            .truncate()
                                                            .child(app.name.clone()),
                                                    )
                                                    .when_some(app.version.as_ref(), |row, ver| {
                                                        row.child(
                                                            div()
                                                                .px_2()
                                                                .py_0p5()
                                                                .rounded_full()
                                                                .bg(s.surface_container_highest)
                                                                .text_size(px(10.5))
                                                                .text_color(s.on_surface_variant)
                                                                .flex_shrink_0()
                                                                .child(format!("v{ver}")),
                                                        )
                                                    })
                                                    .child(
                                                        FavStar::new("details_pin_star", is_pinned)
                                                            .on_toggle(move |_, _, cx| {
                                                                let _ = pin_view.update(cx, |this, cx| {
                                                                    this.toggle_pin_app(&pin_id, cx);
                                                                });
                                                            }),
                                                    ),
                                            )
                                            .child(
                                                div()
                                                    .text_size(px(12.5))
                                                    .text_color(s.on_surface_variant)
                                                    .line_clamp(2)
                                                    .child(
                                                        app.comment
                                                            .clone()
                                                            .unwrap_or_else(|| "Installed application".to_string()),
                                                    ),
                                            ),
                                    ),
                            )
                            .child(render_source_badge(&app.source, s)),
                    )
                    // Scrollable Body (keeps buttons reachable for very long paths/commands)
                    .child(
                        div()
                            .id("details_modal_scroll")
                            .flex_1()
                            .min_h_0()
                            .overflow_y_scroll()
                            .flex()
                            .flex_col()
                            .gap_3()
                            // Details Well
                            .child(
                                div()
                                    .p_4()
                                    .rounded(px(16.))
                                    .bg(s.surface_container)
                                    .border_1()
                                    .border_color(s.outline_variant)
                                    .flex()
                                    .flex_col()
                                    .gap_3()
                                    .child(
                                        div()
                                            .flex()
                                            .flex_col()
                                            .gap_1()
                                            .min_w_0()
                                            .child(
                                                div()
                                                    .text_size(px(11.5))
                                                    .font_weight(FontWeight::SEMIBOLD)
                                                    .text_color(s.primary)
                                                    .child("Launch command"),
                                            )
                                            .child(
                                                div()
                                                    .p_2p5()
                                                    .rounded(px(10.))
                                                    .bg(s.surface_container_lowest)
                                                    .text_size(px(11.5))
                                                    .text_color(s.on_surface)
                                                    .child(app.exec.clone().unwrap_or_else(|| app.id.clone())),
                                            ),
                                    )
                                    .when_some(app.desktop_file.clone(), |el, desk| {
                                        el.child(
                                            div()
                                                .flex()
                                                .flex_col()
                                                .gap_1()
                                                .min_w_0()
                                                .child(
                                                    div()
                                                        .text_size(px(11.5))
                                                        .font_weight(FontWeight::SEMIBOLD)
                                                        .text_color(s.primary)
                                                        .child("Desktop launcher"),
                                                )
                                                .child(
                                                    div()
                                                        .p_2p5()
                                                        .rounded(px(10.))
                                                        .bg(s.surface_container_lowest)
                                                        .text_size(px(11.5))
                                                        .text_color(s.on_surface)
                                                        .child(desk.to_string_lossy().to_string()),
                                                ),
                                        )
                                    })
                                    .when(app.is_managed_by_installxs || app.installed_size.is_some(), |el| {
                                        let meta_line = match (app.is_managed_by_installxs, app.installed_size) {
                                            (true, Some(sz)) if sz > 0 => format!(
                                                "Managed by InstallXS · {} files · {}",
                                                app.installed_files.len(),
                                                format_file_size(sz)
                                            ),
                                            (true, _) => format!(
                                                "Managed by InstallXS · {} tracked files",
                                                app.installed_files.len()
                                            ),
                                            (false, Some(sz)) if sz > 0 => {
                                                format!("Installed size: {}", format_file_size(sz))
                                            }
                                            _ => String::new(),
                                        };
                                        el.when(!meta_line.is_empty(), |box_el| {
                                            box_el.child(
                                                div()
                                                    .text_size(px(11.5))
                                                    .text_color(s.on_surface_variant)
                                                    .child(meta_line),
                                            )
                                        })
                                    }),
                            )
                            // Release Channel Tracking Box (uses cached self.selected_app_source)
                            .child({
                                let source_opt = self.selected_app_source.as_ref();
                                let is_editing = self.editing_update_source;
                                let upd_opt = self.app_update_info.clone();

                                div()
                                    .p_4()
                                    .rounded(px(16.))
                                    .bg(s.surface_container)
                                    .border_1()
                                    .border_color(s.outline_variant)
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
                                                    .flex()
                                                    .items_center()
                                                    .gap_2()
                                                    .child(Icon::new("branch").size(px(16.)).color(s.primary))
                                                    .child(
                                                        div()
                                                            .text_size(px(13.))
                                                            .font_weight(FontWeight::SEMIBOLD)
                                                            .text_color(s.on_surface)
                                                            .child("Release updates"),
                                                    ),
                                            )
                                            .when_some(source_opt, |header, src| {
                                                header.child(
                                                    div()
                                                        .px_2p5()
                                                        .py_0p5()
                                                        .rounded_full()
                                                        .bg(s.primary_container)
                                                        .text_color(s.on_primary_container)
                                                        .text_size(px(10.5))
                                                        .font_weight(FontWeight::BOLD)
                                                        .child(src.provider.label()),
                                                )
                                            }),
                                    )
                                    .when(is_editing || source_opt.is_none(), |b| {
                                        b.child(
                                            div()
                                                .flex()
                                                .flex_col()
                                                .gap_2()
                                                .child(
                                                    div()
                                                        .text_size(px(12.))
                                                        .text_color(s.on_surface_variant)
                                                        .child("Enter a GitHub or GitLab repo (e.g. imputnet/helium-linux):"),
                                                )
                                                .child(
                                                    div()
                                                        .px_3()
                                                        .py_2()
                                                        .rounded(px(10.))
                                                        .bg(s.surface_container_lowest)
                                                        .border_1()
                                                        .border_color(s.outline_variant)
                                                        .child(self.update_source_field.clone()),
                                                )
                                                .child(
                                                    div()
                                                        .flex()
                                                        .items_center()
                                                        .gap_2()
                                                        .child(
                                                            Button::new("btn_save_source", "Save source")
                                                                .tonal()
                                                                .size(ButtonSize::Small)
                                                                .on_click(cx.listener(|this, _, _, cx| {
                                                                    this.save_current_app_update_source(cx);
                                                                })),
                                                        )
                                                        .when(source_opt.is_some(), |row| {
                                                            row.child(
                                                                Button::new("btn_cancel_source", "Cancel")
                                                                    .text()
                                                                    .size(ButtonSize::Small)
                                                                    .on_click(cx.listener(|this, _, _, cx| {
                                                                        this.editing_update_source = false;
                                                                        cx.notify();
                                                                    })),
                                                            )
                                                        }),
                                                ),
                                        )
                                    })
                                    .when_some(source_opt.filter(|_| !is_editing), |b, src| {
                                        let repo_for_edit = src.repo_or_url.clone();
                                        b.child(
                                            div()
                                                .flex()
                                                .flex_col()
                                                .gap_2p5()
                                                .child(
                                                    div()
                                                        .flex()
                                                        .flex_wrap()
                                                        .items_center()
                                                        .justify_between()
                                                        .gap_2()
                                                        .child(
                                                            div()
                                                                .text_size(px(12.5))
                                                                .font_weight(FontWeight::MEDIUM)
                                                                .text_color(s.on_surface)
                                                                .child(src.repo_or_url.clone()),
                                                        )
                                                        .child(
                                                            div()
                                                                .flex()
                                                                .items_center()
                                                                .gap_1p5()
                                                                .child(
                                                                    Button::new(
                                                                        "btn_chk_app",
                                                                        if is_checking_release {
                                                                            "Checking…"
                                                                        } else {
                                                                            "Check"
                                                                        },
                                                                    )
                                                                    .tonal()
                                                                    .size(ButtonSize::Small)
                                                                    .on_click(cx.listener(|this, _, _, cx| {
                                                                        this.check_single_app_update(cx);
                                                                    })),
                                                                )
                                                                .child(
                                                                    Button::new("btn_edit_source", "Edit")
                                                                        .outlined()
                                                                        .size(ButtonSize::Small)
                                                                        .on_click(cx.listener(move |this, _, _, cx| {
                                                                            this.begin_edit_update_source(repo_for_edit.clone(), cx);
                                                                        })),
                                                                )
                                                                .child(
                                                                    Button::new("btn_unlink_source", "Unlink")
                                                                        .text()
                                                                        .size(ButtonSize::Small)
                                                                        .on_click(cx.listener(|this, _, _, cx| {
                                                                            this.unlink_update_source(cx);
                                                                        })),
                                                                ),
                                                        ),
                                                )
                                                .when_some(updating_progress.clone(), |box_el, prog| {
                                                    box_el.child(
                                                        div()
                                                            .p_3()
                                                            .rounded(px(12.))
                                                            .bg(s.surface_container_high)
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
                                                                            .text_size(px(12.))
                                                                            .font_weight(FontWeight::SEMIBOLD)
                                                                            .text_color(s.primary)
                                                                            .child(prog.label),
                                                                    )
                                                                    .child(
                                                                        Button::new("btn_cancel_modal_upd", "Cancel")
                                                                            .text()
                                                                            .size(ButtonSize::Tiny)
                                                                            .on_click(cx.listener(|this, _, _, cx| {
                                                                                this.cancel_active_job(cx);
                                                                            })),
                                                                    ),
                                                            )
                                                            .child(WavyProgress::new("modal_upd_prog", prog.fraction))
                                                            .when(!prog.detail.is_empty(), |col| {
                                                                col.child(
                                                                    div()
                                                                        .text_size(px(11.))
                                                                        .text_color(s.on_surface_variant)
                                                                        .child(prog.detail),
                                                                )
                                                            }),
                                                    )
                                                })
                                                .when_some(upd_opt.filter(|_| updating_progress.is_none()), |box_el, upd| {
                                                    let upd_copy = upd.clone();
                                                    box_el.child(
                                                        div()
                                                            .p_3()
                                                            .rounded(px(12.))
                                                            .bg(alpha(s.primary_container, 0.45))
                                                            .border_1()
                                                            .border_color(s.primary)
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
                                                                            .flex()
                                                                            .items_center()
                                                                            .gap_2()
                                                                            .child(
                                                                                div()
                                                                                    .text_size(px(12.5))
                                                                                    .font_weight(FontWeight::BOLD)
                                                                                    .text_color(s.primary)
                                                                                    .child(format!("Version {} available", upd.new_version)),
                                                                            )
                                                                            .when_some(upd.download_size, |row, sz| {
                                                                                row.child(
                                                                                    div()
                                                                                        .text_size(px(11.5))
                                                                                        .text_color(s.on_surface_variant)
                                                                                        .child(format_file_size(sz)),
                                                                                )
                                                                            })
                                                                            .when(upd.checksum_url.is_some(), |row| {
                                                                                row.child(Badge::tonal(Tone::Tertiary, "SHA256"))
                                                                            }),
                                                                    )
                                                                    .child(
                                                                        Button::new(
                                                                            "btn_update_modal",
                                                                            format!("Update to {}", upd.new_version),
                                                                        )
                                                                        .filled()
                                                                        .size(ButtonSize::Small)
                                                                        .on_click(cx.listener(move |this, _, _, cx| {
                                                                            this.update_single_package(upd_copy.clone(), cx);
                                                                        })),
                                                                    ),
                                                            )
                                                            .child(
                                                                div()
                                                                    .text_size(px(11.))
                                                                    .text_color(s.success)
                                                                    .child(if upd.checksum_url.is_some() {
                                                                        "In-place update verifies SHA256 and keeps ~/.config settings intact."
                                                                    } else {
                                                                        "In-place update keeps ~/.config settings, tabs, and profiles intact."
                                                                    }),
                                                            )
                                                            .when_some(
                                                                upd.release_notes
                                                                    .as_ref()
                                                                    .filter(|n| !n.trim().is_empty()),
                                                                |box_el, notes| {
                                                                    let view = cx.entity().downgrade();
                                                                    box_el.child(
                                                                        ExpandableCard::new("details_notes_card")
                                                                            .plain(true)
                                                                            .open(self.details_notes_open)
                                                                            .header(
                                                                                div()
                                                                                    .text_size(px(12.))
                                                                                    .font_weight(FontWeight::SEMIBOLD)
                                                                                    .text_color(s.on_surface)
                                                                                    .child("Release notes"),
                                                                            )
                                                                            .on_toggle(move |open, _, cx| {
                                                                                let _ = view.update(cx, |this, cx| {
                                                                                    this.details_notes_open = open;
                                                                                    cx.notify();
                                                                                });
                                                                            })
                                                                            .child(
                                                                                div()
                                                                                    .id("details_notes_md_scroll")
                                                                                    .max_h(px(180.))
                                                                                    .overflow_y_scroll()
                                                                                    .child(
                                                                                        Markdown::new(
                                                                                            "details_notes_md",
                                                                                            notes.clone(),
                                                                                        )
                                                                                        .text_size(px(12.)),
                                                                                    ),
                                                                            ),
                                                                    )
                                                                },
                                                            ),
                                                    )
                                                })
                                                .when_some(
                                                    self.selected_app_rollback
                                                        .as_ref()
                                                        .filter(|_| updating_progress.is_none())
                                                        .cloned(),
                                                    |box_el, rb| {
                                                        box_el.child(
                                                            div()
                                                                .p_2p5()
                                                                .rounded(px(12.))
                                                                .bg(s.surface_container_high)
                                                                .flex()
                                                                .items_center()
                                                                .justify_between()
                                                                .gap_2()
                                                                .child(
                                                                    div()
                                                                        .text_size(px(11.5))
                                                                        .text_color(s.on_surface_variant)
                                                                        .child(format!(
                                                                            "Rollback ready: v{}",
                                                                            rb.previous_version
                                                                        )),
                                                                )
                                                                .child(
                                                                    Button::new(
                                                                        "btn_rollback_app",
                                                                        format!("Rollback to {}", rb.previous_version),
                                                                    )
                                                                    .outlined()
                                                                    .size(ButtonSize::Tiny)
                                                                    .on_click(cx.listener(|this, _, _, cx| {
                                                                        this.rollback_current_app(cx);
                                                                    })),
                                                                ),
                                                        )
                                                    },
                                                ),
                                        )
                                    })
                            })
                            // Desktop Launcher & Wayland Flags Editor
                            .when(app.desktop_file.is_some(), |col| {
                                let launch_view = cx.entity().downgrade();
                                col.child(
                                    ExpandableCard::new("details_launch_card")
                                        .open(self.details_launch_open)
                                        .header(
                                            div()
                                                .flex()
                                                .items_center()
                                                .gap_2()
                                                .child(Icon::new("terminal").size(px(15.)).color(s.primary))
                                                .child(
                                                    div()
                                                        .text_size(px(13.))
                                                        .font_weight(FontWeight::SEMIBOLD)
                                                        .text_color(s.on_surface)
                                                        .child("Launcher & Wayland flags"),
                                                ),
                                        )
                                        .on_toggle(move |open, _, cx| {
                                            let _ = launch_view.update(cx, |this, cx| {
                                                this.details_launch_open = open;
                                                cx.notify();
                                            });
                                        })
                                        .child(
                                            div()
                                                .pt_2()
                                                .flex()
                                                .flex_col()
                                                .gap_2p5()
                                                .child(
                                                    div()
                                                        .flex()
                                                        .flex_col()
                                                        .gap_1()
                                                        .child(
                                                            div()
                                                                .text_size(px(11.))
                                                                .text_color(s.on_surface_variant)
                                                                .child("Display Name"),
                                                        )
                                                        .child(
                                                            div()
                                                                .px_3()
                                                                .py_1p5()
                                                                .rounded(px(10.))
                                                                .bg(s.surface_container_lowest)
                                                                .border_1()
                                                                .border_color(s.outline_variant)
                                                                .child(self.launch_name_field.clone()),
                                                        ),
                                                )
                                                .child(
                                                    div()
                                                        .flex()
                                                        .flex_col()
                                                        .gap_1()
                                                        .child(
                                                            div()
                                                                .text_size(px(11.))
                                                                .text_color(s.on_surface_variant)
                                                                .child("Exec Command & Flags"),
                                                        )
                                                        .child(
                                                            div()
                                                                .px_3()
                                                                .py_1p5()
                                                                .rounded(px(10.))
                                                                .bg(s.surface_container_lowest)
                                                                .border_1()
                                                                .border_color(s.outline_variant)
                                                                .child(self.launch_exec_field.clone()),
                                                        ),
                                                )
                                                .child(
                                                    div()
                                                        .flex()
                                                        .flex_wrap()
                                                        .items_center()
                                                        .justify_between()
                                                        .gap_2()
                                                        .child(
                                                            div()
                                                                .flex()
                                                                .items_center()
                                                                .gap_1p5()
                                                                .child(
                                                                    Button::new("flag_wayland", "+ Wayland")
                                                                        .outlined()
                                                                        .size(ButtonSize::Tiny)
                                                                        .on_click(cx.listener(|this, _, _, cx| {
                                                                            this.append_launch_flag(
                                                                                "--ozone-platform-hint=auto",
                                                                                cx,
                                                                            );
                                                                        })),
                                                                )
                                                                .child(
                                                                    Button::new("flag_ime", "+ Wayland IME")
                                                                        .outlined()
                                                                        .size(ButtonSize::Tiny)
                                                                        .on_click(cx.listener(|this, _, _, cx| {
                                                                            this.append_launch_flag(
                                                                                "--enable-wayland-ime",
                                                                                cx,
                                                                            );
                                                                        })),
                                                                ),
                                                        )
                                                        .child(
                                                            Button::new("save_launcher_btn", "Save launcher")
                                                                .tonal()
                                                                .size(ButtonSize::Small)
                                                                .on_click(cx.listener(|this, _, _, cx| {
                                                                    this.save_desktop_launch_options(cx);
                                                                })),
                                                        ),
                                                ),
                                        ),
                                )
                            })
                            // Flatpak Permissions Manager (Flatseal-lite)
                            .when(app.source == AppSource::Flatpak, |col| {
                                let fp_view = cx.entity().downgrade();
                                let fp_id = app
                                    .package_name
                                    .clone()
                                    .unwrap_or_else(|| {
                                        app.id.strip_prefix("flatpak:").unwrap_or(&app.id).to_string()
                                    });
                                col.child(
                                    ExpandableCard::new("details_fp_perms_card")
                                        .open(self.details_perms_open)
                                        .header(
                                            div()
                                                .flex()
                                                .items_center()
                                                .gap_2()
                                                .child(Icon::new("shield").size(px(15.)).color(s.primary))
                                                .child(
                                                    div()
                                                        .text_size(px(13.))
                                                        .font_weight(FontWeight::SEMIBOLD)
                                                        .text_color(s.on_surface)
                                                        .child("Flatpak sandbox permissions"),
                                                ),
                                        )
                                        .on_toggle(move |open, _, cx| {
                                            let fp_id_inner = fp_id.clone();
                                            let _ = fp_view.update(cx, |this, cx| {
                                                this.details_perms_open = open;
                                                if open && this.flatpak_permissions.is_empty() && !this.flatpak_perms_loading {
                                                    this.load_selected_flatpak_permissions(fp_id_inner, cx);
                                                } else {
                                                    cx.notify();
                                                }
                                            });
                                        })
                                        .child(
                                            div()
                                                .pt_2()
                                                .flex()
                                                .flex_col()
                                                .gap_2()
                                                .when(self.flatpak_perms_loading, |el| {
                                                    el.child(
                                                        div()
                                                            .py_2()
                                                            .flex()
                                                            .items_center()
                                                            .gap_2()
                                                            .child(LoadingIndicator::new().size(px(20.)))
                                                            .child(
                                                                div()
                                                                    .text_size(px(12.))
                                                                    .text_color(s.on_surface_variant)
                                                                    .child("Reading Flatpak sandbox overrides…"),
                                                            ),
                                                    )
                                                })
                                                .when(!self.flatpak_perms_loading, |el| {
                                                    el.children(self.flatpak_permissions.iter().enumerate().map(
                                                        |(i, perm)| {
                                                            let sw_view = cx.entity().downgrade();
                                                            let flag_on = perm.flag_on;
                                                            let flag_off = perm.flag_off;
                                                            div()
                                                                .flex()
                                                                .items_center()
                                                                .justify_between()
                                                                .gap_3()
                                                                .py_1()
                                                                .child(
                                                                    div()
                                                                        .flex_1()
                                                                        .min_w_0()
                                                                        .flex()
                                                                        .flex_col()
                                                                        .child(
                                                                            div()
                                                                                .text_size(px(12.5))
                                                                                .font_weight(FontWeight::MEDIUM)
                                                                                .text_color(s.on_surface)
                                                                                .child(perm.label),
                                                                        )
                                                                        .child(
                                                                            div()
                                                                                .text_size(px(11.))
                                                                                .text_color(s.on_surface_variant)
                                                                                .child(perm.description),
                                                                        ),
                                                                )
                                                                .child(
                                                                    Switch::new(
                                                                        gpui::SharedString::from(format!(
                                                                            "fp_perm_sw_{}",
                                                                            perm.key
                                                                        )),
                                                                        perm.enabled,
                                                                    )
                                                                        .compact(true)
                                                                        .on_toggle(move |next, _, cx| {
                                                                            let flag = if next { flag_on } else { flag_off };
                                                                            let _ = sw_view.update(cx, |this, cx| {
                                                                                this.toggle_flatpak_perm(i, next, flag, cx);
                                                                            });
                                                                        }),
                                                                )
                                                        },
                                                    ))
                                                }),
                                        ),
                                )
                            }),
                    )
                    // Pinned Action Footer
                    .child(Divider::horizontal())
                    .child(
                        div()
                            .flex_none()
                            .flex()
                            .items_center()
                            .justify_between()
                            .pt_1()
                            .child(
                                Button::new("close_details", "Close")
                                    .text()
                                    .on_click(cx.listener(|this, _, _, cx| {
                                        this.close_app_details(cx);
                                    })),
                            )
                            .child(
                                div()
                                    .flex()
                                    .items_center()
                                    .gap_2()
                                    .child(
                                        Button::new("un_details", "Uninstall…")
                                            .outlined()
                                            .on_click(cx.listener(move |this, _, _, cx| {
                                                let a = app_for_uninstall.clone();
                                                this.close_app_details(cx);
                                                this.prepare_uninstall(a, cx);
                                            })),
                                    )
                                    .when(app_for_folder.install_path.is_some() || app_for_folder.desktop_file.is_some(), |row| {
                                        row.child(
                                            Button::new("reveal_details", "Files")
                                                .tonal()
                                                .on_click(cx.listener(move |this, _, _, _| {
                                                    this.reveal_folder(&app_for_folder);
                                                })),
                                        )
                                    })
                                    .child({
                                        let btn = Button::new("launch_details", "Launch")
                                            .on_click(cx.listener(move |this, _, _, _| {
                                                this.launch_app(&app_for_launch);
                                            }));
                                        if has_update { btn.tonal() } else { btn.filled() }
                                    }),
                            ),
                    ),
            )
            .into_any_element()
    }

    pub(super) fn render_uninstall_modal(
        &self,
        window: &mut Window,
        app: InstalledApp,
        cx: &mut Context<Self>,
        s: Scheme,
    ) -> AnyElement {
        let viewport = window.viewport_size();
        let is_managed = app.is_managed_by_installxs;
        let file_count = app.installed_files.len();
        let residuals_opt = self.uninstall_residuals.as_ref();
        let selected_indices = &self.selected_residual_indices;
        let is_scanning_residuals = self.residual_scan_loading;

        let uninstall_progress = self.active_job.as_ref().and_then(|job| match &job.kind {
            JobKind::UninstallApp(name) if name == &app.name => Some(job.progress.clone()),
            _ => None,
        });

        let total_freed_bytes: u64 = residuals_opt
            .map(|res| {
                res.targets
                    .iter()
                    .enumerate()
                    .filter(|(idx, _)| selected_indices.contains(idx))
                    .map(|(_, t)| t.size_bytes)
                    .sum()
            })
            .unwrap_or(0);

        let targets = residuals_opt.map(|r| r.targets.clone()).unwrap_or_default();
        let has_residuals = !targets.is_empty();
        let p = motion::entrance("uninstall_modal", Spring::SPATIAL_FAST, 0., window, cx);

        div()
            .id("uninstall_modal_scrim")
            .absolute()
            .inset_0()
            .bg(alpha(s.scrim, 0.55))
            .flex()
            .items_center()
            .justify_center()
            .on_click(cx.listener(|this, _, _, cx| {
                this.close_uninstall_modal(cx);
            }))
            .child(
                div()
                    .id("uninstall_modal_card")
                    .relative()
                    .top(px((1. - p) * 14.))
                    .opacity(p.clamp(0., 1.))
                    .w(px(560.))
                    .max_w(viewport.width - px(48.))
                    .max_h(viewport.height - px(56.))
                    .p_6()
                    .rounded(px(28.))
                    .bg(s.surface_container_high)
                    .border_1()
                    .border_color(s.outline_variant)
                    .shadow(modal_shadow())
                    .flex()
                    .flex_col()
                    .gap_4()
                    .on_mouse_down(MouseButton::Left, |_, _, cx| cx.stop_propagation())
                    .on_click(|_, _, cx| cx.stop_propagation())
                    // Header
                    .child(
                        div()
                            .flex_none()
                            .flex()
                            .items_center()
                            .justify_between()
                            .gap_3()
                            .child(
                                div()
                                    .flex_1()
                                    .min_w_0()
                                    .flex()
                                    .items_center()
                                    .gap_3()
                                    .child(
                                        div()
                                            .size(px(44.))
                                            .rounded(px(14.))
                                            .bg(s.error_container)
                                            .flex()
                                            .items_center()
                                            .justify_center()
                                            .flex_shrink_0()
                                            .child(Icon::new("trash").size(px(22.)).color(s.on_error_container)),
                                    )
                                    .child(
                                        div()
                                            .flex_1()
                                            .min_w_0()
                                            .flex()
                                            .flex_col()
                                            .gap_0p5()
                                            .child(
                                                div()
                                                    .text_size(px(18.))
                                                    .font_weight(FontWeight::BOLD)
                                                    .text_color(s.on_surface)
                                                    .truncate()
                                                    .child(format!("Uninstall {}", app.name)),
                                            )
                                            .child(
                                                div()
                                                    .text_size(px(12.5))
                                                    .text_color(s.on_surface_variant)
                                                    .child(if is_managed {
                                                        format!("Managed package · {file_count} files")
                                                    } else {
                                                        format!("Source: {}", app.source.label())
                                                    }),
                                            ),
                                    ),
                            )
                            .when(total_freed_bytes > 0, |header| {
                                header.child(
                                    div()
                                        .px_3()
                                        .py_1()
                                        .rounded_full()
                                        .bg(s.error_container)
                                        .text_size(px(11.5))
                                        .font_weight(FontWeight::BOLD)
                                        .text_color(s.on_error_container)
                                        .flex_shrink_0()
                                        .child(format!("Reclaim {}", format_file_size(total_freed_bytes))),
                                )
                            }),
                    )
                    // Status / Scan / Progress
                    .when_some(uninstall_progress.clone(), |col, prog| {
                        col.child(
                            div()
                                .p_4()
                                .rounded(px(14.))
                                .bg(s.surface_container)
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
                                                .text_size(px(13.))
                                                .font_weight(FontWeight::SEMIBOLD)
                                                .text_color(s.on_surface)
                                                .child(prog.label),
                                        )
                                        .child(
                                            Button::new("cancel_running_un", "Cancel")
                                                .text()
                                                .size(ButtonSize::Tiny)
                                                .on_click(cx.listener(|this, _, _, cx| {
                                                    this.cancel_active_job(cx);
                                                })),
                                        ),
                                )
                                .child(WavyProgress::new("un_prog", prog.fraction))
                                .child(
                                    div()
                                        .text_size(px(11.5))
                                        .text_color(s.on_surface_variant)
                                        .child(prog.detail),
                                ),
                        )
                    })
                    .when(uninstall_progress.is_none() && is_scanning_residuals, |col| {
                        col.child(
                            div()
                                .p_5()
                                .rounded(px(14.))
                                .bg(s.surface_container)
                                .flex()
                                .items_center()
                                .gap_3()
                                .child(LoadingIndicator::new().size(px(28.)).contained(true))
                                .child(
                                    div()
                                        .text_size(px(13.))
                                        .text_color(s.on_surface_variant)
                                        .child("Scanning ~/.config, ~/.cache, and app folders…"),
                                ),
                        )
                    })
                    .when(uninstall_progress.is_none() && !is_scanning_residuals, |col| {
                        col.child(
                            div()
                                .text_size(px(13.))
                                .text_color(s.on_surface_variant)
                                .child(if has_residuals {
                                    "Uninstalling removes the application binary. Checked data folders below will also be deleted:"
                                } else {
                                    "No extra config or cache folders found for this application."
                                }),
                        )
                        .when(has_residuals, |el| {
                            el.child(
                                div()
                                    .id("residuals_scroll")
                                    .w_full()
                                    .max_h(px(220.))
                                    .overflow_y_scroll()
                                    .flex()
                                    .flex_col()
                                    .gap_2()
                                    .p_2()
                                    .rounded(px(16.))
                                    .bg(s.surface_container)
                                    .border_1()
                                    .border_color(s.outline_variant)
                                    .children(targets.into_iter().enumerate().map(|(idx, target)| {
                                        let is_checked = selected_indices.contains(&idx);
                                        let path_display = target.path.to_string_lossy().to_string();
                                        let size_str = format_file_size(target.size_bytes);

                                        div()
                                            .id(("residual_item", idx))
                                            .w_full()
                                            .p_2p5()
                                            .rounded(px(12.))
                                            .bg(if is_checked {
                                                s.secondary_container
                                            } else {
                                                s.surface_container_low
                                            })
                                            .hover(|h| h.bg(s.surface_container_highest))
                                            .cursor_pointer()
                                            .flex()
                                            .items_center()
                                            .justify_between()
                                            .gap_2()
                                            .on_click(cx.listener(move |this, _, _, cx| {
                                                if this.selected_residual_indices.contains(&idx) {
                                                    this.selected_residual_indices.remove(&idx);
                                                } else {
                                                    this.selected_residual_indices.insert(idx);
                                                }
                                                cx.notify();
                                            }))
                                            .child(
                                                div()
                                                    .flex_1()
                                                    .min_w_0()
                                                    .flex()
                                                    .items_center()
                                                    .gap_2p5()
                                                    .child(Checkbox::new(("res_cb", idx), is_checked))
                                                    .child(
                                                        div()
                                                            .flex_1()
                                                            .min_w_0()
                                                            .flex()
                                                            .flex_col()
                                                            .child(
                                                                div()
                                                                    .text_size(px(12.5))
                                                                    .font_weight(FontWeight::MEDIUM)
                                                                    .text_color(s.on_surface)
                                                                    .truncate()
                                                                    .child(path_display),
                                                            )
                                                            .child(
                                                                div()
                                                                    .text_size(px(11.))
                                                                    .text_color(s.on_surface_variant)
                                                                    .truncate()
                                                                    .child(target.label),
                                                            ),
                                                    ),
                                            )
                                            .child(
                                                div()
                                                    .px_2()
                                                    .py_0p5()
                                                    .rounded_full()
                                                    .bg(s.surface_container_lowest)
                                                    .text_size(px(11.))
                                                    .text_color(s.primary)
                                                    .font_weight(FontWeight::BOLD)
                                                    .flex_shrink_0()
                                                    .child(size_str),
                                            )
                                    })),
                            )
                        })
                    })
                    // Pinned Action Buttons Row
                    .when(uninstall_progress.is_none(), |col| {
                        col.child(Divider::horizontal()).child(
                            div()
                                .flex_none()
                                .flex()
                                .items_center()
                                .justify_between()
                                .pt_1()
                                .child(
                                    Button::new("cancel_un", "Cancel")
                                        .text()
                                        .on_click(cx.listener(|this, _, _, cx| {
                                            this.close_uninstall_modal(cx);
                                        })),
                                )
                                .child(
                                    div()
                                        .flex()
                                        .items_center()
                                        .gap_2()
                                        .when(has_residuals, |row| {
                                            row.child(
                                                Button::new("standard_un", "Keep data & uninstall")
                                                    .tonal()
                                                    .on_click(cx.listener(|this, _, _, cx| {
                                                        this.execute_deep_uninstall(false, cx);
                                                    })),
                                            )
                                        })
                                        .child(
                                            div()
                                                .id("purge_un_btn")
                                                .px_5()
                                                .h(px(40.))
                                                .rounded_full()
                                                .bg(s.error)
                                                .hover(|h| h.bg(alpha(s.error, 0.88)))
                                                .text_color(s.on_error)
                                                .text_size(px(13.))
                                                .font_weight(FontWeight::SEMIBOLD)
                                                .flex()
                                                .items_center()
                                                .justify_center()
                                                .cursor_pointer()
                                                .on_click(cx.listener(move |this, _, _, cx| {
                                                    let purge = has_residuals && total_freed_bytes > 0;
                                                    this.execute_deep_uninstall(purge, cx);
                                                }))
                                                .child(if has_residuals && total_freed_bytes > 0 {
                                                    format!("Delete app & data ({})", format_file_size(total_freed_bytes))
                                                } else {
                                                    format!("Uninstall {}", app.name)
                                                }),
                                        ),
                                ),
                        )
                    }),
            )
            .into_any_element()
    }

    pub(super) fn render_update_notes_sheet(
        &self,
        upd: AvailableUpdate,
        cx: &mut Context<Self>,
        s: Scheme,
    ) -> AnyElement {
        let upd_for_btn = upd.clone();
        let notes = upd
            .release_notes
            .clone()
            .filter(|t| !t.trim().is_empty())
            .unwrap_or_else(|| format!("Release {} -> {} ({})", upd.current_version, upd.new_version, upd.source.label()));
        let repo = upd
            .repository
            .clone()
            .unwrap_or_else(|| upd.source.label().to_string());
        let busy = self.active_job.as_ref().is_some_and(|j| !j.kind.is_read_only());

        BottomSheet::modal("update_notes_sheet")
            .max_width(px(720.))
            .on_dismiss(cx.listener(|this, _, _, cx| {
                this.inspecting_update = None;
                cx.notify();
            }))
            .child(
                div()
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
                                            .child(
                                                div()
                                                    .truncate()
                                                    .text_size(px(18.))
                                                    .font_weight(FontWeight::BOLD)
                                                    .text_color(s.on_surface)
                                                    .child(format!("{} {}", upd.package_name, upd.new_version)),
                                            )
                                            .when(upd.checksum_url.is_some(), |row| {
                                                row.child(Badge::tonal(Tone::Tertiary, "SHA256 verified"))
                                            }),
                                    )
                                    .child(
                                        div()
                                            .text_size(px(12.5))
                                            .text_color(s.on_surface_variant)
                                            .child(format!("{} -> {} · {repo}", upd.current_version, upd.new_version)),
                                    ),
                            )
                            .child(
                                Button::new("sheet_update_btn", "Update now")
                                    .filled()
                                    .disabled(busy)
                                    .on_click(cx.listener(move |this, _, _, cx| {
                                        this.inspecting_update = None;
                                        this.update_single_package(upd_for_btn.clone(), cx);
                                    })),
                            ),
                    )
                    .child(Divider::horizontal())
                    .child(
                        div()
                            .id("notes_sheet_body_scroll")
                            .max_h(px(360.))
                            .overflow_y_scroll()
                            .child(Markdown::new("upd_sheet_md", notes)),
                    ),
            )
            .into_any_element()
    }

    pub(super) fn render_log_sheet(&self, cx: &mut Context<Self>, s: Scheme) -> AnyElement {
        let log_text = if self.job_log_lines.is_empty() {
            "No background command output captured yet.".to_string()
        } else {
            self.job_log_lines.join("\n")
        };
        let copy_text = log_text.clone();
        let active_prog = self.active_job.as_ref().map(|j| j.progress.clone());

        BottomSheet::modal("job_log_sheet")
            .max_width(px(820.))
            .on_dismiss(cx.listener(|this, _, _, cx| {
                this.log_sheet_open = false;
                cx.notify();
            }))
            .child(
                div()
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
                                    .flex_1()
                                    .min_w_0()
                                    .flex()
                                    .flex_col()
                                    .gap_0p5()
                                    .child(
                                        div()
                                            .truncate()
                                            .text_size(px(17.))
                                            .font_weight(FontWeight::BOLD)
                                            .text_color(s.on_surface)
                                            .child(if self.job_log_title.is_empty() {
                                                "Task Output".to_string()
                                            } else {
                                                self.job_log_title.clone()
                                            }),
                                    )
                                    .child(
                                        div()
                                            .text_size(px(12.))
                                            .text_color(s.on_surface_variant)
                                            .child(format!("{} log line(s)", self.job_log_lines.len())),
                                    ),
                            )
                            .child(
                                div()
                                    .flex()
                                    .items_center()
                                    .gap_2()
                                    .child(
                                        Button::new("log_copy_btn", "Copy")
                                            .tonal()
                                            .size(ButtonSize::Small)
                                            .on_click(cx.listener(move |this, _, _, cx| {
                                                cx.write_to_clipboard(ClipboardItem::new_string(
                                                    copy_text.clone(),
                                                ));
                                                this.show_toast("Copied task logs", false, cx);
                                            })),
                                    )
                                    .child(
                                        Button::new("log_clear_btn", "Clear")
                                            .text()
                                            .size(ButtonSize::Small)
                                            .on_click(cx.listener(|this, _, _, cx| {
                                                this.job_log_lines.clear();
                                                cx.notify();
                                            })),
                                    ),
                            ),
                    )
                    .when_some(active_prog, |col, prog| {
                        col.child(
                            div()
                                .p_3()
                                .rounded(px(14.))
                                .bg(s.surface_container_low)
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
                                                .text_size(px(12.5))
                                                .font_weight(FontWeight::SEMIBOLD)
                                                .text_color(s.primary)
                                                .child(prog.label),
                                        )
                                        .child(
                                            Button::new("log_cancel_job", "Cancel")
                                                .outlined()
                                                .size(ButtonSize::Tiny)
                                                .on_click(cx.listener(|this, _, _, cx| {
                                                    this.cancel_active_job(cx);
                                                })),
                                        ),
                                )
                                .child(WavyProgress::new("log_sheet_prog", prog.fraction)),
                        )
                    })
                    .child(
                        CodeOutput::new("job_code_out", log_text)
                            .prefix("$")
                            .max_lines(40)
                            .max_height(px(360.)),
                    ),
            )
            .into_any_element()
    }

    pub(super) fn render_restore_modal(
        &self,
        window: &mut Window,
        plan: RestorePlan,
        cx: &mut Context<Self>,
        s: Scheme,
    ) -> AnyElement {
        let viewport = window.viewport_size();
        let p = motion::entrance("restore_modal", Spring::SPATIAL_FAST, 0., window, cx);
        let selected_count = (if self.restore_include_system {
            plan.missing_system.len()
        } else {
            0
        }) + (if self.restore_include_aur {
            plan.missing_aur.len()
        } else {
            0
        }) + (if self.restore_include_flatpak {
            plan.missing_flatpaks.len()
        } else {
            0
        });
        let restore_prog = self.active_job.as_ref().and_then(|j| match j.kind {
            JobKind::RestoreBackup => Some(j.progress.clone()),
            _ => None,
        });

        let sys_label = format!("{} packages", plan.host_pm_label);
        let groups: [(&str, usize, &Vec<String>, bool, u8); 3] = [
            (
                &sys_label,
                plan.missing_system.len(),
                &plan.missing_system,
                self.restore_include_system,
                0,
            ),
            (
                "AUR packages",
                plan.missing_aur.len(),
                &plan.missing_aur,
                self.restore_include_aur,
                1,
            ),
            (
                "Flatpak apps",
                plan.missing_flatpaks.len(),
                &plan.missing_flatpaks,
                self.restore_include_flatpak,
                2,
            ),
        ];

        div()
            .id("restore_modal_scrim")
            .absolute()
            .inset_0()
            .bg(alpha(s.scrim, 0.55))
            .flex()
            .items_center()
            .justify_center()
            .on_click(cx.listener(|this, _, _, cx| {
                this.close_restore_modal(cx);
            }))
            .child(
                div()
                    .id("restore_modal_card")
                    .relative()
                    .top(px((1. - p) * 14.))
                    .opacity(p.clamp(0., 1.))
                    .w(px(560.))
                    .max_w(viewport.width - px(48.))
                    .max_h(viewport.height - px(56.))
                    .p_6()
                    .rounded(px(28.))
                    .bg(s.surface_container_high)
                    .border_1()
                    .border_color(s.outline_variant)
                    .shadow(modal_shadow())
                    .flex()
                    .flex_col()
                    .gap_4()
                    .on_mouse_down(MouseButton::Left, |_, _, cx| cx.stop_propagation())
                    .on_click(|_, _, cx| cx.stop_propagation())
                    .child(
                        div()
                            .flex_none()
                            .flex()
                            .items_center()
                            .gap_3()
                            .child(
                                div()
                                    .size(px(42.))
                                    .rounded(px(14.))
                                    .bg(s.primary_container)
                                    .flex()
                                    .items_center()
                                    .justify_center()
                                    .child(Icon::new("import").size(px(20.)).color(s.on_primary_container)),
                            )
                            .child(
                                div()
                                    .flex_1()
                                    .min_w_0()
                                    .flex()
                                    .flex_col()
                                    .gap_0p5()
                                    .child(
                                        div()
                                            .font_weight(FontWeight::BOLD)
                                            .text_size(px(18.))
                                            .text_color(s.on_surface)
                                            .child("Restore Machine Bundle"),
                                    )
                                    .child(
                                        div()
                                            .truncate()
                                            .text_size(px(12.))
                                            .text_color(s.on_surface_variant)
                                            .child(format!(
                                                "{}{} · Exported {} · {} already installed",
                                                plan.source_path.display(),
                                                plan.source_distro
                                                    .as_deref()
                                                    .map(|d| format!(" ({d})"))
                                                    .unwrap_or_default(),
                                                plan.export_date,
                                                plan.already_installed_count
                                            )),
                                    ),
                            ),
                    )
                    .when_some(restore_prog.clone(), |col, prog| {
                        col.child(
                            div()
                                .p_4()
                                .rounded(px(16.))
                                .bg(s.surface_container)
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
                                            Button::new("restore_cancel_job", "Cancel")
                                                .outlined()
                                                .size(ButtonSize::Tiny)
                                                .on_click(cx.listener(|this, _, _, cx| {
                                                    this.cancel_active_job(cx);
                                                })),
                                        ),
                                )
                                .child(WavyProgress::new("restore_prog", prog.fraction))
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
                    .when(restore_prog.is_none(), |col| {
                        col.child(
                            div()
                                .id("restore_body_scroll")
                                .flex_1()
                                .min_h_0()
                                .overflow_y_scroll()
                                .flex()
                                .flex_col()
                                .gap_2p5()
                                .when(plan.total_missing() == 0, |el| {
                                    el.child(
                                        div()
                                            .p_4()
                                            .rounded(px(16.))
                                            .bg(s.surface_container)
                                            .text_size(px(13.))
                                            .text_color(s.on_surface)
                                            .child("All packages from this backup are already installed."),
                                    )
                                })
                                .children(groups.into_iter().filter(|(_, n, _, _, _)| *n > 0).map(
                                    |(label, count, list, checked, tag)| {
                                        let preview = list
                                            .iter()
                                            .take(5)
                                            .cloned()
                                            .collect::<Vec<_>>()
                                            .join(", ");
                                        let extra = count.saturating_sub(5);
                                        let summary = if extra > 0 {
                                            format!("{preview} (+{extra} more)")
                                        } else {
                                            preview
                                        };
                                        div()
                                            .id(("restore_grp", tag as usize))
                                            .p_3()
                                            .rounded(px(14.))
                                            .bg(if checked {
                                                s.secondary_container
                                            } else {
                                                s.surface_container
                                            })
                                            .cursor_pointer()
                                            .on_click(cx.listener(move |this, _, _, cx| {
                                                match tag {
                                                    0 => this.restore_include_system = !this.restore_include_system,
                                                    1 => this.restore_include_aur = !this.restore_include_aur,
                                                    _ => this.restore_include_flatpak = !this.restore_include_flatpak,
                                                }
                                                cx.notify();
                                            }))
                                            .flex()
                                            .items_center()
                                            .gap_3()
                                            .child(Checkbox::new(("restore_cb", tag as usize), checked))
                                            .child(
                                                div()
                                                    .flex_1()
                                                    .min_w_0()
                                                    .flex()
                                                    .flex_col()
                                                    .child(
                                                        div()
                                                            .font_weight(FontWeight::SEMIBOLD)
                                                            .text_size(px(13.))
                                                            .text_color(s.on_surface)
                                                            .child(format!("{label} ({count} missing)")),
                                                    )
                                                    .child(
                                                        div()
                                                            .truncate()
                                                            .text_size(px(11.5))
                                                            .text_color(s.on_surface_variant)
                                                            .child(summary),
                                                    ),
                                            )
                                    },
                                ))
                                .when(!plan.managed_app_names.is_empty(), |el| {
                                    el.child(
                                        div()
                                            .p_3()
                                            .rounded(px(14.))
                                            .bg(s.surface_container)
                                            .text_size(px(11.5))
                                            .text_color(s.on_surface_variant)
                                            .child(format!(
                                                "Note: Backup also lists {} standalone app(s): {}",
                                                plan.managed_app_names.len(),
                                                plan.managed_app_names.join(", ")
                                            )),
                                    )
                                }),
                        )
                    })
                    .when(restore_prog.is_none(), |col| {
                        col.child(Divider::horizontal()).child(
                            div()
                                .flex_none()
                                .flex()
                                .items_center()
                                .justify_between()
                                .pt_1()
                                .child(
                                    Button::new("restore_close", "Cancel")
                                        .text()
                                        .on_click(cx.listener(|this, _, _, cx| {
                                            this.close_restore_modal(cx);
                                        })),
                                )
                                .child(
                                    Button::new(
                                        "restore_run_btn",
                                        format!("Install missing ({selected_count})"),
                                    )
                                    .filled()
                                    .disabled(selected_count == 0)
                                    .on_click(cx.listener(|this, _, _, cx| {
                                        this.execute_restore(cx);
                                    })),
                                ),
                        )
                    }),
            )
            .into_any_element()
    }

    pub(super) fn render_cleaner_modal(
        &self,
        window: &mut Window,
        cx: &mut Context<Self>,
        s: Scheme,
    ) -> AnyElement {
        let viewport = window.viewport_size();
        let p = motion::entrance("cleaner_modal", Spring::SPATIAL_FAST, 0., window, cx);
        let clean_prog = self.active_job.as_ref().and_then(|j| match j.kind {
            JobKind::CleanSystem => Some(j.progress.clone()),
            _ => None,
        });
        let total_reclaim: u64 = self
            .cleaner_targets
            .iter()
            .enumerate()
            .filter(|(i, _)| self.selected_cleaner_indices.contains(i))
            .map(|(_, t)| t.size_bytes)
            .sum();

        div()
            .id("cleaner_modal_scrim")
            .absolute()
            .inset_0()
            .bg(alpha(s.scrim, 0.55))
            .flex()
            .items_center()
            .justify_center()
            .on_click(cx.listener(|this, _, _, cx| {
                this.close_cleaner_modal(cx);
            }))
            .child(
                div()
                    .id("cleaner_modal_card")
                    .relative()
                    .top(px((1. - p) * 14.))
                    .opacity(p.clamp(0., 1.))
                    .w(px(580.))
                    .max_w(viewport.width - px(48.))
                    .max_h(viewport.height - px(56.))
                    .p_6()
                    .rounded(px(28.))
                    .bg(s.surface_container_high)
                    .border_1()
                    .border_color(s.outline_variant)
                    .shadow(modal_shadow())
                    .flex()
                    .flex_col()
                    .gap_4()
                    .on_mouse_down(MouseButton::Left, |_, _, cx| cx.stop_propagation())
                    .on_click(|_, _, cx| cx.stop_propagation())
                    .child(
                        div()
                            .flex_none()
                            .flex()
                            .items_center()
                            .justify_between()
                            .gap_3()
                            .child(
                                div()
                                    .flex()
                                    .items_center()
                                    .gap_3()
                                    .child(
                                        div()
                                            .size(px(42.))
                                            .rounded(px(14.))
                                            .bg(s.tertiary_container)
                                            .flex()
                                            .items_center()
                                            .justify_center()
                                            .child(
                                                Icon::new("trash")
                                                    .size(px(20.))
                                                    .color(s.on_tertiary_container),
                                            ),
                                    )
                                    .child(
                                        div()
                                            .flex()
                                            .flex_col()
                                            .child(
                                                div()
                                                    .font_weight(FontWeight::BOLD)
                                                    .text_size(px(18.))
                                                    .text_color(s.on_surface)
                                                    .child("System Cache & Orphan Sweeper"),
                                            )
                                            .child(
                                                div()
                                                    .text_size(px(12.))
                                                    .text_color(s.on_surface_variant)
                                                    .child("Safely reclaim Pacman archives, orphan dependencies, and unmatched caches"),
                                            ),
                                    ),
                            )
                            .when(total_reclaim > 0, |hdr| {
                                hdr.child(Badge::tonal(
                                    Tone::Tertiary,
                                    format!("Reclaim {}", format_file_size(total_reclaim)),
                                ))
                            }),
                    )
                    .when_some(clean_prog.clone(), |col, prog| {
                        col.child(
                            div()
                                .p_4()
                                .rounded(px(16.))
                                .bg(s.surface_container)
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
                                            Button::new("clean_cancel_job", "Cancel")
                                                .outlined()
                                                .size(ButtonSize::Tiny)
                                                .on_click(cx.listener(|this, _, _, cx| {
                                                    this.cancel_active_job(cx);
                                                })),
                                        ),
                                )
                                .child(WavyProgress::new("clean_prog", prog.fraction))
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
                    .when(clean_prog.is_none() && self.cleaner_loading, |col| {
                        col.child(
                            div()
                                .p_5()
                                .rounded(px(16.))
                                .bg(s.surface_container)
                                .flex()
                                .items_center()
                                .gap_3()
                                .child(LoadingIndicator::new().size(px(28.)).contained(true))
                                .child(
                                    div()
                                        .text_size(px(13.))
                                        .text_color(s.on_surface_variant)
                                        .child("Scanning /var/cache/pacman/pkg, orphans, and ~/.cache…"),
                                ),
                        )
                    })
                    .when(clean_prog.is_none() && !self.cleaner_loading, |col| {
                        col.when(self.cleaner_targets.is_empty(), |el| {
                            el.child(
                                div()
                                    .p_4()
                                    .rounded(px(16.))
                                    .bg(s.surface_container)
                                    .text_size(px(13.))
                                    .text_color(s.on_surface)
                                    .child("System caches and dependencies look clean."),
                            )
                        })
                        .when(!self.cleaner_targets.is_empty(), |el| {
                            el.child(
                                div()
                                    .id("cleaner_list_scroll")
                                    .max_h(px(280.))
                                    .overflow_y_scroll()
                                    .flex()
                                    .flex_col()
                                    .gap_2()
                                    .p_2()
                                    .rounded(px(16.))
                                    .bg(s.surface_container)
                                    .children(self.cleaner_targets.iter().enumerate().map(|(idx, tgt)| {
                                        let checked = self.selected_cleaner_indices.contains(&idx);
                                        div()
                                            .id(("clean_tgt", idx))
                                            .p_2p5()
                                            .rounded(px(12.))
                                            .bg(if checked {
                                                s.secondary_container
                                            } else {
                                                s.surface_container_low
                                            })
                                            .hover(|h| h.bg(s.surface_container_highest))
                                            .cursor_pointer()
                                            .on_click(cx.listener(move |this, _, _, cx| {
                                                if this.selected_cleaner_indices.contains(&idx) {
                                                    this.selected_cleaner_indices.remove(&idx);
                                                } else {
                                                    this.selected_cleaner_indices.insert(idx);
                                                }
                                                cx.notify();
                                            }))
                                            .flex()
                                            .items_center()
                                            .justify_between()
                                            .gap_3()
                                            .child(
                                                div()
                                                    .flex_1()
                                                    .min_w_0()
                                                    .flex()
                                                    .items_center()
                                                    .gap_2p5()
                                                    .child(Checkbox::new(("clean_cb", idx), checked))
                                                    .child(
                                                        div()
                                                            .flex_1()
                                                            .min_w_0()
                                                            .flex()
                                                            .flex_col()
                                                            .child(
                                                                div()
                                                                    .truncate()
                                                                    .font_weight(FontWeight::MEDIUM)
                                                                    .text_size(px(13.))
                                                                    .text_color(s.on_surface)
                                                                    .child(tgt.title.clone()),
                                                            )
                                                            .child(
                                                                div()
                                                                    .truncate()
                                                                    .text_size(px(11.5))
                                                                    .text_color(s.on_surface_variant)
                                                                    .child(tgt.detail.clone()),
                                                            ),
                                                    ),
                                            )
                                            .child(
                                                div()
                                                    .text_size(px(11.5))
                                                    .font_weight(FontWeight::BOLD)
                                                    .text_color(s.primary)
                                                    .flex_shrink_0()
                                                    .child(format_file_size(tgt.size_bytes)),
                                            )
                                    })),
                            )
                        })
                    })
                    .when(clean_prog.is_none(), |col| {
                        let any_selected = !self.selected_cleaner_indices.is_empty();
                        col.child(Divider::horizontal()).child(
                            div()
                                .flex_none()
                                .flex()
                                .items_center()
                                .justify_between()
                                .pt_1()
                                .child(
                                    Button::new("cleaner_close", "Close")
                                        .text()
                                        .on_click(cx.listener(|this, _, _, cx| {
                                            this.close_cleaner_modal(cx);
                                        })),
                                )
                                .child(
                                    div()
                                        .flex()
                                        .items_center()
                                        .gap_2()
                                        .child(
                                            Button::new("cleaner_rescan", "Rescan")
                                                .tonal()
                                                .disabled(self.cleaner_loading)
                                                .on_click(cx.listener(|this, _, _, cx| {
                                                    this.open_cleaner_modal(cx);
                                                })),
                                        )
                                        .when(any_selected && !self.cleaner_loading, |row| {
                                            row.child(
                                                Button::new(
                                                    "cleaner_run",
                                                    format!("Clean ({})", format_file_size(total_reclaim)),
                                                )
                                                .filled()
                                                .on_click(cx.listener(|this, _, _, cx| {
                                                    this.execute_system_cleanup(cx);
                                                })),
                                            )
                                        }),
                                ),
                        )
                    }),
            )
            .into_any_element()
    }

    pub(super) fn render_pkgbuild_sheet(
        &self,
        pkg_name: String,
        cx: &mut Context<Self>,
        s: Scheme,
    ) -> AnyElement {
        BottomSheet::modal("aur_pkgbuild_sheet")
            .max_width(px(820.))
            .on_dismiss(cx.listener(|this, _, _, cx| {
                this.close_pkgbuild_sheet(cx);
            }))
            .child(
                div()
                    .flex()
                    .flex_col()
                    .gap_4()
                    .child(
                        div()
                            .flex()
                            .items_center()
                            .justify_between()
                            .child(
                                div()
                                    .flex()
                                    .flex_col()
                                    .child(
                                        div()
                                            .font_weight(FontWeight::BOLD)
                                            .text_size(px(17.))
                                            .text_color(s.on_surface)
                                            .child(format!("AUR PKGBUILD · {pkg_name}")),
                                    )
                                    .child(
                                        div()
                                            .text_size(px(12.))
                                            .text_color(s.on_surface_variant)
                                            .child("Review build commands carefully before installing from AUR"),
                                    ),
                            )
                            .child(
                                Button::new("pkgbuild_close_btn", "Close")
                                    .text()
                                    .size(ButtonSize::Small)
                                    .on_click(cx.listener(|this, _, _, cx| {
                                        this.close_pkgbuild_sheet(cx);
                                    })),
                            ),
                    )
                    .child(Divider::horizontal())
                    .when(self.pkgbuild_loading, |col| {
                        col.child(
                            div()
                                .py_8()
                                .flex()
                                .items_center()
                                .justify_center()
                                .gap_3()
                                .child(LoadingIndicator::new().size(px(28.)).contained(true))
                                .child(
                                    div()
                                        .text_size(px(13.))
                                        .text_color(s.on_surface_variant)
                                        .child("Fetching PKGBUILD from aur.archlinux.org…"),
                                ),
                        )
                    })
                    .when_some(
                        self.pkgbuild_content.as_ref().filter(|_| !self.pkgbuild_loading),
                        |col, code| {
                            col.child(
                                div()
                                    .id("pkgbuild_scroll")
                                    .max_h(px(420.))
                                    .overflow_y_scroll()
                                    .child(
                                        CodeBlock::new("aur_pkgbuild_block", code.clone())
                                            .language("bash")
                                            .max_height(px(410.)),
                                    ),
                            )
                        },
                    ),
            )
            .into_any_element()
    }
}
