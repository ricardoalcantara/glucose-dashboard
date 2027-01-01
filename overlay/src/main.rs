//! Always-on-top glucose window for Windows and Linux (on GNOME/Wayland, through XWayland).
//! Left button drags it; right button opens the menu.
//! Informational only: not a medical device and not a replacement for the sensor's alarms.

// On Windows, do not open a console next to the window.
#![cfg_attr(not(debug_assertions), windows_subsystem = "windows")]

mod glucose;
mod monitor;
mod notify;

use std::time::Duration;

use chrono::{DateTime, Local, Utc};
use eframe::egui::{self, Align, Align2, Color32, Layout, RichText, Sense, Stroke, ViewportCommand};
use egui_plot::{HLine, Line, LineStyle, Plot, PlotPoint, PlotPoints, PlotUi, Points, Span, Text, VLine};

use glucose::{Alert, Level, Reading, Status, TARGET_HIGH, TARGET_LOW, Trend, View};
use monitor::{HISTORY_HOURS, Shared};

const SIZE: [f32; 2] = [340.0, 190.0];
const MARGIN: i32 = 12;
/// Height of GNOME's top bar; Windows has no bar at the top.
const TOP_BAR: i32 = if cfg!(target_os = "linux") { 32 } else { 0 };

const DARK: Color32 = Color32::from_rgb(20, 20, 28);
const TEXT: Color32 = Color32::from_rgb(230, 234, 240);
const MUTED: Color32 = Color32::from_rgb(150, 160, 175);
const TEAL: Color32 = Color32::from_rgb(94, 234, 212);
const PINK: Color32 = Color32::from_rgb(232, 121, 249);
const YELLOW: Color32 = Color32::from_rgb(250, 204, 21);
const ORANGE: Color32 = Color32::from_rgb(251, 146, 60);
const RED: Color32 = Color32::from_rgb(248, 70, 70);

/// How each situation looks.
struct Look {
    color: Color32,
    border: Option<Color32>,
    blink: bool,
    scale: f32,
}

impl Look {
    fn of(view: &View) -> Self {
        let (color, border, blink, scale) = match view {
            View::NoData { .. } => (MUTED, Some(MUTED), false, 1.0),
            View::Live(status) => match status.level {
                Level::Normal => (TEAL, None, false, 1.0),
                Level::Falling => (TEAL, Some(YELLOW), false, 1.0),
                Level::Low90 => (YELLOW, Some(YELLOW), false, 1.0),
                Level::Low80 => (ORANGE, Some(ORANGE), false, 1.2),
                Level::FastDrop => (ORANGE, Some(ORANGE), true, 1.2),
                Level::Low70 => (RED, Some(RED), true, 1.5),
            },
        };
        Self { color, border, blink, scale }
    }
}

struct Overlay {
    feed: Shared,
    scale: f32,
    #[cfg(target_os = "linux")]
    drag: x11_drag::Drag,
}

impl Overlay {
    fn new(cc: &eframe::CreationContext<'_>) -> Result<Self, Box<dyn std::error::Error + Send + Sync>> {
        // The window is still hidden here, so it first appears in the right corner.
        if let Some(window) = cc.winit_window()
            && let Some(monitor) = window.primary_monitor()
        {
            let scaled = |v: i32| (v as f64 * monitor.scale_factor()).round() as i32;
            let mut position = monitor.position();
            position.x += monitor.size().width as i32 - window.outer_size().width as i32 - scaled(MARGIN);
            position.y += scaled(TOP_BAR + MARGIN);
            window.set_outer_position(position);
        }

        // Selectable text captures the press, which would stop the window from being dragged by it.
        cc.egui_ctx.all_styles_mut(|style| style.interaction.selectable_labels = false);
        let ctx = cc.egui_ctx.clone();
        Ok(Self {
            feed: monitor::start(move || ctx.request_repaint()),
            scale: 1.0,
            #[cfg(target_os = "linux")]
            drag: x11_drag::Drag::new()?,
        })
    }

    fn dragging(&self) -> bool {
        #[cfg(target_os = "linux")]
        return self.drag.active();
        #[cfg(not(target_os = "linux"))]
        false
    }

