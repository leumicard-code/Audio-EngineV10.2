// ============================================================================
// main.rs — GTKPlayer (Audio Engine V10 — Pure GTK 4 + GStreamer 10-Band DSP)
// ============================================================================

#[allow(dead_code)]
mod audio;
mod config;
mod icons;
mod theme;
mod waveform;

use std::cell::{Cell, RefCell};
use std::collections::VecDeque;
use std::f64::consts::PI;
use std::path::{Path, PathBuf};
use std::rc::Rc;
use std::sync::mpsc;
use std::time::Duration;

use gtk::cairo::{Context, LineCap, LineJoin, LinearGradient, RadialGradient};
use gtk::gdk;
use gtk::gio;
use gtk::glib;
use gtk::pango;
use gtk::prelude::*;
use gtk::{
    Align, Application, ApplicationWindow, Box as GtkBox, Button, CssProvider, DrawingArea, Entry,
    FileDialog, FileFilter, Frame, GestureClick, Label, ListBox, ListBoxRow, Orientation, Scale,
    ScrolledWindow, SelectionMode, TextDirection, Window,
};
use walkdir::WalkDir;

use crate::audio::{ALL_PRESETS, AudioEngine, EQ_FREQUENCIES, EngineEvent};
use crate::config::{SavedTrack, UserConfig};
use crate::icons::{IconButton, IconName, IconRole, StaticIcon};
use crate::theme::{ALL_THEMES, Rgb, Theme, ThemeMode};
use crate::waveform::{
    StudioVolumeSlider, WaveformScanResult, WaveformSeekBar, spawn_waveform_scan,
};

const AUDIO_EXTENSIONS: &[&str] = &["mp3", "wav", "flac", "ogg", "m4a", "aac", "opus"];
const SPECTRUM_BARS: usize = 64;
const SPECTROGRAM_HISTORY: usize = 96;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum VisualizerMode {
    NeonBars,
    Spectrogram,
    RibbonWave,
}

impl VisualizerMode {
    fn next(self) -> Self {
        match self {
            Self::NeonBars => Self::Spectrogram,
            Self::Spectrogram => Self::RibbonWave,
            Self::RibbonWave => Self::NeonBars,
        }
    }

    fn label(self) -> &'static str {
        match self {
            Self::NeonBars => "Neon Bars + Bloom",
            Self::Spectrogram => "Waterfall Spectrogram",
            Self::RibbonWave => "3D Ribbon Wave",
        }
    }
}

#[derive(Clone, Debug)]
struct PlaylistItem {
    path: PathBuf,
    title: String,
    artist: String,
}

struct AppState {
    playlist: Vec<PlaylistItem>,
    visible_indices: Vec<usize>,
    filter_query: String,
    current_idx: Option<usize>,
    is_playing: bool,
}

#[derive(Clone)]
struct SpectrumState {
    bars: Vec<f32>,
    peaks: Vec<f32>,
    history: VecDeque<[f32; SPECTRUM_BARS]>,
    bass_energy: f64,
    anim_phase: f64,
    mode: VisualizerMode,
}

impl SpectrumState {
    fn new(count: usize) -> Self {
        Self {
            bars: vec![0.0; count],
            peaks: vec![0.0; count],
            history: VecDeque::with_capacity(SPECTROGRAM_HISTORY + 1),
            bass_energy: 0.0,
            anim_phase: 0.0,
            mode: VisualizerMode::NeonBars,
        }
    }

    /// Maps high-resolution linear FFT bins onto `SPECTRUM_BARS` true musical
    /// logarithmic RTA bands (~23 Hz..18 kHz) with smooth sub-bass interpolation.
    fn update_from_fft(&mut self, fft_bins: &[f32]) {
        if fft_bins.is_empty() {
            return;
        }
        let max_idx = fft_bins.len() - 1;
        let usable_bins = ((fft_bins.len() * 3) / 4).max(2).min(fft_bins.len());
        let min_bin = 1.0_f32.min(max_idx as f32);
        let max_bin = (usable_bins - 1).max(1) as f32;
        let ratio = (max_bin / min_bin.max(1e-3)).max(1.0);
        let count = self.bars.len();

        for i in 0..count {
            let f0 = min_bin * ratio.powf(i as f32 / count as f32);
            let f1 = min_bin * ratio.powf((i + 1) as f32 / count as f32);

            let peak_bin = if f1 - f0 < 1.0 {
                let center = ((f0 + f1) * 0.5).clamp(0.0, max_idx as f32);
                let lo = center.floor() as usize;
                let hi = (lo + 1).min(max_idx);
                let frac = center - lo as f32;
                fft_bins[lo] * (1.0 - frac) + fft_bins[hi] * frac
            } else {
                let b0 = (f0.floor() as usize).min(max_idx);
                let b1 = (f1.ceil() as usize).clamp(b0 + 1, fft_bins.len());
                let mut m = 0.0_f32;
                for &v in &fft_bins[b0..b1] {
                    m = m.max(v);
                }
                m
            };

            let presence = 1.0 + 0.30 * (i as f32 / count as f32);
            let target = (peak_bin * presence).clamp(0.0, 1.0);

            if target > self.bars[i] {
                self.bars[i] = self.bars[i] * 0.25 + target * 0.75;
            } else {
                self.bars[i] = (self.bars[i] * 0.84).max(0.0);
            }

            if self.bars[i] >= self.peaks[i] {
                self.peaks[i] = self.bars[i];
            } else {
                self.peaks[i] = (self.peaks[i] - 0.012).max(self.bars[i]);
            }
        }

        // Smooth low-frequency bass energy for breathing mesh backdrop
        let bass_count = 8.min(count);
        let bass_avg: f64 = self.bars[..bass_count]
            .iter()
            .map(|&v| v as f64)
            .sum::<f64>()
            / bass_count.max(1) as f64;
        self.bass_energy = self.bass_energy * 0.78 + bass_avg * 0.22;

        // Push frame into Waterfall Spectrogram ring buffer
        let mut frame = [0.0_f32; SPECTRUM_BARS];
        for (dst, &src) in frame.iter_mut().zip(self.bars.iter()) {
            *dst = src;
        }
        if self.history.len() >= SPECTROGRAM_HISTORY {
            self.history.pop_front();
        }
        self.history.push_back(frame);
    }

    fn tick_animation(&mut self, is_playing: bool) {
        let speed = if is_playing {
            0.020 + self.bass_energy * 0.045
        } else {
            0.008
        };
        self.anim_phase = (self.anim_phase + speed) % (2.0 * PI * 100.0);
    }

    fn decay(&mut self) -> bool {
        let mut active = false;
        for i in 0..self.bars.len() {
            if self.bars[i] > 0.004 || self.peaks[i] > 0.004 {
                active = true;
                self.bars[i] *= 0.88;
                self.peaks[i] = (self.peaks[i] - 0.015).max(self.bars[i]);
            } else {
                self.bars[i] = 0.0;
                self.peaks[i] = 0.0;
            }
        }
        self.bass_energy *= 0.90;
        active
    }
}

fn cairo_rounded_rect(cr: &Context, x: f64, y: f64, w: f64, h: f64, r: f64) {
    let r = r.min(w / 2.0).min(h / 2.0);
    cr.new_sub_path();
    cr.arc(x + w - r, y + r, r, -PI / 2.0, 0.0);
    cr.arc(x + w - r, y + h - r, r, 0.0, PI / 2.0);
    cr.arc(x + r, y + h - r, r, PI / 2.0, PI);
    cr.arc(x + r, y + r, r, PI, 3.0 * PI / 2.0);
    cr.close_path();
}

fn make_section_frame(title: &str) -> Frame {
    let lbl = Label::new(Some(title));
    lbl.add_css_class("section-header");
    let frame = Frame::new(None);
    frame.set_label_widget(Some(&lbl));
    frame.add_css_class("studio-section");
    frame
}

fn format_time(sec: u64) -> String {
    format!("{}:{:02}", sec / 60, sec % 60)
}

fn is_audio_file(path: &Path) -> bool {
    path.extension()
        .and_then(|e| e.to_str())
        .map(|ext| AUDIO_EXTENSIONS.iter().any(|&a| a.eq_ignore_ascii_case(ext)))
        .unwrap_or(false)
}

fn parse_stem_title_artist(path: &Path) -> (String, String) {
    let stem = path
        .file_stem()
        .and_then(|s| s.to_str())
        .unwrap_or("Track")
        .trim();
    if let Some((artist, title)) = stem.split_once(" - ") {
        (title.trim().to_string(), artist.trim().to_string())
    } else {
        (stem.to_string(), String::new())
    }
}

fn collect_cli_audio_paths() -> Vec<PathBuf> {
    let mut out = Vec::new();
    for arg in std::env::args().skip(1) {
        if arg.starts_with('-') {
            continue;
        }
        let p = PathBuf::from(arg);
        if p.is_file() && is_audio_file(&p) {
            out.push(p);
        } else if p.is_dir() {
            let mut dir_files: Vec<PathBuf> = WalkDir::new(p)
                .into_iter()
                .filter_map(Result::ok)
                .filter(|e| e.file_type().is_file() && is_audio_file(e.path()))
                .map(|e| e.into_path())
                .collect();
            dir_files.sort();
            out.extend(dir_files);
        }
    }
    out
}

fn sync_playlist_to_config(st: &AppState, user_cfg: &Rc<RefCell<UserConfig>>) {
    let mut cfg = user_cfg.borrow_mut();
    cfg.playlist = st
        .playlist
        .iter()
        .map(|item| SavedTrack {
            path: item.path.clone(),
            title: item.title.clone(),
            artist: item.artist.clone(),
        })
        .collect();
    cfg.current_idx = st.current_idx;
    cfg.save();
}

fn track_extension_badge(path: &Path) -> (String, bool) {
    let ext = path
        .extension()
        .and_then(|e| e.to_str())
        .unwrap_or("AUD")
        .to_ascii_uppercase();
    let is_hires = matches!(ext.as_str(), "FLAC" | "WAV" | "ALAC" | "AIFF");
    (ext, is_hires)
}

/// 3-Column BiDi-safe studio playlist row:
/// [Fixed LTR Track # / ▶] | [Bold Title + Muted Artist] | [Format Badge Pill]
fn rebuild_playlist_listbox(st: &mut AppState, list_box: &ListBox) {
    while let Some(child) = list_box.first_child() {
        list_box.remove(&child);
    }
    st.visible_indices.clear();

    let query = st.filter_query.trim().to_lowercase();
    let mut selected_row: Option<ListBoxRow> = None;

    for (idx, item) in st.playlist.iter().enumerate() {
        if !query.is_empty()
            && !item.title.to_lowercase().contains(&query)
            && !item.artist.to_lowercase().contains(&query)
        {
            continue;
        }
        st.visible_indices.push(idx);
        let is_cur = st.current_idx == Some(idx);

        let row_box = GtkBox::new(Orientation::Horizontal, 10);
        row_box.set_direction(TextDirection::Ltr);
        row_box.set_valign(Align::Center);

        // Column 1: Fixed-width LTR track index or playing indicator
        let num_text = if is_cur {
            "▶".to_string()
        } else {
            format!("{:02}", idx + 1)
        };
        let lbl_num = Label::new(Some(&num_text));
        lbl_num.set_width_request(30);
        lbl_num.set_xalign(0.5);
        lbl_num.set_valign(Align::Center);
        lbl_num.add_css_class(if is_cur {
            "track-num-playing"
        } else {
            "track-num"
        });

        // Column 2: Title (bold) + Artist (muted subtitle)
        let meta_box = GtkBox::new(Orientation::Vertical, 1);
        meta_box.set_hexpand(true);
        meta_box.set_valign(Align::Center);

        let lbl_title = Label::new(Some(&item.title));
        lbl_title.set_halign(Align::Start);
        lbl_title.set_xalign(0.0);
        lbl_title.set_ellipsize(pango::EllipsizeMode::End);
        lbl_title.add_css_class(if is_cur {
            "track-row-title-playing"
        } else {
            "track-row-title"
        });
        meta_box.append(&lbl_title);

        if !item.artist.is_empty() {
            let lbl_artist = Label::new(Some(&item.artist));
            lbl_artist.set_halign(Align::Start);
            lbl_artist.set_xalign(0.0);
            lbl_artist.set_ellipsize(pango::EllipsizeMode::End);
            lbl_artist.add_css_class("track-row-artist");
            meta_box.append(&lbl_artist);
        }

        // Column 3: Audio format badge pill (FLAC / WAV highlighted as Hi-Res)
        let (ext_label, is_hires) = track_extension_badge(&item.path);
        let lbl_badge = Label::new(Some(&ext_label));
        lbl_badge.set_valign(Align::Center);
        lbl_badge.add_css_class(if is_hires {
            "track-ext-hires"
        } else {
            "track-ext-badge"
        });

        row_box.append(&lbl_num);
        row_box.append(&meta_box);
        row_box.append(&lbl_badge);

        let row = ListBoxRow::new();
        row.set_child(Some(&row_box));
        list_box.append(&row);

        if is_cur {
            selected_row = Some(row);
        }
    }

    if let Some(ref row) = selected_row {
        list_box.select_row(Some(row));
    }
}

