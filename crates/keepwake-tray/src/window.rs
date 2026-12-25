//! The settings window. It runs as its own process, which the tray starts and feeds through stdin.

use std::io::{self, BufRead, Write};
use std::process::{self, Stdio};
use std::sync::mpsc::{self, Receiver, Sender};
use std::thread;
use std::time::Instant;

use eframe::egui::accesskit::{Live, Role};
use eframe::egui::{self, Color32, Key, RichText, Stroke, TextStyle, Theme};
use keepwake::settings::{LID_MIN_BATTERY_MAX, LID_MIN_BATTERY_MIN};

use crate::app::{App, Done, NO_WINDOW};
use crate::icon;
use crate::launch;
use crate::model::{DESKTOP_LOST, DISPLAY_LABEL, LID_LABEL, LID_LEFT, RESTORE_LABEL, View};
use crate::sync::SYNC;

/// The argument that makes `keepwake-tray` show the window.
pub const ARG: &str = "--settings";
/// The argument before a message that the window shows as the reason for no tray.
pub const PROBLEM_ARG: &str = "--problem";
const TITLE: &str = "keepwake settings";
/// The name of `assets/linux/keepwake.desktop`, so that a Linux desktop finds the icon.
const APP_ID: &str = "keepwake";
const SIZE: [f32; 2] = [400.0, 520.0];
const MIN_SIZE: [f32; 2] = [340.0, 320.0];
const BODY_POINTS: f32 = 14.0;
const HEADING_POINTS: f32 = 16.0;
const STATUS_POINTS: f32 = 20.0;
const CONTROL_HEIGHT: f32 = 28.0;
const FIELD_WIDTH: f32 = 150.0;
const FOCUS_WIDTH: f32 = 2.0;
const GAP: f32 = 8.0;
const SECTION_GAP: f32 = 16.0;
const MARGIN: i8 = 16;
const LOGO_POINTS: f32 = 32.0;
/// The logo ends above the status line, which can be as wide as the window.
const LOGO_TOP: f32 = 10.0;
/// The window's colours, from the ui-design skill's `palette.py`: Prussian blue (hue 252) on a
/// greenish grey (hue 155). A test checks every pair against WCAG 2.2.
struct Palette {
    page: Color32,
    ink: Color32,
    muted: Color32,
    /// Control borders and the slider rail.
    edge: Color32,
    /// The separator, which carries no meaning.
    line: Color32,
    fill: Color32,
    hover: Color32,
    press: Color32,
    accent: Color32,
    /// The focus ring.
    ring: Color32,
    select: Color32,
    danger: Color32,
    caution: Color32,
}

const LIGHT: Palette = Palette {
    page: Color32::from_rgb(0xfa, 0xfc, 0xfa),
    ink: Color32::from_rgb(0x23, 0x28, 0x25),
    muted: Color32::from_rgb(0x5f, 0x65, 0x61),
    edge: Color32::from_rgb(0x7b, 0x82, 0x7d),
    line: Color32::from_rgb(0xcf, 0xd4, 0xd1),
    fill: Color32::from_rgb(0xeb, 0xef, 0xec),
    hover: Color32::from_rgb(0xe3, 0xe7, 0xe4),
    press: Color32::from_rgb(0xda, 0xdf, 0xdb),
    accent: Color32::from_rgb(0x23, 0x54, 0x88),
    ring: Color32::from_rgb(0x23, 0x54, 0x88),
    select: Color32::from_rgb(0xcb, 0xe0, 0xf8),
    danger: Color32::from_rgb(0xac, 0x30, 0x29),
    caution: Color32::from_rgb(0x91, 0x54, 0x00),
};

const DARK: Palette = Palette {
    page: Color32::from_rgb(0x0d, 0x0f, 0x0d),
    ink: Color32::from_rgb(0xe9, 0xec, 0xea),
    muted: Color32::from_rgb(0xb0, 0xb6, 0xb1),
    edge: Color32::from_rgb(0x6f, 0x77, 0x71),
    line: Color32::from_rgb(0x32, 0x37, 0x34),
    fill: Color32::from_rgb(0x1b, 0x1e, 0x1c),
    hover: Color32::from_rgb(0x22, 0x26, 0x23),
    press: Color32::from_rgb(0x29, 0x2d, 0x2a),
    accent: Color32::from_rgb(0x35, 0x66, 0x9a),
    ring: Color32::from_rgb(0x8f, 0xb8, 0xe6),
    select: Color32::from_rgb(0x21, 0x37, 0x50),
    danger: Color32::from_rgb(0xff, 0x90, 0x83),
    caution: Color32::from_rgb(0xed, 0xb2, 0x51),
};

/// One line from the tray to the window.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Command {
    Focus,
    /// Why an action from the menu failed.
    Error(String),
}

impl Command {
    const FOCUS: &str = "focus";
    const ERROR: &str = "error ";

    pub fn line(&self) -> String {
        match self {
            Self::Focus => format!("{}\n", Self::FOCUS),
            Self::Error(message) => format!("{}{}\n", Self::ERROR, message.replace('\n', " ")),
        }
    }

    fn parse(line: &str) -> Option<Self> {
        match line.strip_prefix(Self::ERROR) {
            Some(message) => Some(Self::Error(message.into())),
            None => (line == Self::FOCUS).then_some(Self::Focus),
        }
    }
}

const SESSION_HEADING: &str = "Session";
const SETTINGS_HEADING: &str = "Settings";
const LOCKED: &str = "Stop the session to change these.";

type JobResult = Result<(), String>;

/// Why a window runs that no tray started.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Notice {
    Info(&'static str),
    Problem(String),
}

