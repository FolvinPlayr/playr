//! Listening stats: totals, plays per day, time of day, top songs and bands, recent plays.

use super::actions::{fmt_num, plural, Action};
use super::images::ImgKey;
use super::theme;
use super::widgets::{self, fmt_ago, fmt_long, fmt_time, split_row};
use super::{App, Route};
use crate::api;
use crate::history::{StatsOut, TrackRank};
use crate::player::{Item, OnlineItem};
use egui::{Align2, FontId, Pos2, Rect, RichText, Sense, Ui, Vec2};

const RANGES: [(Option<u32>, &str); 5] = [(Some(7), "7 days"), (Some(30), "30 days"), (Some(90), "90 days"), (Some(365), "Year"), (None, "All time")];

pub struct StatsView {
    pub days: Option<u32>,
    data: Option<StatsOut>,
    loading: bool,
    seq: u64,
}

impl Default for StatsView {
    fn default() -> Self {
        StatsView { days: Some(30), data: None, loading: false, seq: 0 }
    }
}

pub fn load(app: &mut App) {
    app.stats_view.seq += 1;
    let seq = app.stats_view.seq;
    let days = app.stats_view.days;
    app.stats_view.loading = app.stats_view.data.is_none();
    app.run(move |core| api::get_stats(core, days), move |app, data| {
        if seq == app.stats_view.seq {
            app.stats_view.data = Some(data);
            app.stats_view.loading = false;
        }
    });
}

const TILE_W: f32 = 170.0;

fn tile(ui: &mut Ui, label: &str, value: String, sub: String) {
    egui::Frame::NONE.fill(theme::SURFACE).corner_radius(8).inner_margin(12).show(ui, |ui| {
        ui.set_width(TILE_W);
        // Stacked, even though the tiles themselves sit in a row.
        ui.vertical(|ui| {
            ui.label(RichText::new(label).size(11.5).color(theme::TEXT_3));
            ui.label(RichText::new(value).size(22.0).strong());
            ui.label(RichText::new(sub).size(11.5).color(theme::TEXT_3));
        });
    });
}

fn card(ui: &mut Ui, title: &str, sub: &str, add: impl FnOnce(&mut Ui)) {
    egui::Frame::NONE.fill(theme::SURFACE).corner_radius(8).inner_margin(12).show(ui, |ui| {
        ui.set_width(ui.available_width());
        ui.label(RichText::new(title).size(15.0).strong());
        if !sub.is_empty() {
            ui.label(RichText::new(sub).size(11.5).color(theme::TEXT_3));
        }
        ui.add_space(6.0);
        add(ui);
    });
    ui.add_space(12.0);
}