    /// Resizes keeping the top right corner in place and the window inside the monitor.
    fn resize(&mut self, ctx: &egui::Context, window: &winit::window::Window, scale: f32) {
        if scale == self.scale || self.dragging() {
            return;
        }
        let pixels = |points: f32, scale: f32| (points as f64 * scale as f64 * window.scale_factor()).round() as i32;
        let (width, height) = (pixels(SIZE[0], scale), pixels(SIZE[1], scale));
        if let Ok(mut position) = window.outer_position() {
            position.x += pixels(SIZE[0], self.scale) - width;
            if let Some(monitor) = window.current_monitor() {
                let (origin, size) = (monitor.position(), monitor.size());
                position.x = position.x.min(origin.x + size.width as i32 - width).max(origin.x);
                position.y = position.y.min(origin.y + size.height as i32 - height).max(origin.y);
            }
            window.set_outer_position(position);
        }
        let _ = window.request_inner_size(winit::dpi::PhysicalSize::new(width as u32, height as u32));
        ctx.set_zoom_factor(scale);
        self.scale = scale;
    }
}

impl eframe::App for Overlay {
    fn clear_color(&self, _visuals: &egui::Visuals) -> [f32; 4] {
        [0.0; 4]
    }

    fn ui(&mut self, ui: &mut egui::Ui, frame: &mut eframe::Frame) {
        // Always redraw, to blink and to notice stale data without a new response.
        ui.ctx().request_repaint_after(Duration::from_millis(500));

        let now = Utc::now();
        let feed = self.feed.get();
        let view = glucose::evaluate(&feed.readings, feed.problem.as_deref(), now);
        let look = Look::of(&view);

        let response = ui.interact(ui.max_rect(), ui.scope_id().with("overlay"), Sense::click_and_drag());
        response.context_menu(|ui| {
            if ui.button("Testar alerta").clicked() {
                test_alert();
                ui.close();
            }
            if ui.button("Fechar").clicked() {
                ui.ctx().send_viewport_cmd(ViewportCommand::Close);
            }
        });

        #[cfg(target_os = "linux")]
        if let Some(window) = frame.winit_window() {
            let held = response.is_pointer_button_down_on() && ui.input(|i| i.pointer.primary_down());
            self.drag.update(window, held);
        }
        #[cfg(not(target_os = "linux"))]
        if response.drag_started_by(egui::PointerButton::Primary) {
            ui.ctx().send_viewport_cmd(ViewportCommand::StartDrag);
        }
        if let Some(window) = frame.winit_window() {
            self.resize(ui.ctx(), window, look.scale);
        }

        // Blinks once per second.
        let lit = look.blink && now.timestamp_subsec_millis() < 500;
        let background = if lit { DARK.lerp_to_gamma(look.color, 0.55) } else { DARK };
        egui::Frame::new()
            .fill(background.gamma_multiply(if look.blink { 0.95 } else { 0.85 }))
            .stroke(look.border.map_or(Stroke::NONE, |color| Stroke::new(2.0, color)))
            .corner_radius(10)
            .inner_margin(8)
            .show(ui, |ui| {
                let color = if lit { Color32::WHITE } else { look.color };
                let muted = if lit { Color32::WHITE } else { MUTED };
                match &view {
                    View::Live(status) => live_header(ui, status, color, muted, now),
                    View::NoData { reason, last } => no_data_header(ui, reason, last.as_ref(), now),
                }
                chart(ui, &feed.readings, &view, muted, now);
            });
    }
}

fn live_header(ui: &mut egui::Ui, status: &Status, color: Color32, muted: Color32, now: DateTime<Utc>) {
    ui.horizontal(|ui| {
        ui.label(RichText::new(status.latest.mgdl.to_string()).size(42.0).strong().color(color));
        if let Some(trend) = status.trend {
            arrow(ui, trend, if trend.is_falling() && color == TEAL { YELLOW } else { color });
        }
        ui.with_layout(Layout::top_down(Align::Max), |ui| {
            ui.spacing_mut().item_spacing.y = 2.0;
            let age = (now - status.latest.ts).num_minutes().max(0);
            ui.label(RichText::new(format!("há {age} min")).size(12.0).color(muted));
            if let Some(trend) = status.trend {
                ui.label(RichText::new(trend.label()).size(12.0).color(TEXT));
            }
            if let Some(forecast) = status.forecast {
                let text = match forecast.low_at {
                    Some(at) => format!("70 às {}", at.with_timezone(&Local).format("%H:%M")),
                    None => format!("em 1h: {:.0}", forecast.mgdl),
                };
                ui.label(RichText::new(text).size(13.0).strong().color(TEXT));
            }
        });
    });
}