/// One line from the window to the tray.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Report {
    /// The state may differ now.
    Changed,
    /// The person closed the window while a job runs. The process stays until the job ends.
    Closed,
    /// That job failed.
    Failed(String),
    /// The window has drawn this error, so the person can have read it.
    Seen(String),
}

impl Report {
    const CHANGED: &str = "changed";
    const CLOSED: &str = "closed";
    const FAILED: &str = "failed ";
    const SEEN: &str = "seen ";

    pub fn line(&self) -> String {
        match self {
            Self::Changed => format!("{}\n", Self::CHANGED),
            Self::Closed => format!("{}\n", Self::CLOSED),
            Self::Failed(message) => format!("{}{}\n", Self::FAILED, message.replace('\n', " ")),
            Self::Seen(message) => format!("{}{}\n", Self::SEEN, message.replace('\n', " ")),
        }
    }

    pub fn parse(line: &str) -> Option<Self> {
        if let Some(message) = line.strip_prefix(Self::SEEN) {
            return Some(Self::Seen(message.into()));
        }
        match line.strip_prefix(Self::FAILED) {
            Some(message) => Some(Self::Failed(message.into())),
            None if line == Self::CHANGED => Some(Self::Changed),
            None => (line == Self::CLOSED).then_some(Self::Closed),
        }
    }
}

struct Window {
    app: App,
    logo: egui::TextureHandle,
    duration: String,
    /// The battery limit while the person drags the slider, before it is saved.
    dragged: Option<u8>,
    commands: Receiver<Command>,
    /// Why this window opened, when a second tray start opened it.
    notice: Option<Notice>,
    results: (Sender<JobResult>, Receiver<JobResult>),
    /// The person closed the window while a job ran.
    hidden: bool,
    /// The last error that the tray heard this window has drawn.
    told_seen: Option<String>,
    /// What the tray has to hear.
    reports: Vec<Report>,
    refreshed: Instant,
    focused: bool,
    /// The duration field, or Stop while a session runs, takes the focus at the next chance.
    wants_focus: bool,
}

/// Opens a window for a tray that did not start.
pub fn show(notice: Notice) -> Result<(), String> {
    match notice {
        // The tray may have had an event loop, and a process can have only one.
        Notice::Problem(message) => process::Command::new(launch::programs()?.tray()?)
            .args([PROBLEM_ARG, &message])
            .stdin(Stdio::null())
            .stdout(Stdio::null())
            .stderr(Stdio::null())
            .spawn()
            .map(drop)
            .map_err(|_| NO_WINDOW.to_string()),
        Notice::Info(_) => run(Some(notice)),
    }
}

/// An empty icon makes eframe leave the icon alone, because `icon_windows` sets a sharper one.
fn app_icon() -> egui::IconData {
    if cfg!(windows) {
        egui::IconData::default()
    } else {
        icon::window()
    }
}

pub fn run(notice: Option<Notice>) -> Result<(), String> {
    let options = eframe::NativeOptions {
        viewport: egui::ViewportBuilder::default()
            .with_title(TITLE)
            .with_app_id(APP_ID)
            .with_icon(app_icon())
            .with_inner_size(SIZE)
            .with_min_inner_size(MIN_SIZE),
        // No Dock icon, the same as the tray.
        #[cfg(target_os = "macos")]
        event_loop_builder: Some(Box::new(|builder| {
            use winit::platform::macos::{ActivationPolicy, EventLoopBuilderExtMacOS};
            builder.with_activation_policy(ActivationPolicy::Accessory);
        })),
        ..Default::default()
    };
    eframe::run_native(
        TITLE,
        options,
        Box::new(move |creation| {
            #[cfg(windows)]
            crate::icon_windows::set_window_icon(creation);
            // A second start has no tray on its pipes, and its closed stdin must not end it.
            let commands = match notice {
                Some(_) => mpsc::channel().1,
                None => listen(creation.egui_ctx.clone()),
            };
            let window = Window::new(&creation.egui_ctx, commands, notice, App::new());
            Ok(Box::new(window))
        }),
    )
    .map_err(|_| NO_WINDOW.to_string())
}

/// Passes the tray's lines to the window. The window closes when the tray's end of the pipe closes.
fn listen(context: egui::Context) -> Receiver<Command> {
    let (sender, receiver) = mpsc::channel();
    thread::spawn(move || {
        for line in io::stdin().lock().lines().map_while(Result::ok) {
            if let Some(command) = Command::parse(&line) {
                let _ = sender.send(command);
                context.request_repaint();
            }
        }
        process::exit(0);
    });
    receiver
}

fn style(context: &egui::Context) {
    context.all_styles_mut(|style| {
        for (text, font) in &mut style.text_styles {
            font.size = match text {
                TextStyle::Heading => HEADING_POINTS,
                _ => BODY_POINTS,
            };
        }
        style.spacing.interact_size.y = CONTROL_HEIGHT;
        style.spacing.item_spacing = egui::vec2(GAP, GAP);
    });
    for (theme, colours) in [(Theme::Light, &LIGHT), (Theme::Dark, &DARK)] {
        context.style_mut_of(theme, |style| paint(&mut style.visuals, colours));
    }
}

fn paint(visuals: &mut egui::Visuals, colours: &Palette) {
    visuals.panel_fill = colours.page;
    visuals.extreme_bg_color = colours.page;
    visuals.selection.bg_fill = colours.select;
    visuals.selection.stroke = Stroke::new(FOCUS_WIDTH, colours.ring);
    let widgets = &mut visuals.widgets;
    widgets.noninteractive.fg_stroke.color = colours.ink;
    widgets.noninteractive.bg_stroke = Stroke::new(1.0, colours.line);
    for (widget, fill) in [
        (&mut widgets.inactive, colours.fill),
        (&mut widgets.hovered, colours.hover),
        (&mut widgets.active, colours.press),
    ] {
        widget.bg_fill = fill;
        widget.weak_bg_fill = fill;
        widget.fg_stroke.color = colours.ink;
        widget.bg_stroke = Stroke::new(1.0, colours.edge);
    }
    // egui draws a focused control as an active one.
    widgets.active.bg_stroke = Stroke::new(FOCUS_WIDTH, colours.ring);
}

