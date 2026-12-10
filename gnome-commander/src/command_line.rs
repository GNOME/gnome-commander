// SPDX-FileCopyrightText: 2025 Andrey Kutejko <andy128k@gmail.com>
// SPDX-FileCopyrightText: 2026 Wladimir Palant https://palant.info/
//
// SPDX-License-Identifier: GPL-3.0-or-later

use crate::{
    dir::Directory,
    file::FileOps,
    history_entry::HistoryEntry,
    options::GeneralOptions,
    shortcuts::{Area, Shortcuts},
    spawn::{SpawnError, run_command_indir},
    terminal::{Terminal, TerminalInput, TerminalOutput},
    user_actions::UserAction,
    utils::{EntryExt as _, ErrorMessage, MenuBuilderExt},
};
use component_framework::prelude::*;
use gettextrs::gettext;
use gtk::{gdk, gio, glib, prelude::*};
use std::{
    ffi::OsString,
    path::PathBuf,
    sync::atomic::{AtomicUsize, Ordering},
    time::Duration,
};

#[derive(Debug, Default, Copy, Clone, PartialEq, Eq)]
pub enum ExecutionTarget {
    #[default]
    Background,
    AnyTerminal,
    EmbeddedTerminal,
    ExternalTerminal,
}

#[derive(Debug)]
pub struct CommandLineView {
    root: gtk::Box,
    separator: gtk::Box,
    terminal_revealer: gtk::Revealer,
    cwd_box: gtk::Box,
    cwd: gtk::Label,
    entry: HistoryEntry,
    focus_controller: gtk::EventControllerFocus,
}

impl Default for CommandLineView {
    fn default() -> Self {
        Self {
            root: gtk::Box::builder().css_name("paned").build(),
            separator: gtk::Box::builder().css_name("separator").build(),
            terminal_revealer: Default::default(),
            cwd_box: Default::default(),
            cwd: Default::default(),
            entry: Default::default(),
            focus_controller: Default::default(),
        }
    }
}

#[derive(Debug)]
pub enum CommandLineInput {
    TerminalOutput(TerminalOutput),
    ShowHistory,
    Focus,
    FocusTerminal,
    SetCwd(Directory),
    ProcessCommand(ExecutionTarget),
    ExecuteCommand(usize, Option<PathBuf>, String, ExecutionTarget),
    InsertText(String),
    Clear,
    DragStart(f64),
    DragUpdate(f64),
    DragEnd,
    SetAutohideOutput(bool),
    StartAutohideTimeout,
    StopAutohideTimeout,
    Autohide(bool),
}

#[derive(Debug)]
pub enum CommandLineOutput {
    LoseFocus,
    ChangeDirectory(String),
    ExecDone(usize, Option<ErrorMessage>),
}

#[derive(Debug, Default)]
pub struct CommandLine {
    working_directory: Directory,
    drag_start: Option<(i32, f64)>,
    autohide_output: bool,
    autohide_timeout: Option<glib::SourceId>,
    terminal: ComponentController<Terminal>,
    current_exec_id: usize,
}

impl Component for CommandLine {
    type View = CommandLineView;
    type Input = CommandLineInput;
    type Output = CommandLineOutput;
    type Root = gtk::Box;