fn no_data_header(ui: &mut egui::Ui, reason: &str, last: Option<&Reading>, now: DateTime<Utc>) {
    ui.label(RichText::new("SEM DADOS").size(30.0).strong().color(Color32::WHITE));
    ui.label(RichText::new(reason).size(12.0).color(TEXT));
    if let Some(last) = last {
        let age = (now - last.ts).num_minutes().max(0);
        ui.label(RichText::new(format!("último valor: {} há {age} min", last.mgdl)).size(12.0).color(MUTED));
    }
}

/// Drawn by hand because the default font may lack the arrows.
fn arrow(ui: &mut egui::Ui, trend: Trend, color: Color32) {
    let degrees: f32 = match trend {
        Trend::RisingFast => -90.0,
        Trend::Rising => -45.0,
        Trend::Steady => 0.0,
        Trend::Falling => 45.0,
        Trend::FallingFast => 90.0,
    };
    let (rect, _) = ui.allocate_exact_size(egui::vec2(30.0, 42.0), Sense::hover());
    let direction = egui::Vec2::angled(degrees.to_radians()) * 24.0;
    ui.painter().arrow(rect.center() - direction / 2.0, direction, Stroke::new(3.5, color));
}

fn chart(ui: &mut egui::Ui, readings: &[Reading], view: &View, muted: Color32, now: DateTime<Utc>) {
    // The X axis is hours in local time, so marks fall on full hours.
    let offset = f64::from(Local::now().offset().local_minus_utc());
    let x = |t: DateTime<Utc>| (t.timestamp() as f64 + offset) / 3600.0;
    let (start, end) = (x(now) - HISTORY_HOURS as f64, x(now) + 1.0);
    let values = || readings.iter().map(|r| f64::from(r.mgdl));
    let bottom = values().fold(40.0_f64, |low, v| low.min(v - 5.0)) - 25.0;
    let top = values().fold(230.0_f64, |high, v| high.max(v)) + 20.0;
    let (line_color, status) = match view {
        View::Live(status) => (TEAL, Some(status)),
        View::NoData { .. } => (MUTED, None),
    };

    let label = |plot: &mut PlotUi<'_>, at: [f64; 2], text: String, anchor: Align2| {
        plot.text(
            Text::new("", PlotPoint::new(at[0], at[1]), RichText::new(text).size(10.0))
                .color(muted)
                .anchor(anchor),
        );
    };
    Plot::new("glicose")
        .show_axes(false)
        .show_grid(false)
        .show_background(false)
        .show_crosshair(false)
        .show_x(false)
        .show_y(false)
        .sense(Sense::hover())
        .show(ui, |plot| {
            plot.set_plot_bounds_x(start..=end);
            plot.set_plot_bounds_y(bottom..=top);
            plot.span(
                Span::new("", f64::from(TARGET_LOW)..=f64::from(TARGET_HIGH))
                    .axis(egui_plot::Axis::Y)
                    .fill(TEAL.gamma_multiply(0.12))
                    .border_width(0.0),
            );
            for limit in [TARGET_LOW, TARGET_HIGH] {
                plot.hline(HLine::new("", limit).color(MUTED.gamma_multiply(0.5)).width(1.0));
                label(plot, [start, limit.into()], limit.to_string(), Align2::LEFT_BOTTOM);
            }
            for hour in (start.ceil() as i64..=end as i64).filter(|h| h % 2 == 0) {
                plot.vline(VLine::new("", hour as f64).color(MUTED.gamma_multiply(0.15)).width(1.0));
                // Next to the "now" line the two would overlap.
                if (hour as f64 - x(now)).abs() > 0.5 {
                    label(plot, [hour as f64, bottom], format!("{:02}h", hour.rem_euclid(24)), Align2::CENTER_BOTTOM);
                }
            }
            plot.vline(VLine::new("", x(now)).color(MUTED).width(1.0).style(LineStyle::Dotted { spacing: 4.0 }));

            let history: PlotPoints<'_> = readings.iter().map(|r| [x(r.ts), f64::from(r.mgdl)]).collect();
            plot.line(Line::new("", history).color(line_color).width(2.0));
            if let Some(status) = status {
                let latest = [x(status.latest.ts), f64::from(status.latest.mgdl)];
                if let Some(f) = status.forecast {
                    let projection = vec![latest, [x(f.end), f.mgdl]];
                    plot.line(Line::new("", projection).color(PINK).width(2.0).style(LineStyle::dashed_dense()));
                }
                plot.points(Points::new("", latest).radius(4.0).color(Color32::WHITE));
            }
        });
}