fn colours(ui: &egui::Ui) -> &'static Palette {
    match ui.theme() {
        Theme::Dark => &DARK,
        Theme::Light => &LIGHT,
    }
}

/// An error, with an icon and a word so that colour is not the only sign. A screen reader reads it
/// when it appears.
fn problem(ui: &mut egui::Ui, text: &str) {
    let colour = colours(ui).danger;
    let label = signed(ui, Sign::Circle, colour, &format!("Error: {text}"));
    ui.ctx()
        .accesskit_node_builder(label.id, |node| node.set_live(Live::Assertive));
}

fn warning(ui: &mut egui::Ui, text: &str) {
    let colour = colours(ui).caution;
    signed(ui, Sign::Triangle, colour, &format!("Warning: {text}"));
}

#[derive(Clone, Copy)]
enum Sign {
    Circle,
    Triangle,
}

/// A line of text after a drawn exclamation sign, because egui's fonts have no such symbol.
fn signed(ui: &mut egui::Ui, sign: Sign, colour: Color32, text: &str) -> egui::Response {
    ui.horizontal_top(|ui| {
        let (rect, _) =
            ui.allocate_exact_size(egui::Vec2::splat(BODY_POINTS), egui::Sense::hover());
        let (painter, stroke) = (ui.painter(), Stroke::new(1.5, colour));
        let centre = rect.center();
        // How far down the mark sits: a triangle has its room near the base.
        let drop = match sign {
            Sign::Circle => {
                painter.circle_stroke(centre, rect.width() / 2.0, stroke);
                0.0
            }
            Sign::Triangle => {
                let points = vec![rect.center_top(), rect.right_bottom(), rect.left_bottom()];
                painter.add(egui::Shape::closed_line(points, stroke));
                1.5
            }
        };
        let at = |y: f32| centre + egui::vec2(0.0, y + drop);
        painter.line_segment([at(-3.0), at(0.5)], stroke);
        painter.circle_filled(at(3.0), 1.0, colour);
        ui.add(egui::Label::new(RichText::new(text).color(colour)).wrap())
    })
    .inner
}

fn heading(ui: &mut egui::Ui, text: &str) {
    let label = ui.label(RichText::new(text).heading().strong());
    ui.ctx().accesskit_node_builder(label.id, |node| {
        node.set_role(Role::Heading);
        node.set_label(text);
    });
}

fn hint(ui: &mut egui::Ui, text: &str) {
    ui.label(RichText::new(text).color(colours(ui).muted));
}

/// The one primary button has a neutral ink fill, the other one the plain style.
fn button(ui: &mut egui::Ui, label: &str, enabled: bool, primary: bool) -> egui::Response {
    let button = if primary {
        let colours = colours(ui);
        egui::Button::new(RichText::new(label).color(colours.page)).fill(colours.ink)
    } else {
        egui::Button::new(label)
    };
    ui.add_enabled(enabled, button)
}

impl Window {
    fn new(
        context: &egui::Context,
        commands: Receiver<Command>,
        notice: Option<Notice>,
        mut app: App,
    ) -> Self {
        if let Some(Notice::Problem(message)) = &notice {
            app.error = Some(message.clone());
        }
        style(context);
        context.send_viewport_cmd(egui::ViewportCommand::Focus);
        let logo = icon::corner();
        let size = [logo.width as usize, logo.height as usize];
        let logo = egui::ColorImage::from_rgba_unmultiplied(size, &logo.rgba);
        Self {
            app,
            logo: context.load_texture("logo", logo, egui::TextureOptions::LINEAR),
            duration: String::new(),
            dragged: None,
            commands,
            notice,
            results: mpsc::channel(),
            hidden: false,
            told_seen: None,
            reports: Vec::new(),
            refreshed: Instant::now(),
            focused: true,
            wants_focus: true,
        }
    }

    /// Writes fail only without a tray, and then there is nobody to tell.
    fn tell_tray(&mut self) {
        // A window that no tray started would print these on the terminal.
        if self.notice.is_some() {
            self.reports.clear();
        }
        for report in self.reports.drain(..) {
            let _ = io::stdout().write_all(report.line().as_bytes());
        }
    }

    fn done(&self, context: &egui::Context) -> Done {
        let (sender, context) = (self.results.0.clone(), context.clone());
        Box::new(move |result| {
            let _ = sender.send(result);
            context.request_repaint();
        })
    }

    /// Takes in what happened outside the window since the last frame.
    fn update(&mut self, context: &egui::Context) {
        while let Ok(command) = self.commands.try_recv() {
            if let Command::Error(message) = command {
                self.app.refresh();
                self.app.fail(Some(message));
            }
            // The system ignores a focus request for a minimized window.
            context.send_viewport_cmd(egui::ViewportCommand::Minimized(false));
            context.send_viewport_cmd(egui::ViewportCommand::Focus);
        }
        while let Ok(result) = self.results.1.try_recv() {
            let failure = result.as_ref().err().cloned();
            self.app.finish(result);
            // Before the failure: `Changed` makes the tray drop its older error.
            self.reports.push(Report::Changed);
            if !self.hidden {
                continue;
            }
            if failure.is_some() && self.notice.is_some() {
                // No tray to tell, so the window comes back with the error.
                self.hidden = false;
                context.send_viewport_cmd(egui::ViewportCommand::Visible(true));
                context.send_viewport_cmd(egui::ViewportCommand::Minimized(false));
                context.send_viewport_cmd(egui::ViewportCommand::Focus);
            } else {
                // Nobody sees the window, so the tray gets the error.
                self.reports.extend(failure.map(Report::Failed));
                context.send_viewport_cmd(egui::ViewportCommand::Close);
            }
        }
        // The job runs on a thread of this process, so until it ends the window only hides.
        if context.input(|i| i.viewport().close_requested()) && self.app.busy.is_some() {
            for command in hide_commands(cfg!(target_os = "linux")) {
                context.send_viewport_cmd(command);
            }
            self.hidden = true;
            self.reports.push(Report::Closed);
        }
        let focused = context.input(|i| i.focused);
        // A refresh replaces no message and no text that the person types.
        if (focused && !self.focused) || self.refreshed.elapsed() >= SYNC {
            self.app.refresh();
            self.refreshed = Instant::now();
        }
        self.focused = focused;
        context.request_repaint_after(SYNC);
    }

