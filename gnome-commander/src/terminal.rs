// SPDX-FileCopyrightText: 2025 Andrey Kutejko <andy128k@gmail.com>
// SPDX-FileCopyrightText: 2026 Wladimir Palant https://palant.info/
//
// SPDX-License-Identifier: GPL-3.0-or-later

use std::path::PathBuf;

use component_framework::{
    action_list,
    helpers::{ActionGroup, ActionList},
    prelude::*,
};
use gettextrs::gettext;
use gtk::{gio, prelude::*};
use vte::prelude::*;

use crate::shortcuts::{Area, Shortcuts};

action_list! {
    pub enum Actions {
        #[label = gettext("_Copy")]
        #[shortcut = "<Shift><Control>C"]
        "terminal.copy" as Copy,

        #[label = gettext("_Paste")]
        #[shortcut = "<Shift><Control>V"]
        "terminal.paste" as Paste,

        #[label = gettext("_Select All")]
        "terminal.select-all" as SelectAll,
    }
}

#[derive(Debug, Default)]
pub struct TerminalView {
    root: gtk::Box,
    terminal: vte::Terminal,
    command_exited: gtk::Label,
    command_exited_with_error: gtk::Label,
}

#[derive(Debug)]
pub enum TerminalInput {
    Action(Actions::Output),
    Focus,
    SetVisible(bool),
    UpdateCopyAction,
    UpdateCurrentDirectory,
    Exec(Option<PathBuf>, String),
    ChildDone(Result<i32, glib::Error>),
}

#[derive(Debug)]
pub enum TerminalOutput {
    ChangeDirectory(String),
    LoseFocus,
    UpdateBusy(bool),
    Bell,
    ExecDone(Option<glib::Error>),
}

#[derive(Debug, Default)]
pub struct Terminal {
    action_group: ComponentController<ActionGroup<Actions::List>>,
    busy: bool,
}

impl Component for Terminal {
    type Input = TerminalInput;
    type Output = TerminalOutput;
    type View = TerminalView;
    type Root = gtk::Box;

    fn init(&mut self, sender: &ComponentSender<Self>) -> Self::View {
        let view = Self::View::default();

        self.action_group.enable_action(Actions::List::Copy, false);
        self.action_group.enable_action(Actions::List::Paste, false);

        with!(&view.root {
            .set_orientation(gtk::Orientation::Vertical);
            .add_css_class("command-line-output");

            .insert_action_group(
                Actions::prefix(),
                Some(self.action_group.attach(sender, Self::Input::Action)),
            );

            gtk::ScrolledWindow {
                .set_vexpand(true);

                &view.terminal {
                    .set_allow_hyperlink(true);
                    .set_audible_bell(false);
                    .set_enable_fallback_scrolling(false);
                    .set_input_enabled(true);
                    .set_scroll_on_keystroke(true);
                    .set_scroll_unit_is_pixels(true);
                    .set_can_focus(true);
                    .set_can_target(true);
                    .set_focus_on_click(true);
                    .set_vexpand(true);
                    .set_context_menu_model(Some(&with!(gio::Menu {
                        .append(Some(&gettext("_Copy")), Some(Actions::List::Copy.name()));
                        .append(Some(&gettext("_Paste")), Some(Actions::List::Paste.name()));
                        .append(
                            Some(&gettext("_Select all")),
                            Some(Actions::List::SelectAll.name()),
                        );
                    })));

                    .feed(gettext("If you run a command its output will appear here.").as_bytes());
                    .feed("\r\n".as_bytes());

                    .connect_child_exited(forward!(
                        |_, status| sender.input(Self::Input::ChildDone(Ok(status)))
                    ));
                    .connect_selection_changed(forward!(
                        sender.input(Self::Input::UpdateCopyAction)
                    ));
                    .connect_current_directory_uri_notify(forward!(
                        sender.input(Self::Input::UpdateCurrentDirectory)
                    ));
                    .connect_bell(forward!(sender.output(Self::Output::Bell)));
                }
            }

            &view.command_exited {
                .set_label(&gettext("Command exited"));
                .add_css_class("command-exited-message");
                .set_visible(false);
                .set_xalign(0.0);
            }

            &view.command_exited_with_error {
                .add_css_class("command-exited-with-error-message");
                .set_visible(false);
                .set_xalign(0.0);
            }
        });

        Shortcuts::global().add_controller(&view.terminal, Area::Terminal);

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
            Self::Input::Action(action) => match action {
                Actions::Output::Copy => view.terminal.copy_clipboard_format(vte::Format::Text),
                Actions::Output::Paste => view.terminal.paste_clipboard(),
                Actions::Output::SelectAll => view.terminal.select_all(),
            },
            Self::Input::Focus => {
                view.terminal.grab_focus();
            }
            Self::Input::SetVisible(visible) => view.root.set_visible(visible),
            Self::Input::UpdateCopyAction => {
                self.action_group.enable_action(
                    Actions::List::Copy,
                    view.terminal
                        .text_selected(vte::Format::Text)
                        .is_some_and(|s| !s.is_empty()),
                );
            }
            Self::Input::UpdateCurrentDirectory => {
                if let Some(dest_dir) = view
                    .terminal
                    .current_directory_uri()
                    .map(|uri| gio::File::for_uri(&uri))
                    .and_then(|file| file.path())
                    .as_deref()
                    .and_then(|path| path.to_str())
                {
                    sender.output(Self::Output::ChangeDirectory(dest_dir.to_string()));
                }
            }
            Self::Input::Exec(working_directory, command) => {
                self.exec(sender, view, working_directory, command);
            }
            Self::Input::ChildDone(result) => {
                self.post_exec(sender, view, &result);
                sender.output(Self::Output::ExecDone(result.err()));
            }
        }
    }

    async fn handle_subcomponents(&mut self) {
        self.action_group.handle_incoming().await;
    }
}