// ============================================================================
// Equalizer & DSP Studio Window (Single-Instance + Skin-Aware + Live Sync)
// ============================================================================

struct EqWindowHandle {
    window: Window,
    sync_ui: Rc<dyn Fn()>,
}

fn style_toggle_button(btn: &Button, active: bool, active_label: &str, inactive_label: &str) {
    btn.set_label(if active { active_label } else { inactive_label });
    btn.remove_css_class("preset-btn");
    btn.remove_css_class("preset-btn-active");
    btn.add_css_class(if active {
        "preset-btn-active"
    } else {
        "preset-btn"
    });
}

#[derive(Clone)]
struct StatusPillWidget {
    container: GtkBox,
    led: Label,
    text: Label,
}

impl StatusPillWidget {
    fn new(initial_text: &str, with_led: bool) -> Self {
        let container = GtkBox::new(Orientation::Horizontal, 5);
        container.set_valign(Align::Center);
        container.add_css_class("status-pill");

        let led = Label::new(Some("●"));
        led.add_css_class("led-off");
        if with_led {
            container.append(&led);
        }

        let text = Label::new(Some(initial_text));
        container.append(&text);

        Self {
            container,
            led,
            text,
        }
    }

    fn set_active(&self, active: bool, accent_led: bool, label: &str, tooltip: &str) {
        self.text.set_text(label);
        self.container.set_tooltip_text(Some(tooltip));
        self.container.remove_css_class("status-pill");
        self.container.remove_css_class("status-pill-active");
        self.container.add_css_class(if active {
            "status-pill-active"
        } else {
            "status-pill"
        });

        self.led.remove_css_class("led-on");
        self.led.remove_css_class("led-accent");
        self.led.remove_css_class("led-off");
        self.led.add_css_class(if !active {
            "led-off"
        } else if accent_led {
            "led-accent"
        } else {
            "led-on"
        });
    }
}

#[derive(Clone)]
struct StatusBarPills {
    stream_pill: StatusPillWidget,
    headroom_pill: StatusPillWidget,
    dsp_pill: StatusPillWidget,
    theme_pill: StatusPillWidget,
}

fn update_dsp_status_pills(pills: &StatusBarPills, theme_name: &str, engine: &AudioEngine) {
    // 1. Stream Format Pill (e.g. FLAC 24/96)
    if let Some(info) = engine.get_stream_info().format_badge() {
        pills.stream_pill.container.set_visible(true);
        pills.stream_pill.set_active(
            true,
            true,
            &info,
            "Current Decoded Audio Stream Format",
        );
    } else {
        pills.stream_pill.container.set_visible(false);
    }

    // 2. Auto-Headroom LED Pill
    let hr_on = engine.is_auto_headroom();
    let limiter_tip = if engine.is_limiter_active() {
        "Peak Limiter: Active"
    } else {
        "Peak Limiter: Bypass (Bit-Clean)"
    };
    pills.headroom_pill.set_active(
        hr_on,
        false,
        if hr_on { "Headroom ON" } else { "Headroom OFF" },
        &format!("Smart Anti-Clipping Auto-Headroom • {limiter_tip}"),
    );

    // 3. 32-Bit DSP+ LED Pill
    let enhanced = engine.has_active_enhancements();
    if enhanced {
        let mut active_parts = Vec::new();
        let stereo_pct = (engine.get_stereo_widening() * 100.0).round() as i32;
        if stereo_pct > 0 {
            active_parts.push(format!("Stereo {}%", stereo_pct));
        }
        if engine.is_punch_enabled() {
            active_parts.push("Studio Punch".to_string());
        }
        let rev_pct = (engine.get_room_reverb() * 100.0).round() as i32;
        if rev_pct > 0 {
            active_parts.push(format!("Room {}%", rev_pct));
        }
        pills.dsp_pill.set_active(
            true,
            true,
            "32-Bit DSP+",
            &format!("Active 32-Bit Float DSP: {} • {limiter_tip}", active_parts.join(" • ")),
        );
    } else {
        pills.dsp_pill.set_active(
            true,
            false,
            "32-Bit Float",
            &format!("Pure 32-Bit Float Baseline (Sinc Q10 • TPDF Dither • {limiter_tip})"),
        );
    }

    // 4. Theme Pill
    pills.theme_pill.text.set_text(theme_name);
}

fn draw_breathing_backdrop(cr: &Context, w: f64, h: f64, th: &Theme, phase: f64, bass: f64) {
    let (bg_r, bg_g, bg_b) = th.card_bg.cairo_f64();
    let (lo_r, lo_g, lo_b) = th.spec_low.cairo_f64();
    let (hi_r, hi_g, hi_b) = th.spec_high.cairo_f64();
    let (ac_r, ac_g, ac_b) = th.accent.cairo_f64();

    // Base rounded studio surface
    cr.set_source_rgb(bg_r, bg_g, bg_b);
    cairo_rounded_rect(cr, 0.0, 0.0, w, h, 10.0);
    let _ = cr.fill();

    let _ = cr.save();
    cairo_rounded_rect(cr, 0.0, 0.0, w, h, 10.0);
    cr.clip();

    // Slow drifting fluid mesh orb #1 (Bass-reactive)
    let x1 = w * (0.28 + 0.16 * (phase * 0.55).sin());
    let y1 = h * (0.58 + 0.18 * (phase * 0.41).cos());
    let r1 = (w.max(h) * (0.42 + 0.18 * bass)).max(40.0);
    let a1 = if th.is_dark() {
        0.13 + 0.14 * bass
    } else {
        0.07 + 0.08 * bass
    };
    let g1 = RadialGradient::new(x1, y1, 2.0, x1, y1, r1);
    g1.add_color_stop_rgba(0.0, lo_r, lo_g, lo_b, a1);
    g1.add_color_stop_rgba(1.0, lo_r, lo_g, lo_b, 0.0);
    let _ = cr.set_source(&g1);
    cr.rectangle(0.0, 0.0, w, h);
    let _ = cr.fill();

    // Slow drifting fluid mesh orb #2 (Treble/accent)
    let x2 = w * (0.74 + 0.14 * (phase * 0.37 + 1.8).cos());
    let y2 = h * (0.42 + 0.18 * (phase * 0.49 + 0.7).sin());
    let r2 = (w.max(h) * (0.38 + 0.15 * bass)).max(40.0);
    let a2 = if th.is_dark() {
        0.11 + 0.12 * bass
    } else {
        0.06 + 0.07 * bass
    };
    let g2 = RadialGradient::new(x2, y2, 2.0, x2, y2, r2);
    g2.add_color_stop_rgba(0.0, hi_r, hi_g, hi_b, a2);
    g2.add_color_stop_rgba(1.0, ac_r, ac_g, ac_b, 0.0);
    let _ = cr.set_source(&g2);
    cr.rectangle(0.0, 0.0, w, h);
    let _ = cr.fill();

    // Subtle horizontal dB reference gridlines
    let (bd_r, bd_g, bd_b) = th.border.cairo_f64();
    cr.set_source_rgba(bd_r, bd_g, bd_b, if th.is_dark() { 0.20 } else { 0.30 });
    cr.set_line_width(0.8);
    for frac in [0.25, 0.50, 0.75] {
        let gy = (h * frac).round() + 0.5;
        cr.move_to(8.0, gy);
        cr.line_to(w - 8.0, gy);
    }
    let _ = cr.stroke();

    let _ = cr.restore();
}

fn draw_visualizer_neon_bars(cr: &Context, w: f64, h: f64, th: &Theme, snap: &SpectrumState) {
    let count = snap.bars.len().max(1);
    let pad_x = 10.0;
    let pad_y = 9.0;
    let inner_w = (w - pad_x * 2.0).max(count as f64);
    let inner_h = (h - pad_y * 2.0).max(12.0);
    let gap = 2.0;
    let step = inner_w / count as f64;
    let base_y = pad_y + inner_h * 0.86;
    let bar_max_h = inner_h * 0.84;
    let refl_max_h = inner_h * 0.14;

    let (sr, sg, sb) = th.spec_slot.cairo_f64();
    let (tr, tg, tb) = th.text_main.cairo_f64();
    let dark = th.is_dark();

    for i in 0..count {
        let x0 = (pad_x + i as f64 * step).round();
        let x1 = (pad_x + (i + 1) as f64 * step).round();
        let bar_w = (x1 - x0 - gap).max(2.0);

        // Faint slot background
        cr.set_source_rgba(sr, sg, sb, if dark { 0.30 } else { 0.50 });
        cairo_rounded_rect(cr, x0, pad_y, bar_w, bar_max_h, 2.0);
        let _ = cr.fill();

        let val = snap.bars[i].clamp(0.0, 1.0) as f64;
        let bar_h = (val * bar_max_h).round().max(2.5);
        let y = base_y - bar_h;
        let col = th.bar_color(i, count);
        let (br, bg, bb) = col.cairo_f64();

        // Neon Bloom Halo (multi-layer soft outer glow when bar jumps)
        if val > 0.08 {
            let glow_alpha = if dark { 0.14 + 0.16 * val } else { 0.06 + 0.08 * val };
            cr.set_source_rgba(br, bg, bb, glow_alpha);
            cairo_rounded_rect(cr, x0 - 2.5, y - 3.0, bar_w + 5.0, bar_h + 6.0, 4.0);
            let _ = cr.fill();

            cr.set_source_rgba(br, bg, bb, glow_alpha * 0.55);
            cairo_rounded_rect(cr, x0 - 5.0, y - 5.0, bar_w + 10.0, bar_h + 10.0, 6.0);
            let _ = cr.fill();
        }

        // Vivid Vertical Gradient Bar Core
        let bar_grad = LinearGradient::new(0.0, y, 0.0, base_y);
        bar_grad.add_color_stop_rgba(0.0, (br + 0.22).min(1.0), (bg + 0.22).min(1.0), (bb + 0.22).min(1.0), 1.0);
        bar_grad.add_color_stop_rgba(1.0, br, bg, bb, 0.85);
        let _ = cr.set_source(&bar_grad);
        cairo_rounded_rect(cr, x0, y, bar_w, bar_h, 2.0);
        let _ = cr.fill();

        // Mirror Reflection under Baseline
        let refl_h = (val * refl_max_h).max(1.0);
        cr.set_source_rgba(br, bg, bb, if dark { 0.24 } else { 0.14 });
        cairo_rounded_rect(cr, x0, base_y + 2.0, bar_w, refl_h, 1.5);
        let _ = cr.fill();

        // Glowing Peak Hold Cap
        let peak = snap.peaks[i].clamp(0.0, 1.0) as f64;
        if peak > 0.05 {
            let peak_y = (base_y - (peak * bar_max_h).round() - 3.0).clamp(pad_y, base_y - 2.5);
            if dark {
                cr.set_source_rgba(1.0, 1.0, 1.0, 0.25);
                cairo_rounded_rect(cr, x0 - 1.5, peak_y - 1.5, bar_w + 3.0, 5.0, 2.0);
                let _ = cr.fill();
                cr.set_source_rgba(1.0, 1.0, 1.0, 0.96);
            } else {
                cr.set_source_rgba(tr, tg, tb, 0.90);
            }
            cairo_rounded_rect(cr, x0, peak_y, bar_w, 2.2, 1.0);
            let _ = cr.fill();
        }
    }
}

