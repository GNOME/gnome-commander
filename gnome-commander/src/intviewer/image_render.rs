// SPDX-FileCopyrightText: 2025 Andrey Kutejko <andy128k@gmail.com>
// SPDX-FileCopyrightText: 2026 Wladimir Palant https://palant.info/
//
// SPDX-License-Identifier: GPL-3.0-or-later

use super::viewer::ViewerActions;
use crate::utils::{CONTROL, NO_MOD, u32_enum};
use component_framework::{helpers::ActionListOutput, prelude::*};
use gettextrs::{gettext, ngettext};
use gtk::{cairo, gdk, gio, glib, prelude::*};
use std::{
    rc::Rc,
    sync::{RwLock, RwLockReadGuard, RwLockWriteGuard},
};

#[derive(Debug, Default, PartialEq, Eq, PartialOrd, Ord)]
enum State {
    #[default]
    Uninitialized,
    Loading,
    Failed(String),
    Ready,
}

#[derive(Debug, Default, Clone, Copy)]
pub struct Transformation {
    rotation: u32,
    mirror: bool,
}

u32_enum! {
    pub enum ImageOperation {
        #[default]
        RotateClockwise,
        RotateCounterclockwise,
        RotateUpsideDown,
        FlipVertical,
        FlipHorizontal,
    }
}

impl Transformation {
    pub fn apply(self, operation: ImageOperation) -> Self {
        match operation {
            ImageOperation::RotateClockwise => Self {
                rotation: (self.rotation + if !self.mirror { 90 } else { 270 }) % 360,
                mirror: self.mirror,
            },
            ImageOperation::RotateCounterclockwise => Self {
                rotation: (self.rotation + if !self.mirror { 270 } else { 90 }) % 360,
                mirror: self.mirror,
            },
            ImageOperation::RotateUpsideDown => Self {
                rotation: (self.rotation + 180) % 360,
                mirror: self.mirror,
            },
            ImageOperation::FlipVertical => Self {
                rotation: (self.rotation + 180) % 360,
                mirror: !self.mirror,
            },
            ImageOperation::FlipHorizontal => Self {
                rotation: self.rotation,
                mirror: !self.mirror,
            },
        }
    }

    pub fn exchanges_dimensions(&self) -> bool {
        self.rotation == 90 || self.rotation == 270
    }

    pub fn to_matrix(self, mut width: f64, mut height: f64) -> cairo::Matrix {
        let mirror_factor = if self.mirror { -1.0 } else { 1.0 };
        let mut matrix = match self.rotation {
            90 => cairo::Matrix::new(0.0, 1.0, -mirror_factor, 0.0, 0.0, 0.0),
            180 => cairo::Matrix::new(-mirror_factor, 0.0, 0.0, -1.0, 0.0, 0.0),
            270 => cairo::Matrix::new(0.0, -1.0, mirror_factor, 0.0, 0.0, 0.0),
            _ => cairo::Matrix::new(mirror_factor, 0.0, 0.0, 1.0, 0.0, 0.0),
        };

        // Add translation to ensure that image coordinates stay non-negative
        let (x1, y1) = matrix.transform_point(1.0, 0.0);
        let (x2, y2) = matrix.transform_point(0.0, 1.0);
        if self.exchanges_dimensions() {
            (width, height) = (height, width);
        }
        matrix.set_x0(width * (1.0 - x1.max(x2)));
        matrix.set_y0(height * (1.0 - y1.max(y2)));
        matrix
    }
}

#[derive(Debug)]
pub struct DragState {
    /// The button pressed to drag an image
    pub button: u32,
    /// Old x position before mouse move
    pub x: f64,
    /// Old y position before mouse move
    pub y: f64,
}

#[derive(Debug)]
struct DrawContext {
    current_frame: Option<cairo::ImageSurface>,
    transformation: Transformation,
    scale_factor: f64,
}

impl DrawContext {
    pub fn draw(&self, context: &cairo::Context, width: i32, height: i32) {
        if self.scale_factor == 0.0 {
            return;
        }
        let Some(frame) = &self.current_frame else {
            return;
        };

        let (frame_width, frame_height) = self.frame_dimensions(frame);
        let dw = width as f64 - frame_width as f64 * self.scale_factor;
        let dh = height as f64 - frame_height as f64 * self.scale_factor;

        context.translate(dw.max(0.0) / 2.0, dh.max(0.0) / 2.0);
        context.scale(self.scale_factor, self.scale_factor);
        context.transform(
            self.transformation
                .to_matrix(frame.width() as f64, frame.height() as f64),
        );

        if let Err(error) = context
            .set_source_surface(frame, 0.0, 0.0)
            .and_then(|_| context.paint())
        {
            eprintln!("Cairo paint failure: {error}");
        }
    }