impl Terminal {
    pub fn busy(&self) -> bool {
        self.busy
    }

    fn exec(
        &mut self,
        sender: &ComponentSender<Self>,
        view: &TerminalView,
        working_directory: Option<PathBuf>,
        command: String,
    ) {
        // Scroll down
        if let Some(vadjustment) = view.terminal.vadjustment() {
            vadjustment.set_value(vadjustment.upper());
        }

        // Print "command line prompt"
        view.terminal.feed(b"\x1B[1m"); // bold
        if let Some(cwd) = working_directory.as_ref() {
            view.terminal.feed(cwd.as_os_str().as_encoded_bytes());
        }
        view.terminal.feed(b"# \x1B[0m");
        view.terminal.feed(command.as_bytes());
        view.terminal.feed(b"\r\n");

        // More preparations
        view.terminal.grab_focus();

        self.busy = true;
        sender.output(TerminalOutput::UpdateBusy(self.busy));

        view.command_exited.set_visible(false);
        view.command_exited_with_error.set_visible(false);
        self.action_group.enable_action(Actions::List::Paste, true);

        // Run command
        let sender = sender.clone();
        let terminal = view.terminal.clone();
        glib::spawn_future_local(async move {
            let shell = std::env::var("SHELL").unwrap_or_else(|_| "/bin/sh".to_owned());
            if let Err(error) = terminal
                .spawn_future(
                    vte::PtyFlags::DEFAULT,
                    working_directory.as_ref().and_then(|p| p.to_str()),
                    &[&shell, "-i", "-c", &command],
                    &[],
                    glib::SpawnFlags::DEFAULT,
                    || {},
                    i32::MAX,
                )
                .await
            {
                let _ = sender.try_input(TerminalInput::ChildDone(Err(error)));
            }
        });
    }

    fn post_exec(
        &mut self,
        sender: &ComponentSender<Self>,
        view: &TerminalView,
        result: &Result<i32, glib::Error>,
    ) {
        match result {
            Ok(0) => view.command_exited.set_visible(true),
            Ok(status) => {
                with!(&view.command_exited_with_error {
                    .set_label(
                        &gettext("Command exited with status {}")
                            .replace("{}", &status.to_string())
                    );
                    .set_visible(true);
                });
            }
            Err(error) => {
                with!(&view.command_exited_with_error {
                    .set_label(&error.to_string());
                    .set_visible(true);
                });
            }
        }

        if view.terminal.is_focus() {
            sender.output(TerminalOutput::LoseFocus);
        }

        self.busy = false;
        sender.output(TerminalOutput::UpdateBusy(self.busy));

        self.action_group.enable_action(Actions::List::Paste, false);
    }
}