    fn session(&mut self, ui: &mut egui::Ui, view: &View) {
        heading(ui, SESSION_HEADING);
        ui.label(RichText::new(&view.status).size(STATUS_POINTS).strong());
        if let Some(ends) = &view.ends {
            ui.label(ends);
        }
        if view.desktop_lost {
            warning(ui, DESKTOP_LOST);
        }
        if let Some(text) = &view.early_end {
            warning(ui, text);
        }
        if let Some(Notice::Info(notice)) = self.notice {
            ui.label(notice);
        }
        if let Err(message) = &self.app.settings {
            problem(ui, message);
        }
        // A failed save has the same message as the settings file, and it shows once.
        if let Some(message) = &self.app.error
            && self.app.settings.as_ref().err() != Some(message)
        {
            problem(ui, message);
        }
        if !self.hidden && self.app.error.is_some() && self.app.error != self.told_seen {
            self.told_seen.clone_from(&self.app.error);
            self.reports
                .extend(self.app.error.clone().map(Report::Seen));
        }
        if view.lid_left {
            warning(ui, LID_LEFT);
            if button(ui, RESTORE_LABEL, view.can_restore, false).clicked() {
                let done = self.done(ui.ctx());
                self.app.restore(done);
            }
        }
        ui.add_space(GAP);

        // The example is in the label, because placeholder text is too faint to read.
        let label = ui.label("Duration, such as 30m or 1h30m");
        ui.horizontal(|ui| {
            let field = ui
                .add_enabled(
                    view.can_start,
                    egui::TextEdit::singleline(&mut self.duration)
                        .min_size(egui::vec2(0.0, CONTROL_HEIGHT))
                        .align(egui::Align2::LEFT_CENTER)
                        .desired_width(FIELD_WIDTH),
                )
                .labelled_by(label.id);
            if field.changed() {
                self.app.field_error = None;
            }
            if let Some(message) = &self.app.field_error {
                ui.ctx().accesskit_node_builder(field.id, |node| {
                    node.set_description(message.as_str())
                });
            }
            let entered = field.lost_focus() && ui.input(|i| i.key_pressed(Key::Enter));
            let start = button(ui, "Start", view.can_start, !view.running);
            if start.clicked() || entered {
                let done = self.done(ui.ctx());
                self.app.start(&self.duration, done);
                // Back to the field that needs a change.
                self.wants_focus = self.app.field_error.is_some();
                ui.ctx().request_repaint();
            }
            let stop = button(ui, "Stop", view.can_stop, view.running);
            if stop.clicked() {
                let done = self.done(ui.ctx());
                self.app.stop(done);
            }
            if self.wants_focus && !start.clicked() && !entered {
                let target = if view.can_start { &field } else { &stop };
                if view.can_start || view.can_stop {
                    target.request_focus();
                    self.wants_focus = false;
                }
            }
        });
        if let Some(message) = &self.app.field_error {
            problem(ui, message);
        }
    }

    fn settings(&mut self, ui: &mut egui::Ui, view: &View) {
        heading(ui, SETTINGS_HEADING);
        let (mut display, mut lid) = (view.display, view.lid);
        ui.add_enabled_ui(view.can_switch, |ui| {
            if ui.checkbox(&mut display, DISPLAY_LABEL).changed() {
                self.app.change(|s| s.display = display);
                self.reports.push(Report::Changed);
            }
            if ui.checkbox(&mut lid, LID_LABEL).changed() {
                self.app.change(|s| s.lid = lid);
                self.reports.push(Report::Changed);
            }
        });
        if view.running {
            hint(ui, LOCKED);
        }
        ui.add_space(GAP);

        let Ok(saved) = self.app.settings.as_ref().map(|s| s.lid_min_battery) else {
            return;
        };
        let mut limit = self.dragged.unwrap_or(saved);
        let label = ui.label("Lid battery limit");
        let slider = ui
            .scope(|ui| {
                let colours = colours(ui);
                let visuals = ui.visuals_mut();
                // The rail takes this fill, and egui's own is too faint to see.
                visuals.widgets.inactive.bg_fill = colours.edge;
                visuals.selection.bg_fill = colours.accent;
                ui.add(
                    egui::Slider::new(&mut limit, LID_MIN_BATTERY_MIN..=LID_MIN_BATTERY_MAX)
                        .suffix("%")
                        .trailing_fill(true),
                )
                .labelled_by(label.id)
            })
            .inner;
        hint(ui, "On battery, a lid-closed session stops at this charge.");
        if slider.dragged() {
            self.dragged = Some(limit);
        } else {
            self.dragged = None;
            if limit != saved {
                self.app.save(|s| s.lid_min_battery = limit);
                self.reports.push(Report::Changed);
            }
        }
    }
}