    pub fn frame_dimensions(&self, frame: &cairo::ImageSurface) -> (i32, i32) {
        if self.transformation.exchanges_dimensions() {
            (frame.height(), frame.width())
        } else {
            (frame.width(), frame.height())
        }
    }
}

#[derive(Debug, Default)]
pub struct ImageRenderView {
    root: gtk::Overlay,
    overlay_label: gtk::Label,
    scrolled_window: gtk::ScrolledWindow,
    canvas: gtk::DrawingArea,
}

#[derive(Debug)]
pub enum ImageRenderInput {
    LoadFile(gio::File),
    LoadError(String),
    Image(glycin::Image),
    LoadNextFrame(glycin::Image),
    Frame(cairo::ImageSurface),
    Focus,
    Resize,
    Operation(ImageOperation),
    Redraw,
    ButtonPress(i32, f64, f64, u32),
    ButtonRelease(u32),
    Motion(f64, f64),
    Scroll(gtk::ScrollType, bool),
    BestFit(bool),
    ScaleFactor(f64),
}

#[derive(Debug)]
pub enum ImageRenderOutput {
    StatusChanged(String),
}

#[derive(Debug)]
pub struct ImageRender {
    state: State,
    image_details: Option<glycin::ImageDetails>,
    drag_state: Option<DragState>,
    best_fit: bool,
    scale_factor: f64,
    // Drawing has to be done synchronously. So we put the necessary data where both the component
    // and the draw function can access it.
    draw_context: Rc<RwLock<DrawContext>>,
}

impl Default for ImageRender {
    fn default() -> Self {
        Self {
            state: Default::default(),
            image_details: None,
            drag_state: None,
            best_fit: true,
            scale_factor: 1.0,
            draw_context: Rc::new(RwLock::new(DrawContext {
                current_frame: None,
                transformation: Default::default(),
                scale_factor: 0.0,
            })),
        }
    }
}

impl ImageRender {
    pub fn is_initialized(&self) -> bool {
        self.state != State::Uninitialized
    }

    pub fn best_fit(&self) -> bool {
        self.best_fit
    }

    pub fn scale_factor(&self) -> f64 {
        self.scale_factor
    }

    pub fn effective_scale_factor(&self) -> f64 {
        self.draw_context().scale_factor
    }

    pub fn status(&self) -> String {
        let Some(details) = &self.image_details else {
            return String::new();
        };

        let width = details.width();
        let height = details.height();

        let size = ngettext(
            "{width} x {height} pixel",
            "{width} x {height} pixels",
            height,
        )
        .replace("{width}", &width.to_string())
        .replace("{height}", &height.to_string());

        let scale_factor = (self.effective_scale_factor() * 100.0) as i64;
        let scale = if !self.best_fit {
            format!("{}%", scale_factor)
        } else {
            format!("{}%\t{}", scale_factor, gettext("(fit to window)"))
        };

        format!("{size}\t{scale}")
    }

    fn description(&self) -> String {
        let mut description = gettext("Image view.");
        let Some(details) = &self.image_details else {
            description.push(' ');
            description.push_str(&gettext("Could not recognize the image file format"));
            return description;
        };

        let scale_factor = (self.effective_scale_factor() * 100.0) as u32;
        description.push(' ');
        description.push_str(
            // Translators: image viewer state, announced by screen readers
            &ngettext("Scaled to {scale}%.", "Scaled to {scale}%.", scale_factor)
                .replace("{scale}", &scale_factor.to_string()),
        );

        if self.best_fit {
            description.push(' ');
            // Translators: image viewer state, announced by screen readers
            description.push_str("Fit to window enabled.");
        }

        let width = details.width();
        let height = details.height();
        description.push(' ');
        description.push_str(
            // Translators: image viewer state, announced by screen readers
            &ngettext(
                "Size {width} to {height} pixel.",
                "Size {width} to {height} pixels.",
                height,
            )
            .replace("{width}", &width.to_string())
            .replace("{height}", &height.to_string()),
        );

        description
    }