pub fn show(app: &mut App, ui: &mut Ui) {
    let accent = theme::accent(&app.settings.accent);
    egui::ScrollArea::vertical().auto_shrink([false, false]).id_salt("stats").show(ui, |ui| {
        egui::Frame::NONE.inner_margin(egui::Margin { left: 18, right: 18, top: 10, bottom: 18 }).show(ui, |ui| {
            ui.label(RichText::new("Stats").size(24.0).strong());
            ui.horizontal_wrapped(|ui| {
                for (d, label) in RANGES {
                    if ui.selectable_label(app.stats_view.days == d, label).clicked() && app.stats_view.days != d {
                        app.stats_view.days = d;
                        load(app);
                    }
                }
            });
            ui.label(RichText::new("A song counts as played once you've heard 80% of it.").color(theme::TEXT_3));
            ui.add_space(10.0);
            let Some(data) = app.stats_view.data.clone() else {
                if app.stats_view.loading {
                    widgets::spinner(ui, 20.0);
                }
                return;
            };
            let t = &data.totals;
            if t.plays == 0 {
                ui.add_space(40.0);
                ui.vertical_centered(|ui| {
                    ui.label(RichText::new(if data.days.is_some() { "No listening in this period" } else { "No listening history yet" }).size(16.0));
                    ui.label(RichText::new("Play some songs — stats appear here as you listen.").color(theme::TEXT_3));
                });
                return;
            }
            let period = match data.days {
                Some(365) => "in the last year".to_string(),
                Some(d) => format!("in the last {d} days"),
                None => t.first_play.map(|f| format!("since {}", widgets::fmt_date(f))).unwrap_or_default(),
            };
            let rate = if t.plays > 0 { t.skips as f64 / t.plays as f64 * 100.0 } else { 0.0 };
            let tiles = [
                ("Listening time", fmt_long(t.listen_time), period.clone()),
                ("Listened", fmt_num(t.listens as usize), format!("of {} started", fmt_num(t.plays as usize))),
                ("Skipped", fmt_num(t.skips as usize), format!("{rate:.0}% skip rate")),
                ("Songs played", fmt_num(t.songs_played as usize), plural(t.bands_played as usize, "band")),
            ];
            // Rows of tiles sized to the window (egui can't wrap framed boxes by itself).
            let gap = ui.spacing().item_spacing.x;
            let per_row = (((ui.available_width() + gap) / (TILE_W + 24.0 + gap)).floor() as usize).clamp(1, tiles.len());
            for row in tiles.chunks(per_row) {
                ui.horizontal(|ui| {
                    for (label, value, sub) in row {
                        tile(ui, label, value.clone(), sub.clone());
                    }
                });
            }
            ui.add_space(12.0);

            // Plays per day (or per week for long ranges).
            let weekly = data.daily.len() > 60;
            let buckets: Vec<(String, u32, f64)> = if weekly {
                data.daily
                    .chunks(7)
                    .map(|c| (format!("Week of {}", c[0].day), c.iter().map(|d| d.listens).sum(), c.iter().map(|d| d.minutes).sum()))
                    .collect()
            } else {
                data.daily.iter().map(|d| (d.day.clone(), d.listens, d.minutes)).collect()
            };
            card(ui, if weekly { "Plays per week" } else { "Plays per day" }, "", |ui| {
                let (rect, resp) = ui.allocate_exact_size(Vec2::new(ui.available_width(), 120.0), Sense::hover());
                let max = buckets.iter().map(|b| b.1).max().unwrap_or(1).max(1) as f32;
                let n = buckets.len().max(1) as f32;
                let bw = rect.width() / n;
                let hover = resp.hover_pos().map(|p| ((p.x - rect.left()) / bw) as usize);
                for (i, b) in buckets.iter().enumerate() {
                    let h = (b.1 as f32 / max * (rect.height() - 4.0)).max(if b.1 > 0 { 2.0 } else { 1.0 });
                    let r = Rect::from_min_size(Pos2::new(rect.left() + i as f32 * bw + 1.0, rect.bottom() - h), Vec2::new((bw - 2.0).max(1.0), h));
                    let c = if hover == Some(i) { accent.text } else if b.1 > 0 { accent.main } else { theme::SURFACE_3 };
                    ui.painter().rect_filled(r, 2, c);
                }
                if let Some(b) = hover.and_then(|i| buckets.get(i)) {
                    resp.on_hover_text_at_pointer(format!("{}\n{} · {}", plural(b.1 as usize, "play"), b.0, fmt_long(b.2 * 60.0)));
                }
            });

            card(ui, "When you listen", "Plays by hour of the day", |ui| {
                let (rect, resp) = ui.allocate_exact_size(Vec2::new(ui.available_width(), 90.0), Sense::hover());
                let max = data.hours.iter().copied().max().unwrap_or(1).max(1) as f32;
                let bw = rect.width() / 24.0;
                let hover = resp.hover_pos().map(|p| ((p.x - rect.left()) / bw) as usize);
                for (h, &v) in data.hours.iter().enumerate() {
                    let bh = (v as f32 / max * (rect.height() - 18.0)).max(1.0);
                    let r = Rect::from_min_size(Pos2::new(rect.left() + h as f32 * bw + 2.0, rect.bottom() - 16.0 - bh), Vec2::new(bw - 4.0, bh));
                    ui.painter().rect_filled(r, 2, if hover == Some(h) { accent.text } else { accent.second.gamma_multiply(0.85) });
                    if h % 3 == 0 {
                        ui.painter().text(Pos2::new(r.center().x, rect.bottom() - 6.0), Align2::CENTER_CENTER, format!("{h}"), FontId::proportional(10.0), theme::TEXT_3);
                    }
                }
                if let Some(h) = hover.filter(|h| *h < 24) {
                    resp.on_hover_text_at_pointer(format!("{h}:00–{h}:59 · {}", plural(data.hours[h] as usize, "play")));
                }
            });

            let narrow = ui.available_width() < 720.0;
            two_cards(ui, narrow, app, |ui, app| {
                card(ui, "Top songs", "Most full listens in this period", |ui| ranks(app, ui, &data.top_tracks, false));
            }, |ui, app| {
                card(ui, "Top bands", "Full listens across all their songs", |ui| {
                    if data.top_bands.is_empty() {
                        ui.label(RichText::new("No bands yet.").color(theme::TEXT_3));
                    }
                    for (i, b) in data.top_bands.iter().enumerate() {
                        split_row(
                            ui,
                            |ui| {
                                ui.label(RichText::new(format!("{:>2}", i + 1)).color(theme::TEXT_3).monospace());
                                let covers = app.lib.band(&b.band_key).map(|x| x.covers.clone()).unwrap_or_default();
                                let (r, resp) = ui.allocate_exact_size(Vec2::splat(30.0), Sense::click());
                                widgets::mosaic(ui, &mut app.images, &covers[..covers.len().min(1)], r, &b.band_key, 3);
                                let name = ui.add(egui::Label::new(RichText::new(&b.band).strong()).sense(Sense::click()));
                                if (resp.clicked() || name.clicked()) && app.lib.band(&b.band_key).is_some() {
                                    app.actions.push(Action::Go(Route::Band(b.band_key.clone())));
                                }
                            },
                            |ui| {
                                let text = format!("{} · {}", plural(b.listens as usize, "listen"), fmt_long(b.listen_time));
                                ui.label(RichText::new(text).color(theme::TEXT_3).size(12.0));
                            },
                        );
                    }
                });
            });
            two_cards(ui, narrow, app, |ui, app| {
                card(ui, "Skipped most", "Share of plays you skipped before 80% (at least 2 skips)", |ui| {
                    if data.most_skipped.is_empty() {
                        ui.label(RichText::new("No song has been skipped twice yet.").color(theme::TEXT_3));
                    }
                    ranks(app, ui, &data.most_skipped, true)
                });
            }, |ui, app| {
                card(ui, "Recently played", "Your last plays and how much of each you heard", |ui| {
                    for r in data.recent.iter().take(40) {
                        split_row(
                            ui,
                            |ui| {
                                let (rect, _) = ui.allocate_exact_size(Vec2::splat(26.0), Sense::hover());
                                let key = if r.online { r.thumbnail.clone().map(ImgKey::Web) } else if r.has_cover && r.present { Some(ImgKey::Thumb(r.track_id)) } else { None };
                                widgets::image_or_placeholder(ui, &mut app.images, key, rect, &r.title, 3);
                                ui.vertical(|ui| {
                                    ui.label(RichText::new(&r.title).size(12.5));
                                    ui.label(RichText::new(format!("{} · {}", r.band, fmt_ago(r.started_at))).size(11.0).color(theme::TEXT_3));
                                });
                            },
                            |ui| {
                                let (label, color) = match r.outcome.as_str() {
                                    _ if r.fraction >= 0.8 => ("Listened", theme::GOOD),
                                    "skip" => ("Skipped", theme::BAD),
                                    _ => ("Partial", theme::TEXT_3),
                                };
                                ui.label(RichText::new(format!("{label} · {:.0}%", r.fraction * 100.0)).size(11.5).color(color));
                            },
                        );
                    }
                });
            });
        });
    });
}