/// What takes the window off the screen while its job still runs.
fn hide_commands(linux: bool) -> Vec<egui::ViewportCommand> {
    let mut commands = vec![
        egui::ViewportCommand::CancelClose,
        egui::ViewportCommand::Visible(false),
    ];
    // Wayland cannot hide a window, so on Linux it also minimizes.
    if linux {
        commands.push(egui::ViewportCommand::Minimized(true));
    }
    commands
}

impl eframe::App for Window {
    /// eframe calls this also while the window is minimized or covered, when it does not call `ui`.
    fn logic(&mut self, context: &egui::Context, _: &mut eframe::Frame) {
        self.update(context);
        self.tell_tray();
    }

    fn ui(&mut self, ui: &mut egui::Ui, _: &mut eframe::Frame) {
        self.draw(ui);
        self.tell_tray();
    }
}

impl Window {
    /// In the top right corner. It takes no space, so no control moves.
    fn draw_logo(&self, ui: &egui::Ui) {
        let corner = ui.max_rect().right_top() + egui::vec2(0.0, LOGO_TOP - f32::from(MARGIN));
        let place = egui::Align2::RIGHT_TOP.anchor_size(corner, egui::Vec2::splat(LOGO_POINTS));
        let whole = egui::Rect::from_min_max(egui::pos2(0.0, 0.0), egui::pos2(1.0, 1.0));
        ui.ctx()
            .layer_painter(ui.layer_id())
            .image(self.logo.id(), place, whole, Color32::WHITE);
    }

    fn draw(&mut self, ui: &mut egui::Ui) {
        let close = ui.input(|i| {
            i.key_pressed(Key::Escape) || (i.modifiers.command && i.key_pressed(Key::W))
        });
        if close {
            ui.ctx().send_viewport_cmd(egui::ViewportCommand::Close);
        }
        let view = self.app.view();
        let frame = egui::Frame::central_panel(ui.style()).inner_margin(MARGIN);
        egui::CentralPanel::default().frame(frame).show(ui, |ui| {
            egui::ScrollArea::vertical().show(ui, |ui| {
                self.draw_logo(ui);
                self.session(ui, &view);
                ui.add_space(SECTION_GAP);
                ui.separator();
                ui.add_space(GAP);
                self.settings(ui, &view);
            });
        });
    }
}

#[cfg(test)]
pub mod tests {
    #[cfg(unix)]
    use egui::accesskit::{Action, ActionRequest, Live, Node, NodeId, Role, TreeId, TreeUpdate};
    #[cfg(unix)]
    use keepwake::settings::Settings;
    #[cfg(unix)]
    use std::time::Duration;

    use super::*;
    #[cfg(unix)]
    use crate::app::fake::{faked, quiet_app};
    #[cfg(unix)]
    use crate::app::tests::running_session;
    #[cfg(unix)]
    use crate::model::{Job, STATUS_UNKNOWN};
    #[cfg(unix)]
    use crate::sync::fake::FakeCore;
    #[cfg(unix)]
    use crate::test_home::in_temp_home;

    /// The window without a screen: frames go in, and the accessibility tree comes out.
    #[cfg(unix)]
    struct Screen {
        context: egui::Context,
        window: Window,
        commands: mpsc::Sender<Command>,
        tree: Option<TreeUpdate>,
        sent: Vec<egui::ViewportCommand>,
        /// How long the window sleeps until it draws again by itself.
        next_frame: Duration,
    }

    #[cfg(unix)]
    fn has_text(node: &Node, part: &str) -> bool {
        // The text runs inside a label repeat its text.
        node.role() != Role::TextRun
            && [node.label(), node.value()]
                .into_iter()
                .flatten()
                .any(|text| text.contains(part))
    }

    #[cfg(unix)]
    impl Screen {
        fn open() -> Self {
            Self::with(quiet_app())
        }

        fn with(app: App) -> Self {
            let context = egui::Context::default();
            context.enable_accesskit();
            let (commands, receiver) = mpsc::channel();
            let window = Window::new(&context, receiver, None, app);
            let mut screen = Self {
                context,
                window,
                commands,
                tree: None,
                sent: Vec::new(),
                next_frame: Duration::MAX,
            };
            screen.frames(Vec::new());
            screen
        }

        /// One frame with the events, then two more so that the window can react.
        fn frames(&mut self, events: Vec<egui::Event>) {
            self.run(events, false);
        }

        /// The frame that comes when the next read is due.
        fn sync(&mut self) {
            self.window.refreshed = Instant::now() - SYNC;
            self.frames(Vec::new());
        }

        fn centre_of(&self, role: Role) -> egui::Pos2 {
            let bounds = self.find(|node| node.role() == role).1.bounds();
            let bounds = bounds.expect("a node with a place");
            let centre = |a: f64, b: f64| ((a + b) / 2.0) as f32;
            egui::pos2(centre(bounds.x0, bounds.x1), centre(bounds.y0, bounds.y1))
        }

        fn press(&mut self, at: egui::Pos2, pressed: bool) {
            let button = egui::PointerButton::Primary;
            self.frames(vec![
                egui::Event::PointerMoved(at),
                egui::Event::PointerButton {
                    pos: at,
                    button,
                    pressed,
                    modifiers: egui::Modifiers::NONE,
                },
            ]);
        }

        fn ask_to_close(&mut self) {
            self.run(Vec::new(), true);
        }