    fn draw_context(&self) -> RwLockReadGuard<'_, DrawContext> {
        // This can only ever fail if lock is poisoned, so calling unwrap() is ok here.
        self.draw_context.read().unwrap()
    }

    fn draw_context_mut(&self) -> RwLockWriteGuard<'_, DrawContext> {
        // This can only ever fail if lock is poisoned, so calling unwrap() is ok here.
        self.draw_context.write().unwrap()
    }

    fn load_file(
        &mut self,
        view: &ImageRenderView,
        file: gio::File,
        sender: &ComponentSender<Self>,
    ) {
        if self.state != State::Uninitialized {
            eprintln!("Attempt to load a new image, yet ImageRender is already initialized");
            return;
        }

        self.set_state(view, State::Loading);
        self.draw_context_mut().current_frame = None;

        let sender = sender.clone();
        glib::spawn_future_local(async move {
            match glycin::Loader::new(file).load().await {
                Ok(image) => {
                    let _ = sender.try_input(ImageRenderInput::Image(image));
                }
                Err(error) => {
                    // glycin errors can get very long, use the first line only
                    let error = error.to_string();
                    let error = format!(
                        "Failed to load image: {}",
                        error
                            .split_once('\n')
                            .map(|(first, _)| first)
                            .unwrap_or(&error)
                    );
                    let _ = sender.try_input(ImageRenderInput::LoadError(error));
                }
            }
        });
    }

    fn set_state(&mut self, view: &ImageRenderView, state: State) {
        if self.state >= state {
            // No downgrading, failure to load a frame in Ready state should not change state to
            // Failed.
            return;
        }

        match &state {
            State::Loading => {
                with!(&view.overlay_label {
                    .set_label(&gettext("Loading…"));
                    .set_tooltip_text(None);
                    .add_css_class("loading");
                    .remove_css_class("error");
                });
            }
            State::Failed(error) => {
                with!(&view.overlay_label {
                    .set_label(&gettext("Could not recognize the image file format"));
                    .set_tooltip_text(Some(error));
                    .remove_css_class("loading");
                    .add_css_class("error");
                });
            }
            _ => {
                with!(&view.overlay_label {
                    .set_label("");
                    .set_tooltip_text(None);
                    .remove_css_class("loading");
                    .remove_css_class("error");
                });
            }
        }
        self.state = state;
    }

    fn load_next_frame(&self, mut image: glycin::Image, sender: &ComponentSender<Self>) {
        let sender = sender.clone();
        glib::spawn_future_local(async move {
            let frame = match image.next_frame().await {
                Ok(frame) => frame,
                Err(error) => {
                    let _ = sender.try_input(ImageRenderInput::LoadError(format!(
                        "Failed loading image frame: {error}"
                    )));
                    return;
                }
            };

            let texture = frame.texture();
            let mut surface = match cairo::ImageSurface::create(
                cairo::Format::ARgb32,
                texture.width(),
                texture.height(),
            ) {
                Ok(surface) => surface,
                Err(error) => {
                    let _ = sender.try_input(ImageRenderInput::LoadError(format!(
                        "Failed creating cairo surface: {error}"
                    )));
                    return;
                }
            };

            {
                let stride = surface.stride().try_into().unwrap_or_default();
                let mut data = match surface.data() {
                    Ok(data) => data,
                    Err(error) => {
                        let _ = sender.try_input(ImageRenderInput::LoadError(format!(
                            "Failed accessing cairo surface data: {error}"
                        )));
                        return;
                    }
                };
                texture.download(&mut data, stride);
            }

            let _ = sender.try_input(ImageRenderInput::Frame(surface));

            if let Some(delay) = frame.delay() {
                // This timeout will still fire even if load_file() is called with a new image.
                // Currently that’s ok because we only call load_file() once.
                glib::timeout_add_local_once(delay, move || {
                    let _ = sender.try_input(ImageRenderInput::LoadNextFrame(image));
                });
            }
        });
    }

    pub fn update_display_dimensions(&mut self, view: &ImageRenderView) {
        let mut draw_context = self.draw_context_mut();
        view.canvas.set_content_width(0);
        view.canvas.set_content_height(0);
        let Some(frame) = draw_context.current_frame.as_ref() else {
            return;
        };

        let (frame_width, frame_height) = draw_context.frame_dimensions(frame);
        if frame_width <= 0 || frame_height <= 0 {
            return;
        }

        draw_context.scale_factor = if self.best_fit {
            let width = view.scrolled_window.width();
            let height = view.scrolled_window.height();
            if frame_width <= width && frame_height <= height {
                // no need to scale down
                1.0
            } else {
                (height as f64 / frame_height as f64).min(width as f64 / frame_width as f64)
            }
        } else {
            self.scale_factor
        };

        view.canvas
            .set_content_width((frame_width as f64 * draw_context.scale_factor) as i32);
        view.canvas
            .set_content_height((frame_height as f64 * draw_context.scale_factor) as i32);
    }

    fn context_menu(&self, view: &ImageRenderView, x: f64, y: f64) {
        let menu = with!(gio::Menu {
            ViewerActions::Output::ImageOp(ImageOperation::RotateClockwise)
                .menuitem_with_label(gettext("_Rotate Clockwise"));
            ViewerActions::Output::ImageOp(ImageOperation::RotateCounterclockwise)
                .menuitem_with_label(gettext("Rotate Counter Clockwis_e"));
            ViewerActions::Output::ImageOp(ImageOperation::RotateUpsideDown)
                .menuitem_with_label(gettext("Rotate 180°"));
            ViewerActions::Output::ImageOp(ImageOperation::FlipVertical)
                .menuitem_with_label(gettext("Flip _Vertical"));
            ViewerActions::Output::ImageOp(ImageOperation::FlipHorizontal)
                .menuitem_with_label(gettext("Flip _Horizontal"));
        });

        let popover = gtk::PopoverMenu::from_model(Some(&menu));
        popover.set_parent(&view.scrolled_window);
        popover.set_position(gtk::PositionType::Bottom);
        popover.set_pointing_to(Some(&gdk::Rectangle::new(x as i32, y as i32, 0, 0)));
        popover.connect_closed(|this| {
            let this = this.clone();
            glib::spawn_future_local(async move {
                this.unparent();
            });
        });
        popover.popup();
    }
}