fn draw_visualizer_spectrogram(cr: &Context, w: f64, h: f64, th: &Theme, snap: &SpectrumState) {
    let pad_x = 10.0;
    let pad_y = 8.0;
    let inner_w = (w - pad_x * 2.0).max(10.0);
    let inner_h = (h - pad_y * 2.0).max(10.0);

    let cols = SPECTROGRAM_HISTORY;
    let col_w = (inner_w / cols as f64).max(1.5);
    let rows = SPECTRUM_BARS;
    let row_h = (inner_h / rows as f64).max(1.2);

    let (lo_r, lo_g, lo_b) = th.spec_low.cairo_f64();
    let (ac_r, ac_g, ac_b) = th.accent.cairo_f64();
    let (hi_r, hi_g, hi_b) = th.spec_high.cairo_f64();

    let offset = cols.saturating_sub(snap.history.len());
    for (idx, frame) in snap.history.iter().enumerate() {
        let x = pad_x + (offset + idx) as f64 * col_w;
        for (band, &val_f) in frame.iter().enumerate() {
            let v = val_f.clamp(0.0, 1.0) as f64;
            if v < 0.04 {
                continue;
            }
            let y = pad_y + inner_h - (band as f64 + 1.0) * row_h;
            let (r, g, b) = if v < 0.45 {
                let t = v / 0.45;
                (lo_r * t, lo_g * t, lo_b * t)
            } else if v < 0.80 {
                let t = (v - 0.45) / 0.35;
                (
                    lo_r + (ac_r - lo_r) * t,
                    lo_g + (ac_g - lo_g) * t,
                    lo_b + (ac_b - lo_b) * t,
                )
            } else {
                let t = (v - 0.80) / 0.20;
                (
                    hi_r + (1.0 - hi_r) * t,
                    hi_g + (1.0 - hi_g) * t,
                    hi_b + (1.0 - hi_b) * t,
                )
            };
            cr.set_source_rgba(r, g, b, (0.25 + 0.75 * v).min(1.0));
            cr.rectangle(x, y, col_w + 0.6, row_h + 0.5);
            let _ = cr.fill();
        }
    }
}

fn draw_visualizer_ribbon_wave(cr: &Context, w: f64, h: f64, th: &Theme, snap: &SpectrumState) {
    let pad_x = 10.0;
    let pad_y = 10.0;
    let inner_w = (w - pad_x * 2.0).max(10.0);
    let inner_h = (h - pad_y * 2.0).max(10.0);
    let mid_y = pad_y + inner_h * 0.68;
    let count = snap.bars.len().max(2);

    let layers: [(Rgb, f64, f64, f64); 3] = [
        (th.spec_high, 0.55, 0.35, 1.6),
        (th.spec_low, 0.75, 0.22, 0.8),
        (th.accent, 0.96, 0.0, 0.0),
    ];

    cr.set_line_cap(LineCap::Round);
    cr.set_line_join(LineJoin::Round);

    for (col, scale_amp, y_shift, phase_off) in layers {
        let (r, g, b) = col.cairo_f64();
        let base = mid_y - y_shift * inner_h * 0.22;

        // Build smooth spline points
        let mut pts = Vec::with_capacity(count);
        for i in 0..count {
            let t = i as f64 / (count - 1) as f64;
            let x = pad_x + t * inner_w;
            let bar = snap.bars[i].clamp(0.0, 1.0) as f64;
            let ripple = (t * 8.0 + snap.anim_phase + phase_off).sin() * (0.04 + 0.08 * snap.bass_energy);
            let amp = (bar * scale_amp + ripple.abs()).clamp(0.0, 1.0);
            let y = base - amp * inner_h * 0.60;
            pts.push((x, y));
        }

        // Translucent ribbon fill under curve
        cr.new_path();
        cr.move_to(pts[0].0, base);
        cr.line_to(pts[0].0, pts[0].1);
        for i in 0..pts.len() - 1 {
            let mx = (pts[i].0 + pts[i + 1].0) * 0.5;
            let my = (pts[i].1 + pts[i + 1].1) * 0.5;
            cr.curve_to(pts[i].0, pts[i].1, pts[i].0, pts[i].1, mx, my);
        }
        let last = *pts.last().unwrap();
        cr.line_to(last.0, last.1);
        cr.line_to(last.0, base);
        cr.close_path();

        let grad = LinearGradient::new(0.0, pad_y, 0.0, base);
        grad.add_color_stop_rgba(0.0, r, g, b, if th.is_dark() { 0.36 } else { 0.22 });
        grad.add_color_stop_rgba(1.0, r, g, b, 0.02);
        let _ = cr.set_source(&grad);
        let _ = cr.fill();

        // Neon Bloom Stroke (wide soft outer glow + crisp core stroke)
        for (lw, alpha) in [(6.0, 0.18), (2.2, 0.95)] {
            cr.new_path();
            cr.move_to(pts[0].0, pts[0].1);
            for i in 0..pts.len() - 1 {
                let mx = (pts[i].0 + pts[i + 1].0) * 0.5;
                let my = (pts[i].1 + pts[i + 1].1) * 0.5;
                cr.curve_to(pts[i].0, pts[i].1, pts[i].0, pts[i].1, mx, my);
            }
            cr.line_to(last.0, last.1);
            cr.set_source_rgba(r, g, b, alpha);
            cr.set_line_width(lw);
            let _ = cr.stroke();
        }
    }
}

fn format_stereo_pct(pct: i32) -> String {
    if pct <= 0 {
        "0% (Pure)".to_string()
    } else {
        format!("{}%", pct)
    }
}

fn format_reverb_pct(pct: i32) -> String {
    if pct <= 0 {
        "0% (Dry)".to_string()
    } else {
        format!("{}%", pct)
    }
}