        fn run(&mut self, events: Vec<egui::Event>, close: bool) {
            self.sent.clear();
            for (events, close) in [(events, close), (Vec::new(), false), (Vec::new(), false)] {
                let mut input = egui::RawInput {
                    screen_rect: Some(egui::Rect::from_min_size(egui::Pos2::ZERO, SIZE.into())),
                    focused: true,
                    events,
                    ..Default::default()
                };
                if close {
                    let root = input.viewports.entry(egui::ViewportId::ROOT).or_default();
                    root.events.push(egui::ViewportEvent::Close);
                }
                let window = &mut self.window;
                let mut output = self.context.run_ui(input, |ui| {
                    window.update(ui.ctx());
                    window.draw(ui);
                });
                // Nothing paints here, so the textures are dropped on purpose.
                output.textures_delta.clear();
                if let Some(tree) = output.platform_output.accesskit_update {
                    self.tree = Some(tree);
                }
                for viewport in output.viewport_output.into_values() {
                    self.next_frame = viewport.repaint_delay;
                    self.sent.extend(viewport.commands);
                }
            }
        }

        fn find(&self, matches: impl Fn(&Node) -> bool) -> (NodeId, Node) {
            let tree = self.tree.as_ref().expect("an accessibility tree");
            let found = tree.nodes.iter().find(|(_, node)| matches(node));
            found.cloned().expect("a node in the window")
        }

        fn text(&self, part: &str) -> (NodeId, Node) {
            self.find(|node| has_text(node, part))
        }

        fn shows(&self, part: &str) -> bool {
            let tree = self.tree.as_ref().expect("an accessibility tree");
            tree.nodes.iter().any(|(_, node)| has_text(node, part))
        }

        fn focused(&self) -> Node {
            let focus = self.tree.as_ref().expect("an accessibility tree").focus;
            let tree = self.tree.as_ref().unwrap();
            let found = tree.nodes.iter().find(|(id, _)| *id == focus);
            found.expect("the focused node").1.clone()
        }

        fn click(&mut self, label: &str) {
            let (target_node, _) = self.find(|node| node.label() == Some(label));
            let request = ActionRequest {
                action: Action::Click,
                target_tree: TreeId::ROOT,
                target_node,
                data: None,
            };
            self.frames(vec![egui::Event::AccessKitActionRequest(request)]);
        }
    }

    #[cfg(unix)]
    #[test]
    fn the_duration_field_has_focus_when_the_window_opens() {
        if in_temp_home() {
            return;
        }
        assert_eq!(Screen::open().focused().role(), Role::TextInput);
    }

    #[cfg(unix)]
    #[test]
    fn a_field_error_is_announced_describes_the_field_and_takes_focus() {
        if in_temp_home() {
            return;
        }
        let mut screen = Screen::open();
        screen.window.duration = "30".into();
        screen.click("Start");
        let message = screen
            .window
            .app
            .field_error
            .clone()
            .expect("a field error");

        assert_eq!(screen.text(&message).1.live(), Some(Live::Assertive));
        let field = screen.focused();
        assert_eq!(field.role(), Role::TextInput);
        assert_eq!(field.description(), Some(message.as_str()));
    }

    #[cfg(unix)]
    #[test]
    fn an_error_from_the_tray_is_announced() {
        if in_temp_home() {
            return;
        }
        let mut screen = Screen::open();
        screen
            .commands
            .send(Command::Error("It failed.".into()))
            .unwrap();
        screen.frames(Vec::new());
        assert_eq!(screen.text("It failed.").1.live(), Some(Live::Assertive));
    }

    #[cfg(unix)]
    #[test]
    fn an_error_of_a_job_that_ended_the_session_stays_in_the_window() {
        if in_temp_home() {
            return;
        }
        let core = FakeCore::new();
        core.set(|reading| reading.session = running_session());
        let mut screen = Screen::with(faked(&core));
        // Stop from the menu ended the session, and failed after that.
        core.set(|reading| reading.session = Ok(None));
        let failed = Command::Error("The lid setting is not back.".into());
        screen.commands.send(failed).unwrap();
        screen.sync();
        screen.sync();
        screen.text("The lid setting is not back.");
        screen.text("Not keeping awake");
    }

    #[cfg(unix)]
    #[test]
    fn a_command_restores_a_minimized_window_before_it_asks_for_focus() {
        if in_temp_home() {
            return;
        }
        let mut screen = Screen::open();
        screen.commands.send(Command::Focus).unwrap();
        screen.frames(Vec::new());
        let at = |wanted: egui::ViewportCommand| screen.sent.iter().position(|c| *c == wanted);
        let restore = at(egui::ViewportCommand::Minimized(false)).expect("restore");
        assert!(restore < at(egui::ViewportCommand::Focus).expect("focus"));
    }

    #[cfg(unix)]
    #[test]
    fn each_checkbox_saves_its_own_setting() {
        if in_temp_home() {
            return;
        }
        let mut screen = Screen::open();
        screen.click(DISPLAY_LABEL);
        let saved = Settings::load().unwrap();
        assert_eq!((saved.display, saved.lid), (true, false));
        screen.click(LID_LABEL);
        screen.click(DISPLAY_LABEL);
        let saved = Settings::load().unwrap();
        assert_eq!((saved.display, saved.lid), (false, true));
    }

    #[cfg(unix)]
    #[test]
    fn two_headings_and_a_line_that_explains_locked_switches() {
        if in_temp_home() {
            return;
        }
        let core = FakeCore::new();
        let mut screen = Screen::with(faked(&core));
        for name in [SESSION_HEADING, SETTINGS_HEADING] {
            assert_eq!(screen.text(name).1.role(), Role::Heading);
        }
        core.set(|reading| reading.session = running_session());
        screen.sync();
        screen.text(LOCKED);
        screen.text("Ends ");
    }