fn ranks(app: &mut App, ui: &mut Ui, list: &[TrackRank], skips: bool) {
    if list.is_empty() && !skips {
        ui.label(RichText::new("Nothing played to 80% yet.").color(theme::TEXT_3));
    }
    for (i, t) in list.iter().enumerate() {
        let mut play = false;
        split_row(
            ui,
            |ui| {
                ui.label(RichText::new(format!("{:>2}", i + 1)).color(theme::TEXT_3).monospace());
                let (rect, resp) = ui.allocate_exact_size(Vec2::splat(30.0), Sense::click());
                let key = if t.online { t.thumbnail.clone().map(ImgKey::Web) } else if t.has_cover && t.present { Some(ImgKey::Thumb(t.id)) } else { None };
                widgets::image_or_placeholder(ui, &mut app.images, key, rect, &t.title, 3);
                ui.vertical(|ui| {
                    ui.label(RichText::new(&t.title).size(12.5).strong());
                    ui.label(RichText::new(&t.band).size(11.0).color(theme::TEXT_3));
                });
                play = resp.on_hover_text("Play").clicked();
            },
            |ui| {
                let text = if skips {
                    format!("{} of {} skipped", t.skips, t.plays)
                } else {
                    format!("{} · {}", plural(t.listens as usize, "listen"), fmt_time(t.listen_time))
                };
                ui.label(RichText::new(text).color(theme::TEXT_3).size(12.0));
            },
        );
        if play {
            if t.online {
                if let Some(v) = &t.video_id {
                    app.actions.push(Action::PlayNow(Item::Online(OnlineItem {
                        video_id: v.clone(),
                        title: t.title.clone(),
                        artist: t.band.clone(),
                        album: None,
                        duration: None,
                        thumbnail: t.thumbnail.clone(),
                        thumbnail_large: t.thumbnail.clone(),
                    })));
                }
            } else if t.present {
                app.actions.push(Action::PlayNow(Item::Local { id: t.id }));
            }
        }
    }
}

/// Two cards next to each other, or one under the other when the window is narrow.
fn two_cards(ui: &mut Ui, narrow: bool, app: &mut App, a: impl FnOnce(&mut Ui, &mut App), b: impl FnOnce(&mut Ui, &mut App)) {
    if narrow {
        a(ui, app);
        b(ui, app);
    } else {
        ui.columns(2, |cols| {
            let (left, right) = cols.split_at_mut(1);
            a(&mut left[0], app);
            b(&mut right[0], app);
        });
    }
}