    fn init(&mut self, sender: &ComponentSender<Self>) -> Self::View {
        let view = Self::View::default();

        let options = GeneralOptions::instance();
        with!(&view.root {
            .set_orientation(gtk::Orientation::Vertical);
            .set_vexpand_set(true);

            &view.separator {
                .add_css_class("wide");
                .set_cursor_from_name(Some("row-resize"));
                .add_controller(with!(gtk::GesturePan {
                    .set_orientation(gtk::Orientation::Vertical);
                    .connect_drag_begin({
                        let sender = sender.clone();
                        let root = view.root.clone();
                        move |_, _, pos| sender.input(
                            Self::Input::DragStart(Self::to_parent_y(&root, pos))
                        )
                    });
                    .connect_drag_update({
                        let sender = sender.clone();
                        let root = view.root.clone();
                        move |_, _, pos| sender.input(
                            // Our coordinates shift as we drag, translate to parent's coordinates
                            Self::Input::DragUpdate(Self::to_parent_y(&root, pos))
                        )
                    });
                    .connect_drag_end(forward!(|_, _, _| sender.input(Self::Input::DragEnd)));
                }));
            }

            &view.terminal_revealer {
                .set_transition_type(gtk::RevealerTransitionType::SlideUp);
                self.terminal.attach(sender, Self::Input::TerminalOutput);
            }

            gtk::Frame {
                .add_css_class("flat");

                // This label is for accessibility only and can be hidden.
                .set_label_widget(Some(&with!(gtk::Label {
                    .set_label(&gettext("Command Line"));
                    .set_visible(false);
                })));

                gtk::Box {
                    .set_orientation(gtk::Orientation::Horizontal);
                    .add_css_class("command-line");

                    &view.cwd_box {
                        .set_orientation(gtk::Orientation::Horizontal);

                        &view.cwd {
                            .set_selectable(true);
                        }
                        gtk::Label {
                            .set_label("#");
                        }
                    }

                    &view.entry {
                        .add_css_class("command-line-entry-field");
                        .set_hexpand(true);
                        .set_popover_position(gtk::PositionType::Top);
                        .update_relation(&[gtk::accessible::Relation::LabelledBy(&[
                            view.cwd_box.upcast_ref()
                        ])]);
                        .set_max_history_size(options.command_line_history_length.get() as usize);
                        .sync_with(&options.command_line_history);

                        .add_controller(with!(gtk::EventControllerKey {
                            .set_propagation_phase(gtk::PropagationPhase::Capture);
                            .connect_key_pressed({
                                let sender = sender.clone();
                                move |_, key, _, state| match (state, key) {
                                    (
                                        gdk::ModifierType::NO_MODIFIER_MASK,
                                        gdk::Key::Up | gdk::Key::KP_Up | gdk::Key::Down | gdk::Key::KP_Down,
                                    ) => {
                                        sender.output(Self::Output::LoseFocus);
                                        glib::Propagation::Stop
                                    }
                                    _ => glib::Propagation::Proceed,
                                }
                            });
                        }));
                    }

                    gtk::Box {
                        .set_orientation(gtk::Orientation::Horizontal);

                        gtk::Button {
                            .set_label(&UserAction::RunEmbedded.menu_description());
                            .set_use_underline(true);
                            .set_action_name(Some(UserAction::RunEmbedded.name()));
                        }
                        gtk::MenuButton {
                            .set_direction(gtk::ArrowType::Up);
                            .set_menu_model(
                                Some(&gio::Menu::new()
                                    .action(UserAction::RunExternal)
                                    .action(UserAction::RunNoCapture)),
                            );
                        }
                    }
                }
            }

            .add_controller(view.focus_controller.clone());
        });

        with!(&view.focus_controller {
            .connect_enter(forward!(sender.input(Self::Input::StopAutohideTimeout)));
            .connect_leave(forward!(sender.input(Self::Input::StartAutohideTimeout)));
        });

        self.set_autohide_output(sender, &view, options.command_line_autohide_output.get());
        options
            .command_line_autohide_output
            .connect_changed(forward!(
                |value| sender.input(Self::Input::SetAutohideOutput(value))
            ));

        Shortcuts::global().add_controller(&view.entry, Area::CommandLine);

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
            Self::Input::TerminalOutput(msg) => match msg {
                TerminalOutput::ChangeDirectory(dir) => {
                    sender.output(Self::Output::ChangeDirectory(dir))
                }
                TerminalOutput::LoseFocus => sender.input(Self::Input::Focus),
                TerminalOutput::UpdateBusy(busy) => {
                    if let Some(root) = view.root.root() {
                        root.action_set_enabled(UserAction::RunEmbedded.name(), !busy);
                    }
                    if !view.focus_controller.contains_focus() {
                        self.start_autohide_timeout(sender);
                    }
                }
                TerminalOutput::Bell => {
                    let entry = view.entry.clone();
                    entry.add_css_class("bell");
                    glib::timeout_add_local_once(Duration::from_millis(500), move || {
                        entry.remove_css_class("bell");
                    });
                }
                TerminalOutput::ExecDone(result) => {
                    let result = result.map(|error| {
                        ErrorMessage::with_error(gettext("Failed starting shell"), &error)
                    });
                    sender.output(Self::Output::ExecDone(self.current_exec_id, result));
                }
            },
            Self::Input::ShowHistory => view.entry.show_history(),
            Self::Input::Focus => {
                let (selection_start, selection_end) = view.entry.selected_region();
                view.entry.grab_focus();
                view.entry.select_region(selection_start, selection_end);
            }
            Self::Input::FocusTerminal => {
                self.terminal.send(TerminalInput::Focus);
            }
            Self::Input::SetCwd(directory) => {
                view.cwd.set_text(&directory.display_path());
                self.working_directory = directory;
            }
            Self::Input::ProcessCommand(target) => self.process_command(sender, view, target),
            Self::Input::ExecuteCommand(id, working_directory, command, mut target) => {
                if target == ExecutionTarget::AnyTerminal {
                    target = if view.root.is_visible() && !self.terminal_busy() {
                        ExecutionTarget::EmbeddedTerminal
                    } else {
                        ExecutionTarget::ExternalTerminal
                    };
                }

                if target == ExecutionTarget::EmbeddedTerminal {
                    if !view.root.is_visible() || self.terminal_busy() {
                        sender.output(Self::Output::ExecDone(
                            id,
                            Some(ErrorMessage::brief(gettext("Embedded terminal is busy"))),
                        ));
                        return;
                    }
                    self.current_exec_id = id;
                    self.terminal
                        .send(TerminalInput::Exec(working_directory, command));
                } else {
                    sender.output(Self::Output::ExecDone(
                        id,
                        run_command_indir(
                            working_directory.as_deref(),
                            &OsString::from(command),
                            target == ExecutionTarget::ExternalTerminal,
                        )
                        .err()
                        .map(SpawnError::into_message),
                    ));
                }
            }
            Self::Input::InsertText(mut text) => {
                // Remove current selection, it is being replaced
                view.entry.delete_selection();

                // Add a space before and after inserted text if necessary
                let current_text = view.entry.text();
                let mut position = view.entry.position();
                let (prev_char, next_char) = if position > 0 {
                    let mut chars = current_text.chars().skip((position - 1).max(0) as usize);
                    (chars.next(), chars.next())
                } else {
                    (None, current_text.chars().next())
                };
                if prev_char.is_some_and(|c| c != ' ') {
                    text.insert(0, ' ');
                }
                if next_char.is_some_and(|c| c != ' ') {
                    text.push(' ');
                }

                // Insert the text at caret position
                view.entry.insert_text(&text, &mut position);
                view.entry.set_position(position);
                sender.input(Self::Input::Focus);
            }
            Self::Input::Clear => {
                view.entry.set_text("");
                if view.focus_controller.contains_focus() {
                    sender.output(Self::Output::LoseFocus);
                }
            }
            Self::Input::DragStart(pos) => {
                self.drag_start = Some((view.root.height_request(), pos));
            }
            Self::Input::DragUpdate(pos) => {
                if let Some((start_height, start_pos)) = self.drag_start {
                    self.set_height(view, start_height + (start_pos - pos) as i32);
                }
            }
            Self::Input::DragEnd => {
                self.drag_start = None;
            }
            Self::Input::SetAutohideOutput(value) => self.set_autohide_output(sender, view, value),
            Self::Input::StartAutohideTimeout => self.start_autohide_timeout(sender),
            Self::Input::StopAutohideTimeout => self.stop_autohide_timeout(sender, view),
            Self::Input::Autohide(autohide) => {
                self.autohide_timeout = None;
                self.do_autohide(sender, view, autohide);
            }
        }
    }

    async fn handle_subcomponents(&mut self) {
        self.terminal.handle_incoming().await;
    }
}