    #[cfg(unix)]
    #[test]
    fn every_character_in_the_window_has_a_glyph() {
        if in_temp_home() {
            return;
        }
        let core = FakeCore::new();
        core.set(|reading| reading.lid_left = true);
        let mut screen = Screen::with(faked(&core));
        screen
            .commands
            .send(Command::Error("It failed.".into()))
            .unwrap();
        screen.frames(Vec::new());
        let font = egui::FontId::proportional(BODY_POINTS);
        let tree = screen.tree.as_ref().unwrap();
        let missing: String = tree
            .nodes
            .iter()
            .flat_map(|(_, node)| [node.label(), node.value()])
            .flatten()
            .flat_map(str::chars)
            .filter(|c| !c.is_whitespace())
            .filter(|&c| !screen.context.fonts_mut(|fonts| fonts.has_glyph(&font, c)))
            .collect();
        assert_eq!(missing, "", "the window would draw these as empty boxes");
    }

    #[cfg(unix)]
    #[test]
    fn a_close_during_a_job_hides_the_window_until_the_job_ends() {
        if in_temp_home() {
            return;
        }
        let mut screen = Screen::open();
        // A job that this test ends by hand.
        let done = screen.window.done(&screen.context);
        screen.window.app.busy = Some(Job::Start);
        screen.ask_to_close();
        assert!(screen.sent.contains(&egui::ViewportCommand::CancelClose));
        assert!(screen.sent.contains(&egui::ViewportCommand::Visible(false)));
        assert_eq!(screen.window.reports, [Report::Closed]);

        done(Err("The start failed.".into()));
        screen.frames(Vec::new());
        assert!(screen.sent.contains(&egui::ViewportCommand::Close));
        let failed = Report::Failed("The start failed.".into());
        // The tray drops its old error on `Changed`, so the failure has to follow it.
        assert_eq!(
            screen.window.reports,
            [Report::Closed, Report::Changed, failed]
        );
    }

    #[cfg(unix)]
    #[test]
    fn a_window_without_a_tray_comes_back_when_its_job_fails() {
        if in_temp_home() {
            return;
        }
        let mut screen = Screen::open();
        screen.window.notice = Some(Notice::Info("keepwake already runs."));
        let done = screen.window.done(&screen.context);
        screen.window.app.busy = Some(Job::Start);
        screen.ask_to_close();
        done(Err("The start failed.".into()));
        screen.frames(Vec::new());
        assert!(!screen.sent.contains(&egui::ViewportCommand::Close));
        screen.text("The start failed.");
    }

    #[test]
    fn hiding_also_minimizes_where_a_window_cannot_be_hidden() {
        let minimize = egui::ViewportCommand::Minimized(true);
        assert!(hide_commands(true).contains(&minimize));
        assert!(!hide_commands(false).contains(&minimize));
    }

    #[cfg(unix)]
    #[test]
    fn an_error_that_the_window_drew_is_reported_as_seen() {
        if in_temp_home() {
            return;
        }
        let mut screen = Screen::open();
        screen
            .commands
            .send(Command::Error("It failed.".into()))
            .unwrap();
        screen.frames(Vec::new());
        screen.frames(Vec::new());
        assert_eq!(screen.window.reports, [Report::Seen("It failed.".into())]);
    }

    #[cfg(unix)]
    #[test]
    fn a_problem_window_runs_in_a_process_of_its_own() {
        // In this process it would need the main thread and the only event loop. The new process is this
        // test program, which ends at once because it does not know the argument.
        assert_eq!(show(Notice::Problem("no tray".into())), Ok(()));
    }

    #[cfg(unix)]
    #[test]
    fn a_problem_notice_is_the_announced_error_of_the_window() {
        if in_temp_home() {
            return;
        }
        let context = egui::Context::default();
        let problem = Notice::Problem("keepwake cannot start.".into());
        let window = Window::new(&context, mpsc::channel().1, Some(problem), quiet_app());
        assert_eq!(window.app.error.as_deref(), Some("keepwake cannot start."));
    }

    #[cfg(unix)]
    #[test]
    fn a_close_without_a_job_goes_ahead() {
        if in_temp_home() {
            return;
        }
        let mut screen = Screen::open();
        screen.ask_to_close();
        assert!(!screen.sent.contains(&egui::ViewportCommand::CancelClose));
    }

    #[cfg(unix)]
    fn save_limit(limit: u8) {
        Settings {
            lid_min_battery: limit,
            ..Settings::default()
        }
        .save()
        .unwrap();
    }

    #[cfg(unix)]
    fn saved_limit() -> u8 {
        Settings::load().unwrap().lid_min_battery
    }

    #[cfg(unix)]
    #[test]
    fn an_open_window_shows_what_others_changed() {
        if in_temp_home() {
            return;
        }
        let core = FakeCore::new();
        let mut screen = Screen::with(faked(&core));
        screen.text("Not keeping awake");

        core.set(|reading| reading.lid_left = true);
        save_limit(33);
        screen.sync();
        screen.text(LID_LEFT);
        screen.text("33");

        core.set(|reading| {
            reading.session = running_session();
            reading.desktop_lost = true;
        });
        screen.sync();
        screen.text("Ends ");
        screen.text(LOCKED);
        screen.text(DESKTOP_LOST);
    }

    #[cfg(unix)]
    #[test]
    fn an_open_window_draws_again_by_itself_before_its_data_gets_old() {
        if in_temp_home() {
            return;
        }
        let core = FakeCore::new();
        // Then no text field has the focus, whose blinking cursor also draws the window again.
        core.set(|reading| reading.session = running_session());
        let mut screen = Screen::with(faked(&core));
        // The first frames of a window can ask for a frame at once, for their own reasons.
        for _ in 0..5 {
            screen.frames(Vec::new());
        }
        assert!(screen.next_frame <= SYNC, "{:?}", screen.next_frame);
    }

