// SPDX-FileCopyrightText: 2025 Andrey Kutejko <andy128k@gmail.com>
// SPDX-FileCopyrightText: 2026 Wladimir Palant https://palant.info/
//
// SPDX-License-Identifier: GPL-3.0-or-later

use crate::{
    history_entry::HistoryEntry,
    main_win::ExecutionTarget,
    options::GeneralOptions,
    shortcuts::{Area, Shortcuts},
    terminal::{Terminal, TerminalInput, TerminalOutput},
    user_actions::UserAction,
    utils::{EntryExt as _, MenuBuilderExt},
};
use component_framework::prelude::*;
use gettextrs::gettext;
use gtk::{gdk, gio, glib, prelude::*};
use std::{path::PathBuf, time::Duration};

#[derive(Debug, Default)]
pub struct CommandLineView {
    root: gtk::Box,
    cwd_box: gtk::Box,
    cwd: gtk::Label,
    entry: HistoryEntry,
    focus_controller: gtk::EventControllerFocus,
}

#[derive(Debug)]
pub enum CommandLineInput {
    TerminalOutput(TerminalOutput),
    ShowHistory,
    Focus,
    FocusTerminal,
    SetCwd(String),
    ProcessCommand(ExecutionTarget),
    InsertText(String),
    Clear,
    ExecInTerminal(Option<PathBuf>, String),
    SetAutohideOutput(bool),
    StartAutohideTimeout,
    StopAutohideTimeout,
    Autohide(bool),
}

#[derive(Debug)]
pub enum CommandLineOutput {
    LoseFocus,
    ChangeDirectory(String),
    Execute(String, ExecutionTarget),
    OutputAutohide(bool),
    ExecDone(Option<glib::Error>),
}

#[derive(Debug, Default)]
pub struct CommandLine {
    autohide_output: bool,
    autohide_timeout: Option<glib::SourceId>,
    terminal: ComponentController<Terminal>,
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

            self.terminal.attach(sender, Self::Input::TerminalOutput);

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
                TerminalOutput::ExecDone(result) => sender.output(Self::Output::ExecDone(result)),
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
            Self::Input::SetCwd(directory) => view.cwd.set_text(&directory),
            Self::Input::ProcessCommand(target) => self.process_command(sender, view, target),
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
            Self::Input::ExecInTerminal(working_directory, command) => self
                .terminal
                .send(TerminalInput::Exec(working_directory, command)),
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
    fn set_autohide_output(
        &mut self,
        sender: &ComponentSender<Self>,
        view: &CommandLineView,
        value: bool,
    ) {
        if self.autohide_output == value {
            return;
        }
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

        if autohide {
            if !view.focus_controller.contains_focus() {
                self.terminal.send(TerminalInput::SetVisible(false));
                sender.output(CommandLineOutput::OutputAutohide(autohide));
            }
        } else {
            self.terminal.send(TerminalInput::SetVisible(true));
            sender.output(CommandLineOutput::OutputAutohide(autohide));
        }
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
            sender.output(CommandLineOutput::Execute(command, target));
        }
    }

    pub fn terminal_busy(&self) -> bool {
        self.terminal.busy()
    }

    pub fn save_selection(&self, root: &<Self as Component>::Root) -> (i32, i32) {
        find_by_css_class(root.upcast_ref(), "command-line-entry-field")
            .and_downcast::<gtk::Entry>()
            .map(|entry| entry.selected_region())
            .unwrap_or_default()
    }

    pub fn restore_selection(&self, root: &<Self as Component>::Root, selection: (i32, i32)) {
        if let Some(entry) = find_by_css_class(root.upcast_ref(), "command-line-entry-field")
            .and_downcast::<gtk::Entry>()
        {
            entry.select_region(selection.0, selection.1);
        }
    }
}

fn find_by_css_class(parent: &gtk::Widget, css_class: &str) -> Option<gtk::Widget> {
    let mut next_child = parent.first_child();
    while let Some(child) = next_child {
        if child.has_css_class(css_class) {
            return Some(child);
        } else if let Some(child) = find_by_css_class(&child, css_class) {
            return Some(child);
        }
        next_child = child.next_sibling();
    }
    None
}