impl CommandLine {
    fn to_parent_y(widget: &impl IsA<gtk::Widget>, pos: f64) -> f64 {
        widget
            .parent()
            .and_then(|parent| widget.compute_bounds(&parent))
            .map(|rect| rect.y() as f64 + pos)
            .unwrap_or(pos)
    }

    fn set_height(&mut self, view: &CommandLineView, height: i32) {
        view.root.set_height_request(height.max(0));
        if let Some(parent) = view.root.parent() {
            let _ = GeneralOptions::instance()
                .command_line_split
                .set(parent.height() - height);
        }
    }

    fn set_autohide_output(
        &mut self,
        sender: &ComponentSender<Self>,
        view: &CommandLineView,
        value: bool,
    ) {
        self.autohide_output = value;
        self.do_autohide(sender, view, value);
    }

    fn start_autohide_timeout(&mut self, sender: &ComponentSender<Self>) {
        if !self.autohide_output || self.autohide_timeout.is_some() || self.terminal.busy() {
            return;
        }

        const AUTOHIDE_DELAY: u32 = 5;
        let sender = sender.clone();
        self.autohide_timeout = Some(glib::timeout_add_seconds_local_once(
            AUTOHIDE_DELAY,
            move || {
                let _ = sender.try_input(CommandLineInput::Autohide(true));
            },
        ));
    }