    #[cfg(unix)]
    #[test]
    fn a_sync_keeps_the_text_that_the_person_types() {
        if in_temp_home() {
            return;
        }
        let mut screen = Screen::open();
        screen.frames(vec![egui::Event::Text("1h3".into())]);
        save_limit(33);
        screen.sync();
        assert_eq!(screen.window.duration, "1h3");
        assert_eq!(screen.focused().value(), Some("1h3"));
    }

    #[cfg(unix)]
    #[test]
    fn a_sync_keeps_a_slider_that_is_being_dragged() {
        if in_temp_home() {
            return;
        }
        let mut screen = Screen::open();
        let from = screen.centre_of(Role::Slider);
        screen.press(from, true);
        screen.frames(vec![egui::Event::PointerMoved(
            from + egui::vec2(60.0, 0.0),
        )]);
        let dragged = screen.window.dragged.expect("a drag");

        save_limit(5);
        screen.sync();
        assert_eq!(screen.window.dragged, Some(dragged));

        screen.press(from + egui::vec2(60.0, 0.0), false);
        assert_eq!(saved_limit(), dragged);
    }

    #[cfg(unix)]
    #[test]
    fn a_number_box_with_the_focus_does_not_undo_an_edit_by_others() {
        if in_temp_home() {
            return;
        }
        let mut screen = Screen::open();
        let number = screen.centre_of(Role::SpinButton);
        screen.press(number, true);
        screen.press(number, false);
        // The box has the focus and nothing was typed. Then the file changes.
        save_limit(33);
        screen.sync();
        screen.sync();
        assert_eq!(saved_limit(), 33);
        screen.frames(vec![key(Key::Tab)]);
        assert_eq!(saved_limit(), 33);

        // The same box does take what is typed, and a read does not put the old number back.
        let number = screen.centre_of(Role::SpinButton);
        screen.press(number, true);
        screen.press(number, false);
        screen.frames(vec![egui::Event::Text("25".into())]);
        screen.sync();
        assert_eq!(saved_limit(), 25, "the person's edit");
    }

    #[cfg(unix)]
    fn key(key: Key) -> egui::Event {
        egui::Event::Key {
            key,
            physical_key: None,
            pressed: true,
            repeat: false,
            modifiers: egui::Modifiers::NONE,
        }
    }

    #[cfg(unix)]
    #[test]
    fn a_hung_session_does_not_block_the_window() {
        if in_temp_home() {
            return;
        }
        let core = FakeCore::new();
        core.set(|reading| reading.session = running_session());
        let mut screen = Screen::with(faked(&core));
        screen.text("Ends ");
        // These frames come back although the core never answers.
        core.hang();
        core.pass(SYNC * 2);
        screen.sync();
        screen.text(STATUS_UNKNOWN);

        core.resume();
        // The person does nothing: the window asks for its next frame itself.
        while screen.shows(STATUS_UNKNOWN) {
            assert!(screen.next_frame <= SYNC, "{:?}", screen.next_frame);
            std::thread::sleep(screen.next_frame);
            screen.frames(Vec::new());
        }
        screen.text("Ends ");
    }

    /// WCAG 2 contrast of two opaque colours.
    pub fn contrast(a: Color32, b: Color32) -> f64 {
        let luminance = |c: Color32| {
            let linear = |v: u8| {
                let v = f64::from(v) / 255.0;
                if v <= 0.040_45 {
                    v / 12.92
                } else {
                    ((v + 0.055) / 1.055).powf(2.4)
                }
            };
            0.2126 * linear(c.r()) + 0.7152 * linear(c.g()) + 0.0722 * linear(c.b())
        };
        let (a, b) = (luminance(a), luminance(b));
        (a.max(b) + 0.05) / (a.min(b) + 0.05)
    }

    #[test]
    fn every_colour_pair_passes_wcag_in_both_themes() {
        for (theme, p) in [("light", &LIGHT), ("dark", &DARK)] {
            let text = [
                ("text on page", p.ink, p.page),
                ("helper text on page", p.muted, p.page),
                ("error on page", p.danger, p.page),
                ("warning on page", p.caution, p.page),
                ("text on button", p.ink, p.fill),
                ("text on hovered button", p.ink, p.hover),
                ("text on pressed button", p.ink, p.press),
                ("selected text", p.ink, p.select),
                ("primary button label", p.page, p.ink),
            ];
            let parts = [
                ("control border and slider rail", p.edge, p.page),
                ("slider fill", p.accent, p.page),
                ("focus ring", p.ring, p.page),
                ("primary button", p.ink, p.page),
            ];
            for (pairs, gate) in [(&text[..], 4.5), (&parts[..], 3.0)] {
                for &(name, front, back) in pairs {
                    let ratio = contrast(front, back);
                    println!("{theme}: {name}: {ratio:.2}:1 (needs {gate}:1)");
                    assert!(ratio >= gate, "{theme}: {name} is {ratio:.2}:1");
                }
            }
        }
    }

    #[test]
    fn the_window_lines_round_trip_and_stay_on_one_line() {
        for report in [
            Report::Changed,
            Report::Closed,
            Report::Failed("It failed.".into()),
            Report::Seen("It failed.".into()),
        ] {
            let line = report.line();
            assert_eq!(line.matches('\n').count(), 1);
            assert_eq!(Report::parse(line.trim_end_matches('\n')), Some(report));
        }
        assert_eq!(Report::parse("other"), None);
    }

    #[test]
    fn the_tray_lines_round_trip_and_stay_on_one_line() {
        for command in [
            Command::Focus,
            Command::Error("a session already runs".into()),
        ] {
            let line = command.line();
            assert_eq!(line.matches('\n').count(), 1);
            assert_eq!(Command::parse(line.trim_end_matches('\n')), Some(command));
        }
        assert_eq!(
            Command::Error("two\nlines".into()).line(),
            "error two lines\n"
        );
        assert_eq!(Command::parse("quit"), None);
    }
}