fn open_equalizer_window(
    parent: &ApplicationWindow,
    eq_win_slot: &Rc<RefCell<Option<EqWindowHandle>>>,
    engine: &Rc<RefCell<AudioEngine>>,
    user_cfg: &Rc<RefCell<UserConfig>>,
    refresh_status: &Rc<dyn Fn()>,
) {
    if let Some(existing) = eq_win_slot.borrow().as_ref() {
        (existing.sync_ui)();
        existing.window.present();
        return;
    }

    let win = Window::builder()
        .title("Equalizer & 32-Bit Float DSP Studio — Audio Engine V10")
        .transient_for(parent)
        .default_width(780)
        .default_height(610)
        .icon_name("io.github.leumicard_code.AudioEngineV10")
        .build();
    win.add_css_class("studio-window");

    let root = GtkBox::new(Orientation::Vertical, 10);
    root.set_margin_top(12);
    root.set_margin_bottom(12);
    root.set_margin_start(14);
    root.set_margin_end(14);

    // Top Header + Auto Headroom Toggle
    let header_row = GtkBox::new(Orientation::Horizontal, 10);
    let lbl_header = Label::new(Some("10-Band Graphic Equalizer & 32-Bit Float DSP"));
    lbl_header.add_css_class("track-title");
    lbl_header.set_halign(Align::Start);
    lbl_header.set_hexpand(true);

    let init_headroom = engine.borrow().is_auto_headroom();
    let btn_headroom = Button::new();
    style_toggle_button(
        &btn_headroom,
        init_headroom,
        "✓ Auto Headroom: ON",
        "Auto Headroom: OFF",
    );

    {
        let engine = Rc::clone(engine);
        let cfg = Rc::clone(user_cfg);
        let refresh = Rc::clone(refresh_status);
        btn_headroom.connect_clicked(move |btn| {
            let on = {
                let mut c = cfg.borrow_mut();
                c.auto_headroom = !c.auto_headroom;
                c.save();
                c.auto_headroom
            };
            engine.borrow_mut().set_auto_headroom(on);
            style_toggle_button(btn, on, "✓ Auto Headroom: ON", "Auto Headroom: OFF");
            refresh();
        });
    }

    header_row.append(&lbl_header);
    header_row.append(&btn_headroom);
    root.append(&header_row);

    // Studio Presets Frame
    let preset_frame = make_section_frame(" Studio Presets ");
    let preset_row = GtkBox::new(Orientation::Horizontal, 8);
    preset_row.set_margin_top(8);
    preset_row.set_margin_bottom(8);
    preset_row.set_margin_start(10);
    preset_row.set_margin_end(10);
    preset_row.set_homogeneous(true);

    let current_gains = *engine.borrow().get_eq_bands();
    let mut band_scales: Vec<Scale> = Vec::with_capacity(10);
    let mut band_labels: Vec<Label> = Vec::with_capacity(10);
    let updating_sliders = Rc::new(Cell::new(false));

    // 10 Faders Box
    let bands_frame = make_section_frame(" Frequency Response Faders ");
    let bands_row = GtkBox::new(Orientation::Horizontal, 8);
    bands_row.set_margin_top(10);
    bands_row.set_margin_bottom(10);
    bands_row.set_margin_start(12);
    bands_row.set_margin_end(12);
    bands_row.set_homogeneous(true);
    bands_row.set_vexpand(true);

    for (band_idx, &freq) in EQ_FREQUENCIES.iter().enumerate() {
        let col = GtkBox::new(Orientation::Vertical, 6);
        col.set_vexpand(true);

        let init_db = current_gains[band_idx];
        let lbl_val = Label::new(Some(&format!("{:+.0}dB", init_db)));
        lbl_val.add_css_class("eq-db-label");

        let scale = Scale::with_range(Orientation::Vertical, -12.0, 12.0, 0.5);
        scale.set_inverted(true);
        scale.set_draw_value(false);
        scale.set_vexpand(true);
        scale.set_value(init_db);
        scale.add_css_class("studio-scale");

        let freq_text = if freq >= 1000 {
            format!("{:.1}k", freq as f32 / 1000.0)
        } else {
            format!("{}Hz", freq)
        };
        let lbl_freq = Label::new(Some(&freq_text));
        lbl_freq.add_css_class("eq-freq-label");

        {
            let engine = Rc::clone(engine);
            let cfg = Rc::clone(user_cfg);
            let lbl_val = lbl_val.clone();
            let updating = Rc::clone(&updating_sliders);
            scale.connect_value_changed(move |s| {
                let gain_db = s.value();
                lbl_val.set_text(&format!("{:+.0}dB", gain_db));
                if !updating.get() {
                    let mut eng = engine.borrow_mut();
                    eng.set_eq_band(band_idx, gain_db);
                    let mut c = cfg.borrow_mut();
                    c.eq_bands = *eng.get_eq_bands();
                    c.save();
                }
            });
        }

        col.append(&lbl_val);
        col.append(&scale);
        col.append(&lbl_freq);

        bands_row.append(&col);
        band_scales.push(scale);
        band_labels.push(lbl_val);
    }

    for preset in ALL_PRESETS {
        let btn = Button::with_label(&preset.to_string());
        btn.add_css_class("preset-btn");

        let engine = Rc::clone(engine);
        let cfg = Rc::clone(user_cfg);
        let scales = band_scales.clone();
        let labels = band_labels.clone();
        let updating = Rc::clone(&updating_sliders);

        btn.connect_clicked(move |_| {
            let gains = preset.gains();
            engine.borrow_mut().set_preset(preset);
            {
                let mut c = cfg.borrow_mut();
                c.eq_bands = gains;
                c.save();
            }
            updating.set(true);
            for i in 0..10 {
                scales[i].set_value(gains[i]);
                labels[i].set_text(&format!("{:+.0}dB", gains[i]));
            }
            updating.set(false);
        });

        preset_row.append(&btn);
    }

    preset_frame.set_child(Some(&preset_row));
    bands_frame.set_child(Some(&bands_row));

    root.append(&preset_frame);
    root.append(&bands_frame);

    // ========================================================================
    // Pure 32-Bit Float Spatial & Dynamics DSP Section (Optional — 0% Default)
    // ========================================================================
    let dsp_frame = make_section_frame(" 32-Bit Float Spatial & Dynamics DSP (Optional) ");
    let dsp_box = GtkBox::new(Orientation::Vertical, 8);
    dsp_box.set_margin_top(8);
    dsp_box.set_margin_bottom(10);
    dsp_box.set_margin_start(12);
    dsp_box.set_margin_end(12);

    let updating_dsp = Rc::new(Cell::new(false));
    let (has_stereo, has_reverb, has_punch, init_stereo_pct, init_reverb_pct, init_punch) = {
        let eng = engine.borrow();
        (
            eng.has_stereo_widener(),
            eng.has_room_reverb(),
            eng.has_compressor(),
            (eng.get_stereo_widening() * 100.0).round() as i32,
            (eng.get_room_reverb() * 100.0).round() as i32,
            eng.is_punch_enabled(),
        )
    };

    // Row 1: Pure F32LE Mid/Side Stereo Stage
    let stereo_row = GtkBox::new(Orientation::Horizontal, 10);
    stereo_row.set_valign(Align::Center);
    let lbl_stereo = Label::new(Some("Stereo Stage:"));
    lbl_stereo.add_css_class("filter-label");
    lbl_stereo.set_width_request(125);
    lbl_stereo.set_xalign(0.0);

    let stereo_scale = Scale::with_range(Orientation::Horizontal, 0.0, 100.0, 1.0);
    stereo_scale.set_draw_value(false);
    stereo_scale.set_hexpand(true);
    stereo_scale.set_value(init_stereo_pct as f64);
    stereo_scale.add_css_class("studio-scale");
    stereo_scale.set_sensitive(has_stereo);
    stereo_scale.set_tooltip_text(Some(if has_stereo {
        "Pure 32-bit float Mid/Side stereo stage widener (audiomixmatrix). 0% = bit-perfect bypass."
    } else {
        "GStreamer 'audiomixmatrix' plugin not installed on this system."
    }));

    let lbl_stereo_val = Label::new(Some(&format_stereo_pct(init_stereo_pct)));
    lbl_stereo_val.add_css_class("eq-db-label");
    lbl_stereo_val.set_width_request(86);
    lbl_stereo_val.set_xalign(1.0);

    {
        let engine = Rc::clone(engine);
        let cfg = Rc::clone(user_cfg);
        let lbl = lbl_stereo_val.clone();
        let updating = Rc::clone(&updating_dsp);
        let refresh = Rc::clone(refresh_status);
        stereo_scale.connect_value_changed(move |s| {
            let pct = s.value().round() as i32;
            lbl.set_text(&format_stereo_pct(pct));
            if !updating.get() {
                engine
                    .borrow_mut()
                    .set_stereo_widening(pct as f32 / 100.0);
                {
                    let mut c = cfg.borrow_mut();
                    c.stereo_width_pct = pct;
                    c.save();
                }
                refresh();
            }
        });
    }

    stereo_row.append(&lbl_stereo);
    stereo_row.append(&stereo_scale);
    stereo_row.append(&lbl_stereo_val);
    dsp_box.append(&stereo_row);

    // Row 2: Pure F32LE Acoustic Room Ambience
    let reverb_row = GtkBox::new(Orientation::Horizontal, 10);
    reverb_row.set_valign(Align::Center);
    let lbl_reverb = Label::new(Some("Room Ambience:"));
    lbl_reverb.add_css_class("filter-label");
    lbl_reverb.set_width_request(125);
    lbl_reverb.set_xalign(0.0);

    let reverb_scale = Scale::with_range(Orientation::Horizontal, 0.0, 100.0, 1.0);
    reverb_scale.set_draw_value(false);
    reverb_scale.set_hexpand(true);
    reverb_scale.set_value(init_reverb_pct as f64);
    reverb_scale.add_css_class("studio-scale");
    reverb_scale.set_sensitive(has_reverb);
    reverb_scale.set_tooltip_text(Some(if has_reverb {
        "Pure 32-bit float acoustic room ambience (freeverb). 0% = bit-identical dry bypass."
    } else {
        "GStreamer 'freeverb' plugin not installed on this system."
    }));

    let lbl_reverb_val = Label::new(Some(&format_reverb_pct(init_reverb_pct)));
    lbl_reverb_val.add_css_class("eq-db-label");
    lbl_reverb_val.set_width_request(86);
    lbl_reverb_val.set_xalign(1.0);

    {
        let engine = Rc::clone(engine);
        let cfg = Rc::clone(user_cfg);
        let lbl = lbl_reverb_val.clone();
        let updating = Rc::clone(&updating_dsp);
        let refresh = Rc::clone(refresh_status);
        reverb_scale.connect_value_changed(move |s| {
            let pct = s.value().round() as i32;
            lbl.set_text(&format_reverb_pct(pct));
            if !updating.get() {
                engine.borrow_mut().set_room_reverb(pct as f32 / 100.0);
                {
                    let mut c = cfg.borrow_mut();
                    c.room_reverb_pct = pct;
                    c.save();
                }
                refresh();
            }
        });
    }

    reverb_row.append(&lbl_reverb);
    reverb_row.append(&reverb_scale);
    reverb_row.append(&lbl_reverb_val);
    dsp_box.append(&reverb_row);

    // Row 3: Studio Punch Toggle + Note + Pure 32-Bit Default Reset
    let dsp_btn_row = GtkBox::new(Orientation::Horizontal, 10);
    dsp_btn_row.set_margin_top(4);
    dsp_btn_row.set_valign(Align::Center);

    let btn_punch = Button::new();
    style_toggle_button(
        &btn_punch,
        init_punch,
        "● Studio Punch: ON",
        "○ Studio Punch: OFF",
    );
    btn_punch.set_sensitive(has_punch);
    btn_punch.set_tooltip_text(Some(if has_punch {
        "Soft-knee 32-bit float dynamic warmth & punch (audiodynamic). OFF = exact 1:1 bypass."
    } else {
        "GStreamer 'audiodynamic' plugin not installed on this system."
    }));

    {
        let engine = Rc::clone(engine);
        let cfg = Rc::clone(user_cfg);
        let refresh = Rc::clone(refresh_status);
        btn_punch.connect_clicked(move |btn| {
            let on = {
                let mut c = cfg.borrow_mut();
                c.punch_enabled = !c.punch_enabled;
                c.save();
                c.punch_enabled
            };
            engine.borrow_mut().set_punch_enabled(on);
            style_toggle_button(btn, on, "● Studio Punch: ON", "○ Studio Punch: OFF");
            refresh();
        });
    }

    let lbl_dsp_note = Label::new(Some("Pure F32LE path • Set 0% / OFF for bit-clean baseline"));
    lbl_dsp_note.add_css_class("eq-freq-label");
    lbl_dsp_note.set_hexpand(true);
    lbl_dsp_note.set_halign(Align::Center);

    let btn_reset_dsp = Button::with_label("↺ Pure 32-Bit Default");
    btn_reset_dsp.add_css_class("preset-btn");
    btn_reset_dsp.set_tooltip_text(Some(
        "Turn off Stereo Stage, Room Ambience & Studio Punch and restore the clean 32-Bit Float engine default.",
    ));

    // Shared UI synchronization closure (used by Reset button AND external MenuBar actions)
    let sync_ui: Rc<dyn Fn()> = {
        let engine = Rc::clone(engine);
        let btn_headroom = btn_headroom.clone();
        let stereo_scale = stereo_scale.clone();
        let lbl_stereo_val = lbl_stereo_val.clone();
        let reverb_scale = reverb_scale.clone();
        let lbl_reverb_val = lbl_reverb_val.clone();
        let btn_punch = btn_punch.clone();
        let updating_dsp = Rc::clone(&updating_dsp);
        let band_scales = band_scales.clone();
        let band_labels = band_labels.clone();
        let updating_sliders = Rc::clone(&updating_sliders);

        Rc::new(move || {
            let (headroom, stereo_pct, reverb_pct, punch, gains) = {
                let eng = engine.borrow();
                (
                    eng.is_auto_headroom(),
                    (eng.get_stereo_widening() * 100.0).round() as i32,
                    (eng.get_room_reverb() * 100.0).round() as i32,
                    eng.is_punch_enabled(),
                    *eng.get_eq_bands(),
                )
            };

            style_toggle_button(
                &btn_headroom,
                headroom,
                "✓ Auto Headroom: ON",
                "Auto Headroom: OFF",
            );
            style_toggle_button(
                &btn_punch,
                punch,
                "● Studio Punch: ON",
                "○ Studio Punch: OFF",
            );

            updating_dsp.set(true);
            stereo_scale.set_value(stereo_pct as f64);
            lbl_stereo_val.set_text(&format_stereo_pct(stereo_pct));
            reverb_scale.set_value(reverb_pct as f64);
            lbl_reverb_val.set_text(&format_reverb_pct(reverb_pct));
            updating_dsp.set(false);

            updating_sliders.set(true);
            for i in 0..10 {
                band_scales[i].set_value(gains[i]);
                band_labels[i].set_text(&format!("{:+.0}dB", gains[i]));
            }
            updating_sliders.set(false);
        })
    };

    {
        let engine = Rc::clone(engine);
        let cfg = Rc::clone(user_cfg);
        let sync = Rc::clone(&sync_ui);
        let refresh = Rc::clone(refresh_status);
        btn_reset_dsp.connect_clicked(move |_| {
            engine.borrow_mut().reset_dsp_effects();
            {
                let mut c = cfg.borrow_mut();
                c.stereo_width_pct = 0;
                c.punch_enabled = false;
                c.room_reverb_pct = 0;
                c.auto_headroom = true;
                c.save();
            }
            sync();
            refresh();
        });
    }

    dsp_btn_row.append(&btn_punch);
    dsp_btn_row.append(&lbl_dsp_note);
    dsp_btn_row.append(&btn_reset_dsp);
    dsp_box.append(&dsp_btn_row);

    dsp_frame.set_child(Some(&dsp_box));
    root.append(&dsp_frame);

    let bottom_row = GtkBox::new(Orientation::Horizontal, 10);
    bottom_row.set_halign(Align::Center);
    let btn_close = Button::with_label("Close Studio");
    btn_close.add_css_class("studio-primary-btn");
    {
        let win_c = win.clone();
        btn_close.connect_clicked(move |_| {
            win_c.close();
        });
    }
    bottom_row.append(&btn_close);
    root.append(&bottom_row);

    {
        let slot = Rc::clone(eq_win_slot);
        let cfg = Rc::clone(user_cfg);
        win.connect_close_request(move |_| {
            cfg.borrow().save();
            *slot.borrow_mut() = None;
            glib::Propagation::Proceed
        });
    }

    win.set_child(Some(&root));
    *eq_win_slot.borrow_mut() = Some(EqWindowHandle {
        window: win.clone(),
        sync_ui,
    });
    win.present();
}

// ============================================================================
// Main Application Builder
// ============================================================================