impl Component for ImageRender {
    type View = ImageRenderView;
    type Root = gtk::Overlay;
    type Input = ImageRenderInput;
    type Output = ImageRenderOutput;

    fn init(&mut self, sender: &ComponentSender<Self>) -> Self::View {
        let view = Self::View::default();

        with!(&view.root {
            .add_overlay(with!(&view.overlay_label {
                .add_css_class("gnome-cmd-viewer-state");
                .set_halign(gtk::Align::End);
                .set_valign(gtk::Align::End);
            }));

            // This is a hack. We don't have any proper means of detecting scrolled_window
            // size changes. Overlay's get-child-position signal is triggered for all the relevant
            // scenarios however as long as some overlay widget is visible. So instead of hiding
            // overlay_label we make it have zero size, and we can abuse this event to be notified
            // of resizes.
            .connect_get_child_position({
                let sender = sender.clone();
                move |_, _| {
                    sender.input(ImageRenderInput::Resize);
                    None
                }
            });

            &view.scrolled_window {
                .set_hexpand(true);
                .set_vexpand(true);
                .set_policy(gtk::PolicyType::Automatic, gtk::PolicyType::Automatic);

                .add_controller(with!(gtk::GestureClick {
                    .set_button(0);
                    .connect_pressed(forward!(|g, n_press, x, y| sender.input(
                        Self::Input::ButtonPress(n_press, x, y, g.current_button())
                    )));
                    .connect_released(forward!(|g, _, _, _| sender.input(
                        Self::Input::ButtonRelease(g.current_button())
                    )));
                }));

                .add_controller(with!(gtk::EventControllerMotion {
                    .connect_motion(forward!(|_, x, y| sender.input(
                        Self::Input::Motion(x, y)
                    )));
                }));

                &view.canvas {
                    .set_focusable(true);

                    .set_draw_func({
                        let draw_context = self.draw_context.clone();
                        move |_, context, width, height| draw_context.read().unwrap().draw(context, width, height)
                    });

                    .set_accessible_role(gtk::AccessibleRole::Img);

                    .add_controller(with!(gtk::EventControllerKey {
                        .connect_key_pressed({
                            let sender = sender.clone();
                            move |_, key, _, modifiers| {
                                let (scroll_type, horizontal) = match (modifiers, key) {
                                    (NO_MOD, gdk::Key::Up | gdk::Key::KP_Up) => (gtk::ScrollType::StepBackward, false),
                                    (NO_MOD, gdk::Key::Down | gdk::Key::KP_Down) => (gtk::ScrollType::StepForward, false),
                                    (NO_MOD, gdk::Key::Left | gdk::Key::KP_Left) => (gtk::ScrollType::StepBackward, true),
                                    (NO_MOD, gdk::Key::Right | gdk::Key::KP_Right) => (gtk::ScrollType::StepForward, true),
                                    (CONTROL, gdk::Key::Left | gdk::Key::KP_Left) => (gtk::ScrollType::PageBackward, true),
                                    (CONTROL, gdk::Key::Right | gdk::Key::KP_Right) => (gtk::ScrollType::PageForward, true),
                                    (NO_MOD, gdk::Key::Home | gdk::Key::KP_Home) => (gtk::ScrollType::Start, true),
                                    (NO_MOD, gdk::Key::End | gdk::Key::KP_End) => (gtk::ScrollType::End, true),
                                    (CONTROL, gdk::Key::Home | gdk::Key::KP_Home) => (gtk::ScrollType::Start, false),
                                    (CONTROL, gdk::Key::End | gdk::Key::KP_End) => (gtk::ScrollType::End, false),
                                    _ => return glib::Propagation::Proceed,
                                };
                                sender.input(Self::Input::Scroll(scroll_type, horizontal));
                                glib::Propagation::Stop
                            }
                        });
                    }));
                }
            }
        });

        view
    }