/// Checks end to end that notifications and sound work on this computer.
fn test_alert() {
    std::thread::spawn(|| {
        let mut notifier = notify::Notifier::default();
        notifier.send(&Alert {
            title: "TESTE: alerta de glicose".into(),
            body: "Isto é só um teste. Você deve ouvir três séries de bipes.".into(),
            sound: true,
        });
        // Keeps the notification alive: GNOME removes it when its sender disconnects.
        std::thread::sleep(Duration::from_secs(15));
    });
}

/// GNOME does not move `override_redirect` windows, so dragging is done here with the
/// global pointer position (a window-relative one would jitter while the window moves).
#[cfg(target_os = "linux")]
mod x11_drag {
    use winit::{dpi::PhysicalPosition, window::Window};
    use x11rb::connection::Connection;
    use x11rb::protocol::xproto::ConnectionExt;
    use x11rb::rust_connection::RustConnection;

    /// Without this the program would keep running, and alerting, after logout.
    fn exit_with_session() -> Result<(), x11rb::errors::ConnectError> {
        let (conn, _) = x11rb::connect(None)?;
        std::thread::spawn(move || {
            while conn.wait_for_event().is_ok() {}
            // `process::exit` hangs in the video driver cleanup once X is gone.
            // SAFETY: ends the process at once; there is nothing pending to save.
            unsafe { libc::_exit(0) };
        });
        Ok(())
    }

    pub struct Drag {
        conn: RustConnection,
        root: u32,
        /// Distance from the pointer to the window corner while dragging.
        offset: Option<(i32, i32)>,
    }

    impl Drag {
        pub fn new() -> Result<Self, x11rb::errors::ConnectError> {
            let (conn, screen) = x11rb::connect(None)?;
            let root = conn.setup().roots[screen].root;
            exit_with_session()?;
            Ok(Self { conn, root, offset: None })
        }

        fn pointer(&self) -> Option<(i32, i32)> {
            let reply = self.conn.query_pointer(self.root).ok()?.reply().ok()?;
            Some((reply.root_x.into(), reply.root_y.into()))
        }

        pub fn active(&self) -> bool {
            self.offset.is_some()
        }

        pub fn update(&mut self, window: &Window, held: bool) {
            if !held {
                self.offset = None;
                return;
            }
            let Some((x, y)) = self.pointer() else { return };
            match self.offset {
                Some((dx, dy)) => window.set_outer_position(PhysicalPosition::new(x - dx, y - dy)),
                None => self.offset = window.outer_position().ok().map(|p| (x - p.x, y - p.y)),
            }
        }
    }
}

fn main() -> eframe::Result {
    // GNOME already scales XWayland windows; without this, winit would guess a scale from
    // the monitor's physical size and enlarge the window again.
    #[cfg(target_os = "linux")]
    if std::env::var_os("WINIT_X11_SCALE_FACTOR").is_none() {
        // SAFETY: no other thread has been started yet.
        unsafe { std::env::set_var("WINIT_X11_SCALE_FACTOR", "1") };
    }

    let options = eframe::NativeOptions {
        viewport: egui::ViewportBuilder::default()
            .with_inner_size(SIZE)
            .with_resizable(false)
            .with_decorations(false)
            .with_transparent(true)
            .with_always_on_top()
            .with_taskbar(false)
            .with_active(false)
            // X11 only: stays above fullscreen windows and on every workspace.
            .with_override_redirect(true),
        renderer: eframe::Renderer::Glow,
        ..Default::default()
    };
    eframe::run_native("glucose-overlay", options, Box::new(|cc| Ok(Box::new(Overlay::new(cc)?))))
}