fn build_ui(app: &Application) {
    let loaded_cfg = UserConfig::load();
    let initial_mode = loaded_cfg.theme;
    let initial_vol = loaded_cfg.volume_pct;
    let initial_eq = loaded_cfg.eq_bands;
    let initial_theme = Theme::get(initial_mode);

    let css_provider = CssProvider::new();
    css_provider.load_from_string(&initial_theme.to_gtk_css());
    if let Some(display) = gdk::Display::default() {
        gtk::style_context_add_provider_for_display(
            &display,
            &css_provider,
            gtk::STYLE_PROVIDER_PRIORITY_USER + 100,
        );

        let icon_theme = gtk::IconTheme::for_display(&display);
        for candidate in [
            "/app/share/icons",
            "/home/shay/code1/gtkplayer/data/icons",
            "data/icons",
        ] {
            if Path::new(candidate).exists() {
                icon_theme.add_search_path(candidate);
            }
        }
    }

    let user_cfg = Rc::new(RefCell::new(loaded_cfg.clone()));
    let active_theme = Rc::new(RefCell::new(initial_theme.clone()));
    let spectrum_state = Rc::new(RefCell::new(SpectrumState::new(SPECTRUM_BARS)));
    let eq_win_slot: Rc<RefCell<Option<EqWindowHandle>>> = Rc::new(RefCell::new(None));
    let (waveform_tx, waveform_rx) = mpsc::channel::<WaveformScanResult>();
    let waveform_gen = Rc::new(Cell::new(0u64));

    let mut raw_engine = AudioEngine::new().expect("Failed to initialize GStreamer AudioEngine");
    raw_engine.set_auto_headroom(loaded_cfg.auto_headroom);
    raw_engine.set_volume(initial_vol as f64 / 100.0);
    raw_engine.set_all_eq_bands(initial_eq);
    raw_engine.set_stereo_widening(loaded_cfg.stereo_width_pct.clamp(0, 100) as f32 / 100.0);
    raw_engine.set_punch_enabled(loaded_cfg.punch_enabled);
    raw_engine.set_room_reverb(loaded_cfg.room_reverb_pct.clamp(0, 100) as f32 / 100.0);
    let engine = Rc::new(RefCell::new(raw_engine));

    let restored_playlist: Vec<PlaylistItem> = loaded_cfg
        .playlist
        .into_iter()
        .map(|t| PlaylistItem {
            path: t.path,
            title: t.title,
            artist: t.artist,
        })
        .collect();

    let app_state = Rc::new(RefCell::new(AppState {
        playlist: restored_playlist,
        visible_indices: Vec::new(),
        filter_query: String::new(),
        current_idx: loaded_cfg.current_idx,
        is_playing: false,
    }));

    // ── Main Window (Pure GTK 4, Native Titlebar, MenuBar Visible) ─────────
    let window = ApplicationWindow::builder()
        .application(app)
        .title("Audio Engine V10 — Audiophile Studio")
        .default_width(545)
        .default_height(760)
        .icon_name("io.github.leumicard_code.AudioEngineV10")
        .show_menubar(true)
        .build();
    window.add_css_class("studio-window");

    let outer_vbox = GtkBox::new(Orientation::Vertical, 0);
    let main_vbox = GtkBox::new(Orientation::Vertical, 10);
    main_vbox.set_margin_top(10);
    main_vbox.set_margin_bottom(10);
    main_vbox.set_margin_start(12);
    main_vbox.set_margin_end(12);
    main_vbox.set_vexpand(true);

    // ========================================================================
    // 1. Audio Controller Section
    // ========================================================================
    let ctrl_frame = make_section_frame(" Audio Controller ");
    let ctrl_box = GtkBox::new(Orientation::Vertical, 6);
    ctrl_box.set_margin_top(8);
    ctrl_box.set_margin_bottom(10);
    ctrl_box.set_margin_start(12);
    ctrl_box.set_margin_end(12);

    let lbl_title = Label::new(Some("No Track Loaded"));
    lbl_title.add_css_class("track-title");
    lbl_title.set_halign(Align::Start);
    lbl_title.set_xalign(0.0);
    lbl_title.set_ellipsize(pango::EllipsizeMode::End);

    let lbl_artist = Label::new(Some("Add audio files or a music folder to start listening"));
    lbl_artist.add_css_class("track-artist");
    lbl_artist.set_halign(Align::Start);
    lbl_artist.set_xalign(0.0);
    lbl_artist.set_ellipsize(pango::EllipsizeMode::End);

    ctrl_box.append(&lbl_title);
    ctrl_box.append(&lbl_artist);

    // SoundCloud-Style Interactive Waveform Seek Bar Row
    let seek_row = GtkBox::new(Orientation::Horizontal, 10);
    seek_row.set_margin_top(4);
    seek_row.set_valign(Align::Center);
    let lbl_time = Label::new(Some("0:00 / 0:00"));
    lbl_time.add_css_class("time-label");
    lbl_time.set_width_request(92);
    lbl_time.set_xalign(0.0);

    let waveform_bar = WaveformSeekBar::new(&initial_theme);

    seek_row.append(&lbl_time);
    seek_row.append(waveform_bar.widget());
    ctrl_box.append(&seek_row);

    // Circular Transport & Volume Row
    let trans_row = GtkBox::new(Orientation::Horizontal, 8);
    trans_row.set_margin_top(4);
    trans_row.set_valign(Align::Center);

    let btn_prev = IconButton::new(
        IconName::Prev,
        IconRole::Standard,
        "Previous Track (Ctrl+Left)",
        &initial_theme,
    );
    let btn_play = IconButton::new(
        IconName::Play,
        IconRole::Hero,
        "Play / Pause (Ctrl+P)",
        &initial_theme,
    );
    let btn_next = IconButton::new(
        IconName::Next,
        IconRole::Standard,
        "Next Track (Ctrl+Right)",
        &initial_theme,
    );
    let btn_stop = IconButton::new(
        IconName::Stop,
        IconRole::Standard,
        "Stop Playback (Ctrl+S)",
        &initial_theme,
    );
    let btn_eq = IconButton::new(
        IconName::Eq,
        IconRole::Accent,
        "Equalizer & DSP Studio (Ctrl+E)",
        &initial_theme,
    );

    btn_stop.widget().set_margin_end(8);

    let spacer = GtkBox::new(Orientation::Horizontal, 0);
    spacer.set_hexpand(true);

    let vol_group = GtkBox::new(Orientation::Horizontal, 4);
    vol_group.set_valign(Align::Center);

    let btn_mute = IconButton::new(
        if initial_vol == 0 {
            IconName::VolumeMuted
        } else {
            IconName::Volume
        },
        IconRole::Micro,
        "Click to Mute / Unmute",
        &initial_theme,
    );
    btn_mute.widget().set_valign(Align::Center);

    let lbl_vol = Label::new(Some(&format!("{}%", initial_vol)));
    lbl_vol.add_css_class("vol-label");
    lbl_vol.set_width_request(38);
    lbl_vol.set_valign(Align::Center);
    lbl_vol.set_xalign(0.5);

    let volume_slider = StudioVolumeSlider::new(initial_vol as f64, &initial_theme);

    vol_group.append(btn_mute.widget());
    vol_group.append(&lbl_vol);
    vol_group.append(volume_slider.widget());

    trans_row.append(btn_prev.widget());
    trans_row.append(btn_play.widget());
    trans_row.append(btn_next.widget());
    trans_row.append(btn_stop.widget());
    trans_row.append(btn_eq.widget());
    trans_row.append(&spacer);
    trans_row.append(&vol_group);

    ctrl_box.append(&trans_row);
    ctrl_frame.set_child(Some(&ctrl_box));
    main_vbox.append(&ctrl_frame);

    // ========================================================================
    // 2. Live 64-Band Spectrum Visualizer Section (Bloom + Mesh + 3 Modes)
    // ========================================================================
    let spec_frame = make_section_frame(" Live Spectrum Studio ");
    let spec_box = GtkBox::new(Orientation::Vertical, 6);
    spec_box.set_margin_top(8);
    spec_box.set_margin_bottom(8);
    spec_box.set_margin_start(10);
    spec_box.set_margin_end(10);

    let spec_canvas = DrawingArea::builder()
        .content_height(116)
        .hexpand(true)
        .tooltip_text("Click to switch mode: Neon Bars + Bloom → Waterfall Spectrogram → 3D Ribbon Wave")
        .build();
    spec_canvas.set_cursor_from_name(Some("pointer"));

    {
        let spec_state = Rc::clone(&spectrum_state);
        let theme_ref = Rc::clone(&active_theme);
        spec_canvas.set_draw_func(move |_, cr, w, h| {
            let th = theme_ref.borrow();
            let snap = spec_state.borrow();
            let wf = w as f64;
            let hf = h as f64;

            draw_breathing_backdrop(cr, wf, hf, &th, snap.anim_phase, snap.bass_energy);
            match snap.mode {
                VisualizerMode::NeonBars => draw_visualizer_neon_bars(cr, wf, hf, &th, &snap),
                VisualizerMode::Spectrogram => draw_visualizer_spectrogram(cr, wf, hf, &th, &snap),
                VisualizerMode::RibbonWave => draw_visualizer_ribbon_wave(cr, wf, hf, &th, &snap),
            }
        });
    }

    let spec_footer = GtkBox::new(Orientation::Horizontal, 8);
    spec_footer.set_valign(Align::Center);

    let lbl_spec_mode = Label::new(Some(
        "64-Band Log RTA • 32-Bit Float DSP • Click visualizer to switch mode",
    ));
    lbl_spec_mode.add_css_class("spec-caption");
    lbl_spec_mode.set_halign(Align::Start);
    lbl_spec_mode.set_hexpand(true);
    lbl_spec_mode.set_ellipsize(pango::EllipsizeMode::End);

    let btn_viz_mode = Button::with_label(VisualizerMode::NeonBars.label());
    btn_viz_mode.add_css_class("viz-mode-pill");
    btn_viz_mode.set_tooltip_text(Some("Cycle Visualizer Mode"));

    let cycle_viz_mode: Rc<dyn Fn()> = {
        let spec_state = Rc::clone(&spectrum_state);
        let spec_canvas = spec_canvas.clone();
        let btn_viz_mode = btn_viz_mode.clone();
        Rc::new(move || {
            let next_mode = {
                let mut st = spec_state.borrow_mut();
                st.mode = st.mode.next();
                st.mode
            };
            btn_viz_mode.set_label(next_mode.label());
            spec_canvas.queue_draw();
        })
    };

    {
        let cycle = Rc::clone(&cycle_viz_mode);
        let click = GestureClick::new();
        click.connect_released(move |_, _, _, _| cycle());
        spec_canvas.add_controller(click);
    }
    {
        let cycle = Rc::clone(&cycle_viz_mode);
        btn_viz_mode.connect_clicked(move |_| cycle());
    }

    spec_footer.append(&lbl_spec_mode);
    spec_footer.append(&btn_viz_mode);

    spec_box.append(&spec_canvas);
    spec_box.append(&spec_footer);
    spec_frame.set_child(Some(&spec_box));
    main_vbox.append(&spec_frame);

    // ========================================================================
    // 3. Playlist & Media Library Section
    // ========================================================================
    let pl_frame = make_section_frame(" Playlist & Media Library ");
    pl_frame.set_vexpand(true);
    let pl_box = GtkBox::new(Orientation::Vertical, 8);
    pl_box.set_margin_top(8);
    pl_box.set_margin_bottom(10);
    pl_box.set_margin_start(10);
    pl_box.set_margin_end(10);
    pl_box.set_vexpand(true);

    let filter_row = GtkBox::new(Orientation::Horizontal, 6);
    filter_row.set_valign(Align::Center);

    // Integrated Search Pill: Magnifying glass + "Filter..." placeholder inside box!
    let filter_box = GtkBox::new(Orientation::Horizontal, 6);
    filter_box.add_css_class("studio-filter-box");
    filter_box.set_hexpand(true);
    filter_box.set_valign(Align::Center);
    filter_box.set_margin_end(4);

    let ico_search = StaticIcon::new(IconName::Search, 16, &initial_theme);
    ico_search.widget().set_valign(Align::Center);

    let txt_filter = Entry::new();
    txt_filter.add_css_class("studio-filter");
    txt_filter.set_placeholder_text(Some("Filter tracks or artists..."));
    txt_filter.set_hexpand(true);

    filter_box.append(ico_search.widget());
    filter_box.append(&txt_filter);

    let btn_add_files = IconButton::new(
        IconName::AddFile,
        IconRole::Compact,
        "Add Audio Files (Ctrl+O)",
        &initial_theme,
    );
    let btn_add_folder = IconButton::new(
        IconName::Folder,
        IconRole::Compact,
        "Add Music Folder",
        &initial_theme,
    );
    let btn_clear = IconButton::new(
        IconName::Trash,
        IconRole::Compact,
        "Clear Playlist (Ctrl+W)",
        &initial_theme,
    );

    filter_row.append(&filter_box);
    filter_row.append(btn_add_files.widget());
    filter_row.append(btn_add_folder.widget());
    filter_row.append(btn_clear.widget());

    let scrolled = ScrolledWindow::new();
    scrolled.add_css_class("playlist-scroll");
    scrolled.set_vexpand(true);
    scrolled.set_hexpand(true);

    let list_box = ListBox::new();
    list_box.add_css_class("studio-playlist");
    list_box.set_selection_mode(SelectionMode::Single);
    list_box.set_activate_on_single_click(false);
    scrolled.set_child(Some(&list_box));

    pl_box.append(&filter_row);
    pl_box.append(&scrolled);
    pl_frame.set_child(Some(&pl_box));
    main_vbox.append(&pl_frame);

    // ========================================================================
    // 4. Bottom FabFilter-Style Status Bar with Glowing LED Capsules
    // ========================================================================
    let status_bar = GtkBox::new(Orientation::Horizontal, 5);
    status_bar.add_css_class("status-bar");
    status_bar.set_valign(Align::Center);

    let status_left = Label::new(Some("System Ready"));
    status_left.add_css_class("status-label");
    status_left.set_halign(Align::Start);
    status_left.set_xalign(0.0);
    status_left.set_hexpand(true);
    status_left.set_ellipsize(pango::EllipsizeMode::End);

    let status_mid_pill = StatusPillWidget::new("0 tracks", false);
    let status_mid = status_mid_pill.text.clone();

    let status_pills = StatusBarPills {
        stream_pill: StatusPillWidget::new("", false),
        headroom_pill: StatusPillWidget::new("Headroom ON", true),
        dsp_pill: StatusPillWidget::new("32-Bit Float", true),
        theme_pill: StatusPillWidget::new(initial_theme.name, false),
    };

    let refresh_status_right: Rc<dyn Fn()> = {
        let pills = status_pills.clone();
        let active_theme = Rc::clone(&active_theme);
        let engine = Rc::clone(&engine);
        Rc::new(move || {
            let theme_name = active_theme.borrow().name;
            update_dsp_status_pills(&pills, theme_name, &engine.borrow());
        })
    };
    refresh_status_right();

    let sync_open_eq_window: Rc<dyn Fn()> = {
        let eq_slot = Rc::clone(&eq_win_slot);
        Rc::new(move || {
            if let Some(handle) = eq_slot.borrow().as_ref() {
                (handle.sync_ui)();
            }
        })
    };

    status_bar.append(&status_left);
    status_bar.append(&status_mid_pill.container);
    status_bar.append(&status_pills.stream_pill.container);
    status_bar.append(&status_pills.headroom_pill.container);
    status_bar.append(&status_pills.dsp_pill.container);
    status_bar.append(&status_pills.theme_pill.container);

    outer_vbox.append(&main_vbox);
    outer_vbox.append(&status_bar);
    window.set_child(Some(&outer_vbox));

    // Populate initial playlist
    {
        let mut st = app_state.borrow_mut();
        rebuild_playlist_listbox(&mut st, &list_box);
        status_mid.set_text(&format!("{} tracks", st.playlist.len()));
        if let Some(idx) = st.current_idx {
            if let Some(item) = st.playlist.get(idx) {
                lbl_title.set_text(&item.title);
                if !item.artist.is_empty() {
                    lbl_artist.set_text(&item.artist);
                } else {
                    lbl_artist.set_text("Ready to play saved track");
                }
                status_left.set_text(&format!("Ready: {}", item.title));
                let next_gen = waveform_gen.get().wrapping_add(1);
                waveform_gen.set(next_gen);
                spawn_waveform_scan(item.path.clone(), next_gen, waveform_tx.clone());
            }
        }
    }

    // ========================================================================
    // Core Playback & Playlist Closures
    // ========================================================================
    let play_track: Rc<dyn Fn(usize)> = {
        let engine = Rc::clone(&engine);
        let state = Rc::clone(&app_state);
        let cfg = Rc::clone(&user_cfg);
        let lbl_title = lbl_title.clone();
        let lbl_artist = lbl_artist.clone();
        let btn_play = btn_play.clone();
        let list_box = list_box.clone();
        let status_left = status_left.clone();
        let waveform_bar = waveform_bar.clone();
        let waveform_gen = Rc::clone(&waveform_gen);
        let waveform_tx = waveform_tx.clone();

        Rc::new(move |idx: usize| {
            let (item_path, path_str, title, artist) = {
                let mut st = state.borrow_mut();
                if idx >= st.playlist.len() {
                    return;
                }
                st.current_idx = Some(idx);
                st.is_playing = true;
                let item = st.playlist[idx].clone();
                rebuild_playlist_listbox(&mut st, &list_box);
                sync_playlist_to_config(&st, &cfg);
                (
                    item.path.clone(),
                    item.path.to_string_lossy().to_string(),
                    item.title,
                    item.artist,
                )
            };

            // Kick off background SoundCloud waveform scan for the new track
            waveform_bar.reset_placeholder();
            let next_gen = waveform_gen.get().wrapping_add(1);
            waveform_gen.set(next_gen);
            spawn_waveform_scan(item_path, next_gen, waveform_tx.clone());

            {
                let eng = engine.borrow();
                let _ = eng.load_file(&path_str);
                let _ = eng.play();
            }

            lbl_title.set_text(&title);
            if artist.is_empty() {
                lbl_artist.set_text("Playing Local Studio Stream");
            } else {
                lbl_artist.set_text(&artist);
            }
            btn_play.set_icon(IconName::Pause);
            status_left.set_text(&format!("Playing: {}", title));
        })
    };

    let add_paths_action: Rc<dyn Fn(Vec<PathBuf>) -> Option<usize>> = {
        let state = Rc::clone(&app_state);
        let cfg = Rc::clone(&user_cfg);
        let list_box = list_box.clone();
        let status_mid = status_mid.clone();

        Rc::new(move |paths: Vec<PathBuf>| {
            let mut first_added = None;
            let mut st = state.borrow_mut();
            for path in paths {
                if !is_audio_file(&path) {
                    continue;
                }
                if first_added.is_none() {
                    first_added = Some(st.playlist.len());
                }
                let (title, artist) = parse_stem_title_artist(&path);
                st.playlist.push(PlaylistItem {
                    path,
                    title,
                    artist,
                });
            }
            rebuild_playlist_listbox(&mut st, &list_box);
            status_mid.set_text(&format!("{} tracks", st.playlist.len()));
            sync_playlist_to_config(&st, &cfg);
            first_added
        })
    };

    // Handle CLI arguments
    let cli_paths = collect_cli_audio_paths();
    if !cli_paths.is_empty() {
        if let Some(start_idx) = add_paths_action(cli_paths) {
            play_track(start_idx);
        }
    }

    let pick_files_action: Rc<dyn Fn()> = {
        let win = window.clone();
        let add_paths = Rc::clone(&add_paths_action);
        Rc::new(move || {
            let filter = FileFilter::new();
            filter.set_name(Some("Audio Files"));
            for &ext in AUDIO_EXTENSIONS {
                filter.add_suffix(ext);
            }
            let filters = gio::ListStore::new::<FileFilter>();
            filters.append(&filter);

            let dlg = FileDialog::builder()
                .title("Add Audio Files")
                .filters(&filters)
                .build();

            let add_paths = Rc::clone(&add_paths);
            dlg.open_multiple(Some(&win), gio::Cancellable::NONE, move |res| {
                if let Ok(files) = res {
                    let mut out = Vec::new();
                    for i in 0..files.n_items() {
                        if let Some(obj) = files.item(i) {
                            if let Ok(gfile) = obj.downcast::<gio::File>() {
                                if let Some(p) = gfile.path() {
                                    out.push(p);
                                }
                            }
                        }
                    }
                    if !out.is_empty() {
                        add_paths(out);
                    }
                }
            });
        })
    };

    let pick_folder_action: Rc<dyn Fn()> = {
        let win = window.clone();
        let add_paths = Rc::clone(&add_paths_action);
        Rc::new(move || {
            let dlg = FileDialog::builder().title("Add Music Folder").build();
            let add_paths = Rc::clone(&add_paths);
            dlg.select_folder(Some(&win), gio::Cancellable::NONE, move |res| {
                if let Ok(gfile) = res {
                    if let Some(folder) = gfile.path() {
                        let mut files: Vec<PathBuf> = WalkDir::new(folder)
                            .into_iter()
                            .filter_map(Result::ok)
                            .filter(|e| e.file_type().is_file() && is_audio_file(e.path()))
                            .map(|e| e.into_path())
                            .collect();
                        files.sort();
                        if !files.is_empty() {
                            add_paths(files);
                        }
                    }
                }
            });
        })
    };

    let clear_playlist_action: Rc<dyn Fn()> = {
        let state = Rc::clone(&app_state);
        let cfg = Rc::clone(&user_cfg);
        let engine = Rc::clone(&engine);
        let list_box = list_box.clone();
        let status_left = status_left.clone();
        let status_mid = status_mid.clone();
        let lbl_title = lbl_title.clone();
        let lbl_artist = lbl_artist.clone();
        let lbl_time = lbl_time.clone();
        let waveform_bar = waveform_bar.clone();
        let waveform_gen = Rc::clone(&waveform_gen);
        let btn_play = btn_play.clone();

        Rc::new(move || {
            {
                let mut st = state.borrow_mut();
                st.playlist.clear();
                st.visible_indices.clear();
                st.current_idx = None;
                st.is_playing = false;
                while let Some(child) = list_box.first_child() {
                    list_box.remove(&child);
                }
                status_left.set_text("Playlist Cleared");
                status_mid.set_text("0 tracks");
                lbl_title.set_text("No Track Loaded");
                lbl_artist.set_text("Add audio files or a music folder to start listening");
                lbl_time.set_text("0:00 / 0:00");
                waveform_gen.set(waveform_gen.get().wrapping_add(1));
                waveform_bar.reset_placeholder();
                btn_play.set_icon(IconName::Play);
                sync_playlist_to_config(&st, &cfg);
            }
            let _ = engine.borrow().stop();
        })
    };

    let toggle_play_action: Rc<dyn Fn()> = {
        let engine = Rc::clone(&engine);
        let state = Rc::clone(&app_state);
        let btn_play = btn_play.clone();
        let play_selected = Rc::clone(&play_track);

        Rc::new(move || {
            let mut st = state.borrow_mut();
            if let Some(cur_idx) = st.current_idx {
                if st.is_playing {
                    let _ = engine.borrow().pause();
                    st.is_playing = false;
                    btn_play.set_icon(IconName::Play);
                } else {
                    let resumed = {
                        let eng = engine.borrow();
                        if eng.get_duration().is_some() {
                            let _ = eng.play();
                            true
                        } else {
                            false
                        }
                    };
                    if resumed {
                        st.is_playing = true;
                        btn_play.set_icon(IconName::Pause);
                    } else {
                        drop(st);
                        play_selected(cur_idx);
                    }
                }
            } else if !st.playlist.is_empty() {
                drop(st);
                play_selected(0);
            }
        })
    };

    let stop_action: Rc<dyn Fn()> = {
        let engine = Rc::clone(&engine);
        let state = Rc::clone(&app_state);
        let btn_play = btn_play.clone();
        let waveform_bar = waveform_bar.clone();
        let lbl_time = lbl_time.clone();
        Rc::new(move || {
            state.borrow_mut().is_playing = false;
            btn_play.set_icon(IconName::Play);
            waveform_bar.set_progress(0.0);
            lbl_time.set_text("0:00 / 0:00");
            let _ = engine.borrow().stop();
        })
    };

    let next_action: Rc<dyn Fn()> = {
        let state = Rc::clone(&app_state);
        let play = Rc::clone(&play_track);
        Rc::new(move || {
            let next_idx = {
                let st = state.borrow();
                if st.playlist.is_empty() {
                    None
                } else {
                    Some(st.current_idx.map(|i| (i + 1) % st.playlist.len()).unwrap_or(0))
                }
            };
            if let Some(n) = next_idx {
                play(n);
            }
        })
    };

    let prev_action: Rc<dyn Fn()> = {
        let state = Rc::clone(&app_state);
        let play = Rc::clone(&play_track);
        Rc::new(move || {
            let prev_idx = {
                let st = state.borrow();
                if st.playlist.is_empty() {
                    None
                } else {
                    Some(
                        st.current_idx
                            .map(|i| if i > 0 { i - 1 } else { st.playlist.len() - 1 })
                            .unwrap_or(0),
                    )
                }
            };
            if let Some(p) = prev_idx {
                play(p);
            }
        })
    };

    let apply_theme_action: Rc<dyn Fn(ThemeMode)> = {
        let active_theme = Rc::clone(&active_theme);
        let cfg = Rc::clone(&user_cfg);
        let css_provider = css_provider.clone();
        let btn_prev = btn_prev.clone();
        let btn_play = btn_play.clone();
        let btn_next = btn_next.clone();
        let btn_stop = btn_stop.clone();
        let btn_eq = btn_eq.clone();
        let btn_mute = btn_mute.clone();
        let volume_slider = volume_slider.clone();
        let ico_search = ico_search.clone();
        let btn_add_files = btn_add_files.clone();
        let btn_add_folder = btn_add_folder.clone();
        let btn_clear = btn_clear.clone();
        let waveform_bar = waveform_bar.clone();
        let spec_canvas = spec_canvas.clone();
        let refresh_status = Rc::clone(&refresh_status_right);

        Rc::new(move |mode: ThemeMode| {
            let new_theme = Theme::get(mode);
            css_provider.load_from_string(&new_theme.to_gtk_css());
            *active_theme.borrow_mut() = new_theme.clone();
            {
                let mut c = cfg.borrow_mut();
                c.theme = mode;
                c.save();
            }
            btn_prev.set_theme(&new_theme);
            btn_play.set_theme(&new_theme);
            btn_next.set_theme(&new_theme);
            btn_stop.set_theme(&new_theme);
            btn_eq.set_theme(&new_theme);
            btn_mute.set_theme(&new_theme);
            volume_slider.set_theme(&new_theme);
            ico_search.set_theme(&new_theme);
            btn_add_files.set_theme(&new_theme);
            btn_add_folder.set_theme(&new_theme);
            btn_clear.set_theme(&new_theme);
            waveform_bar.set_theme(&new_theme);
            refresh_status();
            spec_canvas.queue_draw();
        })
    };

    // ========================================================================
    // Wire Controls, Sliders, Search & Playlist Activation
    // ========================================================================
    {
        let toggle = Rc::clone(&toggle_play_action);
        btn_play.on_click(move || toggle());
    }
    {
        let stop = Rc::clone(&stop_action);
        btn_stop.on_click(move || stop());
    }
    {
        let next = Rc::clone(&next_action);
        btn_next.on_click(move || next());
    }
    {
        let prev = Rc::clone(&prev_action);
        btn_prev.on_click(move || prev());
    }
    {
        let win = window.clone();
        let eq_slot = Rc::clone(&eq_win_slot);
        let engine = Rc::clone(&engine);
        let cfg = Rc::clone(&user_cfg);
        let refresh = Rc::clone(&refresh_status_right);
        btn_eq.on_click(move || {
            open_equalizer_window(&win, &eq_slot, &engine, &cfg, &refresh);
        });
    }
    {
        let pick_files = Rc::clone(&pick_files_action);
        btn_add_files.on_click(move || pick_files());
    }
    {
        let pick_folder = Rc::clone(&pick_folder_action);
        btn_add_folder.on_click(move || pick_folder());
    }
    {
        let clear = Rc::clone(&clear_playlist_action);
        btn_clear.on_click(move || clear());
    }

    // Live Filter Entry
    {
        let state = Rc::clone(&app_state);
        let list_box = list_box.clone();
        txt_filter.connect_changed(move |entry| {
            let mut st = state.borrow_mut();
            st.filter_query = entry.text().to_string();
            rebuild_playlist_listbox(&mut st, &list_box);
        });
    }

    // Double-Click or Enter on Playlist Row
    {
        let state = Rc::clone(&app_state);
        let play = Rc::clone(&play_track);
        list_box.connect_row_activated(move |_, row| {
            let pos = row.index();
            if pos >= 0 {
                let real_idx = state.borrow().visible_indices.get(pos as usize).copied();
                if let Some(idx) = real_idx {
                    play(idx);
                }
            }
        });
    }

    // Custom Studio Volume Fader & Instant Mute Toggle
    {
        let engine = Rc::clone(&engine);
        let cfg = Rc::clone(&user_cfg);
        let lbl_vol = lbl_vol.clone();
        let btn_mute_c = btn_mute.clone();
        let volume_slider_c = volume_slider.clone();
        btn_mute.on_click(move || {
            let eng = engine.borrow();
            let now_muted = !eng.is_muted();
            eng.set_mute(now_muted);
            volume_slider_c.set_muted(now_muted);
            if now_muted {
                btn_mute_c.set_icon(IconName::VolumeMuted);
                lbl_vol.set_text("MUTE");
            } else {
                let pct = cfg.borrow().volume_pct;
                btn_mute_c.set_icon(if pct == 0 {
                    IconName::VolumeMuted
                } else {
                    IconName::Volume
                });
                lbl_vol.set_text(&format!("{}%", pct));
            }
        });
    }
    {
        let engine = Rc::clone(&engine);
        let cfg = Rc::clone(&user_cfg);
        let lbl_vol = lbl_vol.clone();
        let btn_mute = btn_mute.clone();
        volume_slider.on_change(move |pct| {
            let eng = engine.borrow();
            if eng.is_muted() {
                eng.set_mute(false);
            }
            eng.set_volume(pct as f64 / 100.0);
            btn_mute.set_icon(if pct == 0 {
                IconName::VolumeMuted
            } else {
                IconName::Volume
            });
            lbl_vol.set_text(&format!("{}%", pct));
            let mut c = cfg.borrow_mut();
            c.volume_pct = pct;
            c.save();
        });
    }

    // Interactive SoundCloud Waveform Seek Bar
    {
        let engine = Rc::clone(&engine);
        let lbl_time = lbl_time.clone();
        waveform_bar.on_seek(move |frac| {
            let eng = engine.borrow();
            if let Some(dur) = eng.get_duration() {
                if dur > 0.0 {
                    let target_sec = frac.clamp(0.0, 1.0) * dur;
                    lbl_time.set_text(&format!(
                        "{} / {}",
                        format_time(target_sec as u64),
                        format_time(dur as u64)
                    ));
                    let _ = eng.seek_position(target_sec);
                }
            }
        });
    }

    // ========================================================================
    // MenuBar Actions & Keyboard Shortcuts
    // ========================================================================
    let menubar = gio::Menu::new();

    let file_menu = gio::Menu::new();
    file_menu.append(Some("Add Audio Files..."), Some("app.add_files"));
    file_menu.append(Some("Add Folder..."), Some("app.add_folder"));
    file_menu.append(Some("Clear Playlist"), Some("app.clear_playlist"));
    file_menu.append(Some("Exit"), Some("app.quit"));
    menubar.append_submenu(Some("File"), &file_menu);

    let play_menu = gio::Menu::new();
    play_menu.append(Some("Play / Pause"), Some("app.play_toggle"));
    play_menu.append(Some("Next Track"), Some("app.next_track"));
    play_menu.append(Some("Previous Track"), Some("app.prev_track"));
    play_menu.append(Some("Stop"), Some("app.stop_track"));
    menubar.append_submenu(Some("Playback"), &play_menu);

    let dsp_menu = gio::Menu::new();
    dsp_menu.append(Some("Equalizer & DSP Studio..."), Some("app.open_eq"));

    let stereo_menu = gio::Menu::new();
    stereo_menu.append(Some("Off — Pure Default (0%)"), Some("app.dsp_stereo_0"));
    stereo_menu.append(Some("Subtle Width (30%)"), Some("app.dsp_stereo_30"));
    stereo_menu.append(Some("Wide Studio Stage (60%)"), Some("app.dsp_stereo_60"));
    stereo_menu.append(Some("Maximum Stage (100%)"), Some("app.dsp_stereo_100"));
    dsp_menu.append_submenu(Some("Stereo Stage (32-Bit Float)"), &stereo_menu);

    dsp_menu.append(
        Some("Toggle Studio Punch (Soft-Knee)"),
        Some("app.dsp_toggle_punch"),
    );

    let reverb_menu = gio::Menu::new();
    reverb_menu.append(Some("Off — Dry Default (0%)"), Some("app.dsp_reverb_0"));
    reverb_menu.append(Some("Intimate Studio Room (25%)"), Some("app.dsp_reverb_25"));
    reverb_menu.append(Some("Concert Hall (60%)"), Some("app.dsp_reverb_60"));
    dsp_menu.append_submenu(Some("Room Ambience (32-Bit Float)"), &reverb_menu);

    dsp_menu.append(Some("Toggle Auto Headroom"), Some("app.dsp_toggle_headroom"));
    dsp_menu.append(
        Some("Reset to Pure 32-Bit Float Default"),
        Some("app.dsp_reset_pure"),
    );
    menubar.append_submenu(Some("DSP"), &dsp_menu);

    let view_menu = gio::Menu::new();
    view_menu.append(Some("Equalizer & DSP Studio..."), Some("app.open_eq"));
    view_menu.append(Some("Switch Visualizer Mode"), Some("app.cycle_viz_mode"));

    let skin_menu = gio::Menu::new();
    for mode in ALL_THEMES {
        let th = Theme::get(mode);
        let act_name = match mode {
            ThemeMode::FrostLight => "app.skin_frost",
            ThemeMode::DarkElegance => "app.skin_elegance",
            ThemeMode::CyberpunkNeon => "app.skin_cyberpunk",
            ThemeMode::WarmVintage => "app.skin_vintage",
            ThemeMode::MatrixEmerald => "app.skin_emerald",
            ThemeMode::TokyoNight => "app.skin_tokyo",
        };
        skin_menu.append(Some(th.name), Some(act_name));
    }
    view_menu.append_submenu(Some("Theme & Skins"), &skin_menu);
    menubar.append_submenu(Some("View"), &view_menu);

    let help_menu = gio::Menu::new();
    help_menu.append(Some("About Audio Engine V10"), Some("app.about"));
    menubar.append_submenu(Some("Help"), &help_menu);

    app.set_menubar(Some(&menubar));

    let register_action = |name: &str, accel: Option<&str>, cb: Box<dyn Fn() + 'static>| {
        let act = gio::SimpleAction::new(name, None);
        act.connect_activate(move |_, _| cb());
        app.add_action(&act);
        if let Some(acc) = accel {
            app.set_accels_for_action(&format!("app.{}", name), &[acc]);
        }
    };

    {
        let pick_files = Rc::clone(&pick_files_action);
        register_action("add_files", Some("<Primary>o"), Box::new(move || pick_files()));
    }
    {
        let pick_folder = Rc::clone(&pick_folder_action);
        register_action("add_folder", None, Box::new(move || pick_folder()));
    }
    {
        let clear = Rc::clone(&clear_playlist_action);
        register_action("clear_playlist", Some("<Primary>w"), Box::new(move || clear()));
    }
    {
        let win = window.clone();
        register_action("quit", Some("<Primary>q"), Box::new(move || win.close()));
    }
    {
        let toggle = Rc::clone(&toggle_play_action);
        register_action("play_toggle", Some("<Primary>p"), Box::new(move || toggle()));
    }
    {
        let next = Rc::clone(&next_action);
        register_action("next_track", Some("<Primary>Right"), Box::new(move || next()));
    }
    {
        let prev = Rc::clone(&prev_action);
        register_action("prev_track", Some("<Primary>Left"), Box::new(move || prev()));
    }
    {
        let stop = Rc::clone(&stop_action);
        register_action("stop_track", Some("<Primary>s"), Box::new(move || stop()));
    }
    {
        let win = window.clone();
        let eq_slot = Rc::clone(&eq_win_slot);
        let engine = Rc::clone(&engine);
        let cfg = Rc::clone(&user_cfg);
        let refresh = Rc::clone(&refresh_status_right);
        register_action(
            "open_eq",
            Some("<Primary>e"),
            Box::new(move || {
                open_equalizer_window(&win, &eq_slot, &engine, &cfg, &refresh);
            }),
        );
    }

    {
        let cycle = Rc::clone(&cycle_viz_mode);
        register_action(
            "cycle_viz_mode",
            Some("<Primary>v"),
            Box::new(move || cycle()),
        );
    }

    // Pure 32-Bit Float DSP Menu Actions
    for (act_id, pct) in [
        ("dsp_stereo_0", 0i32),
        ("dsp_stereo_30", 30i32),
        ("dsp_stereo_60", 60i32),
        ("dsp_stereo_100", 100i32),
    ] {
        let engine = Rc::clone(&engine);
        let cfg = Rc::clone(&user_cfg);
        let status_left = status_left.clone();
        let refresh = Rc::clone(&refresh_status_right);
        let sync_eq = Rc::clone(&sync_open_eq_window);
        register_action(
            act_id,
            None,
            Box::new(move || {
                engine
                    .borrow_mut()
                    .set_stereo_widening(pct as f32 / 100.0);
                {
                    let mut c = cfg.borrow_mut();
                    c.stereo_width_pct = pct;
                    c.save();
                }
                if pct == 0 {
                    status_left.set_text("DSP: Stereo Stage OFF (Pure 32-Bit)");
                } else {
                    status_left.set_text(&format!("DSP: Stereo Stage {}%", pct));
                }
                refresh();
                sync_eq();
            }),
        );
    }

    {
        let engine = Rc::clone(&engine);
        let cfg = Rc::clone(&user_cfg);
        let status_left = status_left.clone();
        let refresh = Rc::clone(&refresh_status_right);
        let sync_eq = Rc::clone(&sync_open_eq_window);
        register_action(
            "dsp_toggle_punch",
            None,
            Box::new(move || {
                let on = {
                    let mut c = cfg.borrow_mut();
                    c.punch_enabled = !c.punch_enabled;
                    c.save();
                    c.punch_enabled
                };
                engine.borrow_mut().set_punch_enabled(on);
                status_left.set_text(if on {
                    "DSP: Studio Punch ON (Soft-Knee)"
                } else {
                    "DSP: Studio Punch OFF (Bypass)"
                });
                refresh();
                sync_eq();
            }),
        );
    }

    for (act_id, pct) in [
        ("dsp_reverb_0", 0i32),
        ("dsp_reverb_25", 25i32),
        ("dsp_reverb_60", 60i32),
    ] {
        let engine = Rc::clone(&engine);
        let cfg = Rc::clone(&user_cfg);
        let status_left = status_left.clone();
        let refresh = Rc::clone(&refresh_status_right);
        let sync_eq = Rc::clone(&sync_open_eq_window);
        register_action(
            act_id,
            None,
            Box::new(move || {
                engine.borrow_mut().set_room_reverb(pct as f32 / 100.0);
                {
                    let mut c = cfg.borrow_mut();
                    c.room_reverb_pct = pct;
                    c.save();
                }
                if pct == 0 {
                    status_left.set_text("DSP: Room Ambience OFF (Dry)");
                } else {
                    status_left.set_text(&format!("DSP: Room Ambience {}%", pct));
                }
                refresh();
                sync_eq();
            }),
        );
    }

    {
        let engine = Rc::clone(&engine);
        let cfg = Rc::clone(&user_cfg);
        let status_left = status_left.clone();
        let refresh = Rc::clone(&refresh_status_right);
        let sync_eq = Rc::clone(&sync_open_eq_window);
        register_action(
            "dsp_toggle_headroom",
            None,
            Box::new(move || {
                let on = {
                    let mut c = cfg.borrow_mut();
                    c.auto_headroom = !c.auto_headroom;
                    c.save();
                    c.auto_headroom
                };
                engine.borrow_mut().set_auto_headroom(on);
                status_left.set_text(if on {
                    "DSP: Auto Headroom ON"
                } else {
                    "DSP: Auto Headroom OFF"
                });
                refresh();
                sync_eq();
            }),
        );
    }

    {
        let engine = Rc::clone(&engine);
        let cfg = Rc::clone(&user_cfg);
        let status_left = status_left.clone();
        let refresh = Rc::clone(&refresh_status_right);
        let sync_eq = Rc::clone(&sync_open_eq_window);
        register_action(
            "dsp_reset_pure",
            Some("<Primary><Shift>r"),
            Box::new(move || {
                engine.borrow_mut().reset_dsp_effects();
                {
                    let mut c = cfg.borrow_mut();
                    c.stereo_width_pct = 0;
                    c.punch_enabled = false;
                    c.room_reverb_pct = 0;
                    c.auto_headroom = true;
                    c.save();
                }
                status_left.set_text("DSP: Restored Pure 32-Bit Float Default");
                refresh();
                sync_eq();
            }),
        );
    }

    for (act_id, mode) in [
        ("skin_frost", ThemeMode::FrostLight),
        ("skin_elegance", ThemeMode::DarkElegance),
        ("skin_cyberpunk", ThemeMode::CyberpunkNeon),
        ("skin_vintage", ThemeMode::WarmVintage),
        ("skin_emerald", ThemeMode::MatrixEmerald),
        ("skin_tokyo", ThemeMode::TokyoNight),
    ] {
        let apply = Rc::clone(&apply_theme_action);
        register_action(act_id, None, Box::new(move || apply(mode)));
    }

    {
        let win = window.clone();
        register_action(
            "about",
            Some("F1"),
            Box::new(move || {
                let dlg = gtk::AboutDialog::builder()
                    .transient_for(&win)
                    .modal(true)
                    .program_name("Audio Engine V10 — Audiophile DSP Studio")
                    .version("10.2.0 (Pure GTK 4 • 32-Bit Float DSP)")
                    .authors(vec!["Shay Kadosh (System Architect & Lead Developer)"])
                    .copyright("© 2000–2026 Shay Kadosh. All Rights Reserved.")
                    .comments(
                        "• Pure 32-Bit Float (F32LE) GStreamer DSP Pipeline\n\
                         • Sinc Quality-10 Resampler + TPDF Dithering + Peak Limiter\n\
                         • 10-Band Graphic EQ + Smart Anti-Clipping Auto-Headroom\n\
                         • Optional F32LE Stereo Stage, Studio Punch & Room Ambience\n\
                         • 64-Band Logarithmic RTA Spectrum + Peak Hold\n\
                         • Pure GTK 4 + Cairo Hardware-Accelerated Studio UI",
                    )
                    .build();
                dlg.present();
            }),
        );
    }

    // ========================================================================
    // High-Precision UI Timer (~60 FPS Visualizer + Waveform + Metadata Sync)
    // ========================================================================
    let engine_timer = Rc::clone(&engine);
    let state_timer = Rc::clone(&app_state);
    let cfg_timer = Rc::clone(&user_cfg);
    let spectrum_timer = Rc::clone(&spectrum_state);
    let spec_canvas_timer = spec_canvas.clone();
    let waveform_bar_timer = waveform_bar.clone();
    let waveform_gen_timer = Rc::clone(&waveform_gen);
    let lbl_time_timer = lbl_time.clone();
    let lbl_title_timer = lbl_title.clone();
    let lbl_artist_timer = lbl_artist.clone();
    let btn_play_timer = btn_play.clone();
    let list_box_timer = list_box.clone();
    let status_left_timer = status_left.clone();
    let refresh_status_timer = Rc::clone(&refresh_status_right);
    let play_next_eos = Rc::clone(&play_track);
    let last_sec_shown: Rc<Cell<Option<(u64, u64)>>> = Rc::new(Cell::new(None));

    glib::timeout_add_local(Duration::from_millis(16), move || {
        let mut next_to_play: Option<usize> = None;
        let mut reached_end = false;
        let mut got_fft = false;

        // Deliver completed background SoundCloud waveform scans
        while let Ok(res) = waveform_rx.try_recv() {
            if res.generation == waveform_gen_timer.get() {
                waveform_bar_timer.set_peaks(res.peaks);
            }
        }

        let (events, stream_dirty) = {
            let eng = engine_timer.borrow();
            (eng.poll_events(), eng.take_stream_info_dirty())
        };
        if stream_dirty {
            refresh_status_timer();
        }
        for evt in events {
            match evt {
                EngineEvent::Spectrum(fft_bins) => {
                    spectrum_timer.borrow_mut().update_from_fft(&fft_bins);
                    got_fft = true;
                }
                EngineEvent::MetadataUpdated(meta) => {
                    let mut st = state_timer.borrow_mut();
                    if let Some(cur) = st.current_idx {
                        if let Some(title) = meta.title {
                            if !title.trim().is_empty() {
                                st.playlist[cur].title = title.clone();
                                lbl_title_timer.set_text(&title);
                                status_left_timer.set_text(&format!("Playing: {}", title));
                            }
                        }
                        if let Some(artist) = meta.artist {
                            if !artist.trim().is_empty() {
                                st.playlist[cur].artist = artist.clone();
                                lbl_artist_timer.set_text(&artist);
                            }
                        }
                        rebuild_playlist_listbox(&mut st, &list_box_timer);
                        sync_playlist_to_config(&st, &cfg_timer);
                    }
                }
                EngineEvent::EndOfStream => {
                    let mut st = state_timer.borrow_mut();
                    next_to_play = st
                        .current_idx
                        .and_then(|i| (i + 1 < st.playlist.len()).then_some(i + 1));
                    if next_to_play.is_none() {
                        st.is_playing = false;
                        reached_end = true;
                    }
                }
                EngineEvent::Error(err_msg) => {
                    status_left_timer.set_text(&format!("Audio Error: {}", err_msg));
                }
            }
        }

        if reached_end {
            btn_play_timer.set_icon(IconName::Play);
        }

        let is_playing = state_timer.borrow().is_playing;
        {
            let mut spec = spectrum_timer.borrow_mut();
            spec.tick_animation(is_playing);
            if !got_fft && !is_playing {
                spec.decay();
            }
        }
        // Smooth 60 FPS animation for breathing mesh backdrop, neon glow, waterfall & ribbon wave
        spec_canvas_timer.queue_draw();

        if !waveform_bar_timer.is_dragging() {
            let eng = engine_timer.borrow();
            if let (Some(pos), Some(dur)) = (eng.get_position(), eng.get_duration()) {
                if dur > 0.0 {
                    let frac = (pos / dur).clamp(0.0, 1.0);
                    waveform_bar_timer.set_progress(frac);
                    let pair = (pos as u64, dur as u64);
                    if last_sec_shown.get() != Some(pair) {
                        last_sec_shown.set(Some(pair));
                        lbl_time_timer.set_text(&format!(
                            "{} / {}",
                            format_time(pair.0),
                            format_time(pair.1)
                        ));
                    }
                }
            }
        }

        if let Some(n) = next_to_play {
            play_next_eos(n);
        }

        glib::ControlFlow::Continue
    });

    {
        let cfg = Rc::clone(&user_cfg);
        window.connect_close_request(move |_| {
            cfg.borrow().save();
            glib::Propagation::Proceed
        });
    }

    window.present();
}

fn main() {
    let app = Application::builder()
        .application_id("io.github.shaykadosh.gtkplayer")
        .flags(gio::ApplicationFlags::NON_UNIQUE)
        .build();

    app.connect_activate(build_ui);
    let empty_args: [&str; 0] = [];
    app.run_with_args(&empty_args);
}