    fn root<'a>(&self, view: &'a Self::View) -> &'a Self::Root {
        &view.root
    }

    async fn update(
        &mut self,
        msg: Self::Input,
        sender: &ComponentSender<Self>,
        view: &mut Self::View,
    ) {
        match msg {
            Self::Input::LoadFile(file) => self.load_file(view, file, sender),
            Self::Input::LoadError(error) => {
                eprintln!("{error}");
                self.set_state(view, State::Failed(error));
            }
            Self::Input::Image(image) => {
                self.image_details = Some(image.details());
                sender.input(Self::Input::LoadNextFrame(image));
                sender.output(Self::Output::StatusChanged(self.status()));
            }
            Self::Input::LoadNextFrame(image) => {
                self.load_next_frame(image, sender);
            }
            Self::Input::Frame(frame) => {
                self.set_state(view, State::Ready);
                self.draw_context_mut().current_frame = Some(frame);
                self.update_display_dimensions(view);
                sender.input(Self::Input::Redraw);
            }
            Self::Input::Focus => {
                view.canvas.grab_focus();
            }
            Self::Input::Resize => {
                self.update_display_dimensions(view);
                sender.input(Self::Input::Redraw);
            }
            Self::Input::Operation(operation) => {
                {
                    let mut draw_context = self.draw_context_mut();
                    draw_context.transformation = draw_context.transformation.apply(operation);
                }
                self.update_display_dimensions(view);
                sender.input(Self::Input::Redraw);
            }
            Self::Input::Redraw => {
                view.canvas
                    .update_property(&[gtk::accessible::Property::Description(
                        &self.description(),
                    )]);
                sender.output(Self::Output::StatusChanged(self.status()));
                view.canvas.queue_draw();
            }
            Self::Input::ButtonPress(n_press, x, y, button) => {
                view.canvas.grab_focus();

                if button == 3 {
                    self.context_menu(view, x, y);
                } else if n_press == 1 && self.drag_state.is_none() {
                    self.drag_state = Some(DragState { button, x, y });
                }
            }
            Self::Input::ButtonRelease(button) => {
                if self.drag_state.as_ref().is_some_and(|s| s.button == button) {
                    self.drag_state = None;
                }
            }
            Self::Input::Motion(x, y) => {
                if let Some(state) = &mut self.drag_state {
                    let hadjustment = view.scrolled_window.hadjustment();
                    hadjustment.set_value(hadjustment.value() + state.x - x);
                    state.x = x;

                    let vadjustment = view.scrolled_window.vadjustment();
                    vadjustment.set_value(vadjustment.value() + state.y - y);
                    state.y = y;
                }
            }
            Self::Input::Scroll(scroll_type, horizontal) => {
                view.scrolled_window
                    .emit_scroll_child(scroll_type, horizontal);
            }
            Self::Input::BestFit(best_fit) => {
                self.best_fit = best_fit;
                self.update_display_dimensions(view);
                sender.input(Self::Input::Redraw);
            }
            Self::Input::ScaleFactor(scale_factor) => {
                self.scale_factor = scale_factor;
                self.update_display_dimensions(view);
                sender.input(Self::Input::Redraw);
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn test_transformations() {
        const WIDTH: f64 = 40.0;
        const HEIGHT: f64 = 20.0;

        fn corners(transformation: Transformation) -> [(f64, f64); 4] {
            let matrix = transformation.to_matrix(WIDTH, HEIGHT);
            [
                matrix.transform_point(0.0, 0.0),
                matrix.transform_point(WIDTH, 0.0),
                matrix.transform_point(0.0, HEIGHT),
                matrix.transform_point(WIDTH, HEIGHT),
            ]
        }

        let transformation = Transformation::default();
        assert_eq!(
            corners(transformation),
            [(0.0, 0.0), (WIDTH, 0.0), (0.0, HEIGHT), (WIDTH, HEIGHT)]
        );

        // Rotate clockwise until we are back at identity
        let transformation = transformation.apply(ImageOperation::RotateClockwise);
        assert_eq!(
            corners(transformation),
            [(HEIGHT, 0.0), (HEIGHT, WIDTH), (0.0, 0.0), (0.0, WIDTH)]
        );

        let transformation = transformation.apply(ImageOperation::RotateClockwise);
        assert_eq!(
            corners(transformation),
            [(WIDTH, HEIGHT), (0.0, HEIGHT), (WIDTH, 0.0), (0.0, 0.0)]
        );

        let transformation = transformation.apply(ImageOperation::RotateClockwise);
        assert_eq!(
            corners(transformation),
            [(0.0, WIDTH), (0.0, 0.0), (HEIGHT, WIDTH), (HEIGHT, 0.0)]
        );

        let transformation = transformation.apply(ImageOperation::RotateClockwise);
        assert_eq!(
            corners(transformation),
            [(0.0, 0.0), (WIDTH, 0.0), (0.0, HEIGHT), (WIDTH, HEIGHT)]
        );

        // Rotate counter-clockwise until we are back at identity
        let transformation = transformation.apply(ImageOperation::RotateCounterclockwise);
        assert_eq!(
            corners(transformation),
            [(0.0, WIDTH), (0.0, 0.0), (HEIGHT, WIDTH), (HEIGHT, 0.0)]
        );

        let transformation = transformation.apply(ImageOperation::RotateCounterclockwise);
        assert_eq!(
            corners(transformation),
            [(WIDTH, HEIGHT), (0.0, HEIGHT), (WIDTH, 0.0), (0.0, 0.0)]
        );

        let transformation = transformation.apply(ImageOperation::RotateCounterclockwise);
        assert_eq!(
            corners(transformation),
            [(HEIGHT, 0.0), (HEIGHT, WIDTH), (0.0, 0.0), (0.0, WIDTH)]
        );

        let transformation = transformation.apply(ImageOperation::RotateCounterclockwise);
        assert_eq!(
            corners(transformation),
            [(0.0, 0.0), (WIDTH, 0.0), (0.0, HEIGHT), (WIDTH, HEIGHT)]
        );

        // Combine flipping and rotation
        let transformation = transformation.apply(ImageOperation::FlipHorizontal);
        assert_eq!(
            corners(transformation),
            [(WIDTH, 0.0), (0.0, 0.0), (WIDTH, HEIGHT), (0.0, HEIGHT)]
        );

        let transformation = transformation.apply(ImageOperation::FlipVertical);
        assert_eq!(
            corners(transformation),
            [(WIDTH, HEIGHT), (0.0, HEIGHT), (WIDTH, 0.0), (0.0, 0.0)]
        );

        let transformation = transformation.apply(ImageOperation::FlipHorizontal);
        assert_eq!(
            corners(transformation),
            [(0.0, HEIGHT), (WIDTH, HEIGHT), (0.0, 0.0), (WIDTH, 0.0)]
        );

        let transformation = transformation.apply(ImageOperation::RotateClockwise);
        assert_eq!(
            corners(transformation),
            [(0.0, 0.0), (0.0, WIDTH), (HEIGHT, 0.0), (HEIGHT, WIDTH)]
        );

        let transformation = transformation.apply(ImageOperation::FlipVertical);
        assert_eq!(
            corners(transformation),
            [(0.0, WIDTH), (0.0, 0.0), (HEIGHT, WIDTH), (HEIGHT, 0.0)]
        );

        let transformation = transformation.apply(ImageOperation::RotateClockwise);
        assert_eq!(
            corners(transformation),
            [(0.0, 0.0), (WIDTH, 0.0), (0.0, HEIGHT), (WIDTH, HEIGHT)]
        );
    }
}
