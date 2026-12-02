// ============================================================================
// icons.rs — Anti-Aliased Cairo Studio Vector Icons & Glassmorphic Controls
// ============================================================================

use std::cell::RefCell;
use std::f64::consts::PI;
use std::rc::Rc;
use std::time::Duration;

use gtk::cairo::{Context, LineCap, LineJoin, RadialGradient};
use gtk::glib;
use gtk::prelude::*;
use gtk::{DrawingArea, EventControllerMotion, GestureClick};

use crate::theme::{Rgb, Theme};

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum IconName {
    Prev,
    Play,
    Pause,
    Next,
    Stop,
    Eq,
    Volume,
    VolumeMuted,
    Search,
    AddFile,
    Folder,
    Trash,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum IconRole {
    /// 40x40 glassmorphic transport control (Prev, Next, Stop)
    Standard,
    /// 52x52 glowing primary hero circle (Play / Pause)
    Hero,
    /// 42x42 accented studio control (EQ Studio)
    Accent,
    /// 36x36 compact glass toolbar icon (Add Files, Add Folder, Clear)
    Compact,
    /// 30x30 subtle inline icon button (Mute / Unmute)
    Micro,
}

impl IconRole {
    pub fn pixel_size(self) -> i32 {
        match self {
            Self::Standard => 40,
            Self::Hero => 52,
            Self::Accent => 42,
            Self::Compact => 36,
            Self::Micro => 30,
        }
    }

    pub fn icon_draw_px(self) -> f64 {
        match self {
            Self::Standard => 18.0,
            Self::Hero => 23.0,
            Self::Accent => 20.0,
            Self::Compact => 17.0,
            Self::Micro => 16.0,
        }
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

/// Renders one of the 11 studio vector icons in a normalized `24x24` coordinate space.
pub fn draw_icon_24(cr: &Context, icon: IconName, fg: Rgb) {
    let (r, g, b) = fg.cairo_f64();
    cr.set_source_rgb(r, g, b);
    cr.set_line_cap(LineCap::Round);
    cr.set_line_join(LineJoin::Round);

    match icon {
        IconName::Play => {
            cr.move_to(8.0, 5.2);
            cr.line_to(19.6, 12.0);
            cr.line_to(8.0, 18.8);
            cr.close_path();
            let _ = cr.fill();
        }
        IconName::Pause => {
            cairo_rounded_rect(cr, 6.5, 4.5, 4.2, 15.0, 1.8);
            let _ = cr.fill();
            cairo_rounded_rect(cr, 13.3, 4.5, 4.2, 15.0, 1.8);
            let _ = cr.fill();
        }
        IconName::Stop => {
            cairo_rounded_rect(cr, 5.5, 5.5, 13.0, 13.0, 2.6);
            let _ = cr.fill();
        }
        IconName::Prev => {
            cairo_rounded_rect(cr, 4.5, 5.0, 2.6, 14.0, 1.3);
            let _ = cr.fill();
            cr.move_to(19.5, 5.8);
            cr.line_to(19.5, 18.2);
            cr.line_to(9.6, 12.0);
            cr.close_path();
            let _ = cr.fill();
        }
        IconName::Next => {
            cr.move_to(4.5, 5.8);
            cr.line_to(4.5, 18.2);
            cr.line_to(14.4, 12.0);
            cr.close_path();
            let _ = cr.fill();
            cairo_rounded_rect(cr, 16.9, 5.0, 2.6, 14.0, 1.3);
            let _ = cr.fill();
        }
        IconName::Eq => {
            cr.set_line_width(2.0);
            for &x in &[6.0, 12.0, 18.0] {
                cr.move_to(x, 4.0);
                cr.line_to(x, 20.0);
            }
            let _ = cr.stroke();
            for &(x, y) in &[(6.0, 9.0), (12.0, 15.0), (18.0, 8.0)] {
                cr.arc(x, y, 2.6, 0.0, 2.0 * PI);
                let _ = cr.fill();
            }
        }
        IconName::Volume => {
            cr.move_to(11.0, 5.0);
            cr.line_to(6.5, 9.0);
            cr.line_to(3.0, 9.0);
            cr.line_to(3.0, 15.0);
            cr.line_to(6.5, 15.0);
            cr.line_to(11.0, 19.0);
            cr.close_path();
            let _ = cr.fill();

            cr.set_line_width(2.0);
            cr.new_sub_path();
            cr.arc(12.2, 12.0, 3.8, -0.68, 0.68);
            let _ = cr.stroke();

            cr.new_sub_path();
            cr.arc(12.2, 12.0, 7.2, -0.68, 0.68);
            let _ = cr.stroke();
        }
        IconName::VolumeMuted => {
            cr.move_to(11.0, 5.0);
            cr.line_to(6.5, 9.0);
            cr.line_to(3.0, 9.0);
            cr.line_to(3.0, 15.0);
            cr.line_to(6.5, 15.0);
            cr.line_to(11.0, 19.0);
            cr.close_path();
            let _ = cr.fill();

            cr.set_line_width(2.1);
            cr.move_to(15.0, 9.0);
            cr.line_to(20.6, 14.6);
            cr.move_to(20.6, 9.0);
            cr.line_to(15.0, 14.6);
            let _ = cr.stroke();
        }
        IconName::Search => {
            cr.set_line_width(2.2);
            cr.arc(11.0, 11.0, 6.4, 0.0, 2.0 * PI);
            let _ = cr.stroke();
            cr.move_to(15.8, 15.8);
            cr.line_to(20.5, 20.5);
            let _ = cr.stroke();
        }
        IconName::AddFile => {
            cr.set_line_width(2.0);
            cr.arc(12.0, 12.0, 8.5, 0.0, 2.0 * PI);
            let _ = cr.stroke();
            cr.set_line_width(2.2);
            cr.move_to(12.0, 8.0);
            cr.line_to(12.0, 16.0);
            cr.move_to(8.0, 12.0);
            cr.line_to(16.0, 12.0);
            let _ = cr.stroke();
        }
        IconName::Folder => {
            cr.set_line_width(2.0);
            cr.move_to(3.5, 7.0);
            cr.line_to(5.0, 5.2);
            cr.line_to(9.6, 5.2);
            cr.line_to(11.8, 7.4);
            cr.line_to(19.5, 7.4);
            cr.line_to(20.5, 8.5);
            cr.line_to(20.5, 18.0);
            cr.line_to(19.2, 19.2);
            cr.line_to(4.8, 19.2);
            cr.line_to(3.5, 18.0);
            cr.close_path();
            let _ = cr.stroke();
        }
        IconName::Trash => {
            cr.set_line_width(2.0);
            cr.move_to(4.5, 6.5);
            cr.line_to(19.5, 6.5);
            cr.move_to(9.5, 6.5);
            cr.line_to(9.5, 4.3);
            cr.line_to(14.5, 4.3);
            cr.line_to(14.5, 6.5);
            cr.move_to(6.8, 6.5);
            cr.line_to(7.7, 19.4);
            cr.line_to(16.3, 19.4);
            cr.line_to(17.2, 6.5);
            let _ = cr.stroke();
        }
    }
}

fn lerp(a: f64, b: f64, t: f64) -> f64 {
    a + (b - a) * t
}

fn lerp_rgb(a: Rgb, b: Rgb, t: f64) -> Rgb {
    Rgb(
        lerp(a.0 as f64, b.0 as f64, t).round() as u8,
        lerp(a.1 as f64, b.1 as f64, t).round() as u8,
        lerp(a.2 as f64, b.2 as f64, t).round() as u8,
    )
}

// ============================================================================
// Modern Glassmorphic Circular Studio Icon Control (`IconButton`)
// ============================================================================

struct IconBtnState {
    icon: IconName,
    role: IconRole,
    theme: Theme,
    hovered: bool,
    pressed: bool,
    hover_t: f64,
    animating: bool,
}

#[derive(Clone)]
pub struct IconButton {
    area: DrawingArea,
    state: Rc<RefCell<IconBtnState>>,
}

impl IconButton {
    pub fn new(icon: IconName, role: IconRole, tooltip: &str, theme: &Theme) -> Self {
        let sz = role.pixel_size();
        let area = DrawingArea::builder()
            .content_width(sz)
            .content_height(sz)
            .tooltip_text(tooltip)
            .build();
        area.set_cursor_from_name(Some("pointer"));

        let state = Rc::new(RefCell::new(IconBtnState {
            icon,
            role,
            theme: theme.clone(),
            hovered: false,
            pressed: false,
            hover_t: 0.0,
            animating: false,
        }));

        let state_draw = Rc::clone(&state);
        area.set_draw_func(move |_, cr, w, h| {
            let st = state_draw.borrow();
            let th = &st.theme;
            let sz = w.min(h) as f64;
            let center = sz / 2.0;
            let ht = st.hover_t;
            let (ac_r, ac_g, ac_b) = th.accent.cairo_f64();

            let (fg_col, icon_delta) = match st.role {
                IconRole::Hero => {
                    // Glowing outer neon halo around the Hero Play button
                    let radius = center - 4.0;
                    let halo = RadialGradient::new(
                        center,
                        center,
                        radius * 0.55,
                        center,
                        center,
                        center,
                    );
                    halo.add_color_stop_rgba(0.0, ac_r, ac_g, ac_b, 0.34 + 0.24 * ht);
                    halo.add_color_stop_rgba(1.0, ac_r, ac_g, ac_b, 0.0);
                    let _ = cr.set_source(&halo);
                    cr.arc(center, center, center, 0.0, 2.0 * PI);
                    let _ = cr.fill();

                    if st.pressed {
                        let (br, bg, bb) = th.btn_bg.cairo_f64();
                        cr.set_source_rgb(br, bg, bb);
                    } else {
                        let (fr, fg, fb) = th.accent.cairo_f64();
                        cr.set_source_rgb(
                            (fr + 0.07 * ht).min(1.0),
                            (fg + 0.07 * ht).min(1.0),
                            (fb + 0.07 * ht).min(1.0),
                        );
                    }
                    cr.arc(center, center, radius, 0.0, 2.0 * PI);
                    let _ = cr.fill_preserve();

                    if st.pressed {
                        cr.set_source_rgba(ac_r, ac_g, ac_b, 0.95);
                        cr.set_line_width(2.0);
                        let _ = cr.stroke();
                        (th.accent, -1.0)
                    } else {
                        cr.set_source_rgba(1.0, 1.0, 1.0, 0.22 + 0.28 * ht);
                        cr.set_line_width(1.4);
                        let _ = cr.stroke();
                        (th.accent_fg, 0.8 * ht)
                    }
                }
                IconRole::Accent => {
                    // Studio EQ button: subtle translucent accent glass at rest -> vivid on hover
                    let radius = center - 2.5;
                    if st.pressed {
                        let (cr_r, cr_g, cr_b) = th.card_bg.cairo_f64();
                        cr.set_source_rgb(cr_r, cr_g, cr_b);
                        cr.arc(center, center, radius, 0.0, 2.0 * PI);
                        let _ = cr.fill_preserve();
                        cr.set_source_rgba(ac_r, ac_g, ac_b, 0.95);
                        cr.set_line_width(1.6);
                        let _ = cr.stroke();
                        (th.accent, -1.0)
                    } else {
                        cr.set_source_rgba(ac_r, ac_g, ac_b, 0.12 + 0.80 * ht);
                        cr.arc(center, center, radius, 0.0, 2.0 * PI);
                        let _ = cr.fill_preserve();
                        cr.set_source_rgba(ac_r, ac_g, ac_b, 0.28 + 0.65 * ht);
                        cr.set_line_width(1.2);
                        let _ = cr.stroke();
                        (lerp_rgb(th.accent, th.accent_fg, ht), 0.4 * ht)
                    }
                }
                IconRole::Standard | IconRole::Compact | IconRole::Micro => {
                    // Modern frameless glassmorphic buttons:
                    // At rest: barely-there 10% translucent border, clean open surface.
                    // On hover: smooth glass fill + subtle accent rim.
                    let radius = center - 2.2;
                    if st.pressed {
                        cr.set_source_rgba(ac_r, ac_g, ac_b, 0.92);
                        cr.arc(center, center, radius, 0.0, 2.0 * PI);
                        let _ = cr.fill();
                        (th.accent_fg, -1.0)
                    } else {
                        let glass_rgb = if th.is_dark() { 1.0 } else { 0.0 };
                        // Fill fades smoothly from 0.02 -> 0.13 on hover
                        cr.set_source_rgba(
                            glass_rgb,
                            glass_rgb,
                            glass_rgb,
                            if th.is_dark() {
                                0.02 + 0.10 * ht
                            } else {
                                0.015 + 0.065 * ht
                            },
                        );
                        cr.arc(center, center, radius, 0.0, 2.0 * PI);
                        let _ = cr.fill_preserve();

                        // 10% translucent ring at rest -> soft accent highlight on hover
                        if ht > 0.05 {
                            cr.set_source_rgba(ac_r, ac_g, ac_b, 0.10 + 0.55 * ht);
                        } else {
                            cr.set_source_rgba(glass_rgb, glass_rgb, glass_rgb, 0.10);
                        }
                        cr.set_line_width(1.15);
                        let _ = cr.stroke();

                        (lerp_rgb(th.text_main, th.accent, ht * 0.85), 0.35 * ht)
                    }
                }
            };

            let icon_px = st.role.icon_draw_px() + icon_delta;
            let offset = (sz - icon_px) / 2.0;
            let scale = icon_px / 24.0;

            let _ = cr.save();
            cr.translate(offset, offset);
            cr.scale(scale, scale);
            draw_icon_24(cr, st.icon, fg_col);
            let _ = cr.restore();
        });

        let start_anim = |st: Rc<RefCell<IconBtnState>>, area_c: DrawingArea| {
            let already = {
                let mut b = st.borrow_mut();
                if b.animating {
                    true
                } else {
                    b.animating = true;
                    false
                }
            };
            if already {
                return;
            }
            glib::timeout_add_local(Duration::from_millis(16), move || {
                let mut b = st.borrow_mut();
                let target = if b.hovered { 1.0 } else { 0.0 };
                let diff = target - b.hover_t;
                if diff.abs() < 0.04 {
                    b.hover_t = target;
                    b.animating = false;
                    drop(b);
                    area_c.queue_draw();
                    glib::ControlFlow::Break
                } else {
                    b.hover_t += diff * 0.28;
                    drop(b);
                    area_c.queue_draw();
                    glib::ControlFlow::Continue
                }
            });
        };

        let motion = EventControllerMotion::new();
        {
            let st = Rc::clone(&state);
            let area_c = area.clone();
            motion.connect_enter(move |_, _, _| {
                st.borrow_mut().hovered = true;
                start_anim(Rc::clone(&st), area_c.clone());
            });
        }
        {
            let st = Rc::clone(&state);
            let area_c = area.clone();
            motion.connect_leave(move |_| {
                {
                    let mut b = st.borrow_mut();
                    b.hovered = false;
                    b.pressed = false;
                }
                start_anim(Rc::clone(&st), area_c.clone());
            });
        }
        area.add_controller(motion);

        Self { area, state }
    }

    pub fn widget(&self) -> &DrawingArea {
        &self.area
    }

    pub fn set_icon(&self, icon: IconName) {
        let mut st = self.state.borrow_mut();
        if st.icon != icon {
            st.icon = icon;
            drop(st);
            self.area.queue_draw();
        }
    }

    pub fn set_theme(&self, theme: &Theme) {
        self.state.borrow_mut().theme = theme.clone();
        self.area.queue_draw();
    }

    pub fn on_click<F: Fn() + 'static>(&self, callback: F) {
        let click = GestureClick::new();
        {
            let st = Rc::clone(&self.state);
            let area_c = self.area.clone();
            click.connect_pressed(move |_, _, _, _| {
                st.borrow_mut().pressed = true;
                area_c.queue_draw();
            });
        }
        {
            let st = Rc::clone(&self.state);
            let area_c = self.area.clone();
            click.connect_released(move |_, _, _, _| {
                let was_pressed = st.borrow().pressed;
                st.borrow_mut().pressed = false;
                area_c.queue_draw();
                if was_pressed {
                    callback();
                }
            });
        }
        self.area.add_controller(click);
    }
}

// ============================================================================
// Non-Interactive Crisp Studio Icon (`StaticIcon`) — Volume, Search
// ============================================================================

#[derive(Clone)]
pub struct StaticIcon {
    area: DrawingArea,
    theme: Rc<RefCell<Theme>>,
}

impl StaticIcon {
    pub fn new(icon: IconName, size_px: i32, theme: &Theme) -> Self {
        let area = DrawingArea::builder()
            .content_width(size_px)
            .content_height(size_px)
            .build();
        let theme_rc = Rc::new(RefCell::new(theme.clone()));

        let th_draw = Rc::clone(&theme_rc);
        area.set_draw_func(move |_, cr, w, h| {
            let th = th_draw.borrow();
            let sz = w.min(h) as f64;
            let scale = sz / 24.0;
            let _ = cr.save();
            cr.scale(scale, scale);
            draw_icon_24(cr, icon, th.text_muted);
            let _ = cr.restore();
        });

        Self {
            area,
            theme: theme_rc,
        }
    }

    pub fn widget(&self) -> &DrawingArea {
        &self.area
    }

    pub fn set_theme(&self, theme: &Theme) {
        *self.theme.borrow_mut() = theme.clone();
        self.area.queue_draw();
    }
}