    fn stop_autohide_timeout(&mut self, sender: &ComponentSender<Self>, view: &CommandLineView) {
        self.do_autohide(sender, view, false);
    }

    fn do_autohide(
        &mut self,
        sender: &ComponentSender<Self>,
        view: &CommandLineView,
        autohide: bool,
    ) {
        if let Some(timeout) = self.autohide_timeout.take() {
            timeout.remove();
        }

        if autohide && view.focus_controller.contains_focus() {
            return;
        }

        view.separator.set_visible(!autohide);
        view.terminal_revealer.set_reveal_child(!autohide);

        if autohide {
            view.root.set_height_request(-1);
        } else {
            if view.root.width() == 0 {
                // Sizes aren't known yet, delay processing.
                let sender = sender.clone();
                glib::timeout_add_local_once(Duration::from_millis(10), move || {
                    sender.input(CommandLineInput::Autohide(autohide));
                });
                return;
            }

            let Some(parent) = view.root.parent() else {
                return;
            };

            let command_line_split = GeneralOptions::instance().command_line_split.get();
            self.set_height(
                view,
                if command_line_split > 0 {
                    parent.height() - command_line_split
                } else {
                    // Allocate 10% of the overall height for the command line by default
                    parent.height() / 10
                },
            );
        }
    }

    pub fn new_exec_id() -> usize {
        static MAX_ID: AtomicUsize = AtomicUsize::new(0);
        MAX_ID.fetch_add(1, Ordering::SeqCst)
    }

    pub fn process_command(
        &self,
        sender: &ComponentSender<Self>,
        view: &CommandLineView,
        target: ExecutionTarget,
    ) {
        let command = view.entry.text().trim().to_owned();
        if command.is_empty() {
            return;
        }

        view.entry.add_to_history(&command);
        view.entry.set_text("");

        if let Some(dest_dir) = command.strip_prefix("cd ").map(|d| d.trim_start()) {
            sender.output(CommandLineOutput::ChangeDirectory(dest_dir.to_owned()));
        } else if command == "cd" {
            sender.output(CommandLineOutput::ChangeDirectory("~".to_owned()));
        } else {
            sender.input(CommandLineInput::ExecuteCommand(
                Self::new_exec_id(),
                self.working_directory.local_path(),
                command,
                target,
            ));
        }
    }

    pub fn terminal_busy(&self) -> bool {
        self.terminal.busy()
    }
}
