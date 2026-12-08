// SPDX-FileCopyrightText: 2024 Andrey Kutejko <andy128k@gmail.com>
// SPDX-FileCopyrightText: 2026 Wladimir Palant https://palant.info/
//
// SPDX-License-Identifier: GPL-3.0-or-later

use crate::{
    config::help_dir,
    file::{File, FileOps},
    options::ProgramsOptions,
    types::SizeDisplayMode,
    user_actions::UserAction,
};
use gettextrs::{gettext, ngettext};
use gtk::{gdk, gio, glib, pango, prelude::*};
use std::{
    cell::Cell,
    ffi::{OsStr, OsString},
    fmt,
    mem::swap,
    path::{Path, PathBuf},
    rc::Rc,
    sync::OnceLock,
    time::Duration,
};

pub const PERM_SPECIAL_SUID: u32 = 0o4000; //--s------
pub const PERM_SPECIAL_SGID: u32 = 0o2000; //-----s---
pub const PERM_SPECIAL_STICKY: u32 = 0o1000; //--------t
pub const PERM_USER_READ: u32 = 0o400; //r--------
pub const PERM_USER_WRITE: u32 = 0o200; //-w-------
pub const PERM_USER_EXEC: u32 = 0o100; //--x------
pub const PERM_GROUP_READ: u32 = 0o040; //---r-----
pub const PERM_GROUP_WRITE: u32 = 0o020; //----w----
pub const PERM_GROUP_EXEC: u32 = 0o010; //-----x---
pub const PERM_OTHER_READ: u32 = 0o004; //------r--
pub const PERM_OTHER_WRITE: u32 = 0o002; //-------w-
pub const PERM_OTHER_EXEC: u32 = 0o001; //--------x

pub const PERMISSION_MASKS: [[u32; 3]; 3] = [
    [PERM_USER_READ, PERM_USER_WRITE, PERM_USER_EXEC],
    [PERM_GROUP_READ, PERM_GROUP_WRITE, PERM_GROUP_EXEC],
    [PERM_OTHER_READ, PERM_OTHER_WRITE, PERM_OTHER_EXEC],
];

const SPECIAL_PERMISSIONS: [(u32, char); 3] = [
    (PERM_SPECIAL_SUID, 's'),
    (PERM_SPECIAL_SGID, 's'),
    (PERM_SPECIAL_STICKY, 't'),
];
pub const SPECIAL_PERMISSIONS_MASK: u32 = !0o777;

pub fn permissions_to_text(permissions: u32) -> String {
    let mut result = String::with_capacity(9);
    for (grantee_masks, (special_mask, special_symbol)) in
        PERMISSION_MASKS.into_iter().zip(SPECIAL_PERMISSIONS)
    {
        for (mask, symbol) in grantee_masks.iter().zip(['r', 'w', 'x']) {
            result.push(if symbol == 'x' && (permissions & special_mask) != 0 {
                if (permissions & mask) != 0 {
                    special_symbol
                } else {
                    special_symbol.to_ascii_uppercase()
                }
            } else if (permissions & mask) != 0 {
                symbol
            } else {
                '-'
            });
        }
    }
    result
}

pub fn permissions_to_numbers(permissions: u32) -> String {
    format!("{:03o}", permissions & 0o7777)
}

pub const NO_MOD: gdk::ModifierType = gdk::ModifierType::NO_MODIFIER_MASK;
pub const SHIFT: gdk::ModifierType = gdk::ModifierType::SHIFT_MASK;
pub const CONTROL: gdk::ModifierType = gdk::ModifierType::CONTROL_MASK;
pub const ALT: gdk::ModifierType = gdk::ModifierType::ALT_MASK;
pub const CONTROL_SHIFT: gdk::ModifierType =
    gdk::ModifierType::CONTROL_MASK.union(gdk::ModifierType::SHIFT_MASK);
pub const CONTROL_ALT: gdk::ModifierType =
    gdk::ModifierType::CONTROL_MASK.union(gdk::ModifierType::ALT_MASK);

pub fn temp_directory() -> &'static tempfile::TempDir {
    static TEMP_DIRECTORY: OnceLock<tempfile::TempDir> = OnceLock::new();
    TEMP_DIRECTORY
        .get_or_init(|| tempfile::tempdir().expect("Cannot create a temporary directory."))
}

pub fn temp_file(f: &File) -> Result<gio::File, ErrorMessage> {
    let name = f.path_name();
    let stem = name.file_stem();
    let extension = name.extension().map(|extension| {
        let mut str = OsString::new();
        str.push(".");
        str.push(extension);
        str
    });

    let temp_file = tempfile::Builder::new()
        .prefix(stem.unwrap_or(OsStr::new("tmp")))
        .suffix(extension.as_deref().unwrap_or(OsStr::new(".tmp")))
        .tempfile_in(temp_directory().path())
        .map_err(|error| ErrorMessage {
            message: gettext("Cannot create a temporary file."),
            secondary_text: Some(error.to_string()),
        })?;

    let path = temp_file.into_temp_path();
    Ok(gio::File::for_path(path))
}

fn substitute_command_argument(command_template: &str, arg: &OsStr) -> OsString {
    let mut cmd = OsString::new();
    match command_template.split_once("%s") {
        Some((before, after)) => {
            cmd.push(before);
            cmd.push(arg);
            cmd.push(after);
        }
        None => {
            cmd.push(command_template);
            cmd.push(" ");
            cmd.push(arg);
        }
    }
    cmd
}

pub fn make_run_in_terminal_command(command: &OsStr) -> OsString {
    let shell = std::env::var("SHELL").unwrap_or_else(|_| "/bin/sh".to_owned());
    let arg = glib::shell_quote(substitute_command_argument(
        &format!("{shell} -c %s"),
        &glib::shell_quote(command),
    ));
    substitute_command_argument(&ProgramsOptions::instance().terminal_exec_cmd.get(), &arg)
}

pub trait SenderExt<T> {
    fn toss(&self, message: T);
}

impl<T> SenderExt<T> for async_channel::Sender<T> {
    fn toss(&self, message: T) {
        if let Err(error) = self.send_blocking(message) {
            eprintln!("Cannot send a message: {}", error);
        }
    }
}

pub trait WindowExt {
    fn set_cancel_widget(&self, cancel_widget: &impl IsA<gtk::Widget>);
}

impl<T: IsA<gtk::Window> + WidgetExt> WindowExt for T {
    fn set_cancel_widget(&self, cancel_widget: &impl IsA<gtk::Widget>) {
        let cancel_widget = cancel_widget.upcast_ref::<gtk::Widget>().clone();
        self.connect_close_request(glib::clone!(
            #[weak]
            cancel_widget,
            #[upgrade_or]
            glib::Propagation::Proceed,
            move |_| {
                // Activating won’t trigger clicked signal at this stage, so emit it explicitly.
                if let Some(button) = cancel_widget.downcast_ref::<gtk::Button>() {
                    button.emit_clicked();
                };
                glib::Propagation::Proceed
            }
        ));

        let controller = gtk::ShortcutController::new();
        controller.add_shortcut(
            gtk::Shortcut::builder()
                .trigger(&gtk::KeyvalTrigger::new(gdk::Key::Escape, NO_MOD))
                .action(&gtk::CallbackAction::new(move |_, _| {
                    cancel_widget.activate();
                    glib::Propagation::Stop
                }))
                .build(),
        );
        self.add_controller(controller);
    }
}

pub trait EntryExt {
    fn selected_region(&self) -> (i32, i32);
}

impl<T: IsA<gtk::Entry> + EditableExt + WidgetExt> EntryExt for T {
    fn selected_region(&self) -> (i32, i32) {
        // gtk::Entry selection_bound() is always identical to position(), and selection_bounds() is
        // sorted. For correct values we have to find the underlying gtk::Text field.
        let mut next_child = self.first_child();
        while let Some(child) = next_child {
            if let Some(text) = child.downcast_ref::<gtk::Text>() {
                return (text.selection_bound(), text.position());
            }
            next_child = child.next_sibling();
        }
        // We should have found gtk::Text but if we don't returning this is better than nothing.
        self.selection_bounds()
            .unwrap_or_else(|| (self.position(), self.position()))
    }
}

pub const NO_BUTTONS: &[&gtk::Button] = &[];

pub fn dialog_button_box(
    buttons_start: &[impl AsRef<gtk::Widget>],
    buttons_end: &[impl AsRef<gtk::Widget>],
) -> gtk::Widget {
    let bx = gtk::Box::builder()
        .orientation(gtk::Orientation::Horizontal)
        .spacing(6)
        .margin_top(6)
        .hexpand(true)
        .build();
    let size_group = gtk::SizeGroup::new(gtk::SizeGroupMode::Both);

    for button in buttons_start {
        let button = button.as_ref();
        bx.append(button);
        size_group.add_widget(button);
    }

    if let Some((first, rest)) = buttons_end.split_first() {
        let first = first.as_ref();
        first.set_hexpand(true);
        first.set_halign(gtk::Align::End);
        bx.append(first);
        size_group.add_widget(first);

        for button in rest {
            let button = button.as_ref();
            bx.append(button);
            size_group.add_widget(button);
        }
    }

    bx.upcast()
}

#[derive(Debug, PartialEq, Eq)]
pub struct ErrorMessage {
    pub message: String,
    pub secondary_text: Option<String>,
}

impl ErrorMessage {
    pub fn new<M: Into<String>, S: Into<String>>(message: M, secondary_text: Option<S>) -> Self {
        Self {
            message: message.into(),
            secondary_text: secondary_text.map(|s| s.into()),
        }
    }

    pub fn brief<M: Into<String>>(message: M) -> Self {
        Self {
            message: message.into(),
            secondary_text: None,
        }
    }

    pub fn with_error(message: impl Into<String>, error: &dyn std::error::Error) -> Self {
        Self {
            message: message.into(),
            secondary_text: Some(error.to_string()),
        }
    }

    pub async fn show(&self, parent: &gtk::Window) {
        let alert = gtk::AlertDialog::builder()
            .modal(true)
            .message(&self.message)
            .buttons([gettext("_Dismiss")])
            .cancel_button(0)
            .default_button(0)
            .build();
        if let Some(ref secondary_text) = self.secondary_text {
            alert.set_detail(secondary_text);
        }
        if let Err(error) = alert.choose_future(Some(parent)).await {
            eprintln!("{error}");
        }
    }
}

impl fmt::Display for ErrorMessage {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        writeln!(f, "{}", self.message)?;
        if let Some(ref secondary_text) = self.secondary_text {
            writeln!(f, "  {}", secondary_text)?;
        }
        Ok(())
    }
}

pub async fn display_help(parent_window: &gtk::Window, link_id: Option<&str>) {
    fn doc_path(base_dir: &Path, lang: &str) -> PathBuf {
        let mut path = base_dir.to_path_buf();
        path.push(lang);
        path.push("index.docbook");
        path
    }

    let (mut help_uri, link_separator) = if let Some(dir) = help_dir() {
        let lang = glib::language_names()
            .into_iter()
            .find(|lang| std::fs::exists(doc_path(&dir, lang)).is_ok_and(|exists| exists))
            .unwrap_or("C".into());
        (format!("ghelp:{}", doc_path(&dir, &lang).display()), '?')
    } else {
        (format!("help:{}", crate::config::PACKAGE), '/')
    };
    if let Some(link_id) = link_id {
        help_uri.push(link_separator);
        help_uri.push_str(link_id);
    }
    if let Err(error) = gtk::UriLauncher::new(&help_uri)
        .launch_future(Some(parent_window))
        .await
    {
        ErrorMessage::with_error(
            gettext("There was an error while opening help uri {uri}.").replace("{uri}", &help_uri),
            &error,
        )
        .show(parent_window)
        .await;
    }
}

pub fn toggle_file_name_selection(entry: &gtk::Entry) {
    let text: Vec<char> = entry.text().chars().collect();

    let base = text
        .iter()
        .enumerate()
        .rev()
        .find_map(|(index, ch)| (*ch == '/').then_some(index + 1))
        .unwrap_or_default();

    if let Some((mut beg, end)) = entry.selection_bounds() {
        let text_len = text.len() as i32;

        let ext = text
            .iter()
            .enumerate()
            .skip(base)
            .rev()
            .find_map(|(index, ch)| (*ch == '.').then_some(index as i32))
            .unwrap_or(-1);
        let base = base as i32;

        if beg == 0 && end == text_len {
            entry.select_region(base, ext);
        } else {
            if beg != base {
                beg = if beg > base { base } else { 0 };
            } else if end != ext || end == text_len {
                beg = 0;
            }

            entry.select_region(beg, -1);
        }
    } else {
        entry.select_region(base as i32, -1);
    }
}

pub fn get_modifiers_state(window: &gtk::Window) -> Option<gdk::ModifierType> {
    let gdk_window = window.surface()?;
    let display = gdk_window.display();
    let seat = display.default_seat()?;
    let keyboard = seat.keyboard()?;
    Some(keyboard.modifier_state())
}

pub async fn sleep(millis: u64) {
    glib::timeout_future(Duration::from_millis(millis)).await;
}

pub async fn pending() {
    sleep(1).await;
}

pub fn swap_list_store_items(
    store: &gio::ListStore,
    item1: &impl IsA<glib::Object>,
    item2: &impl IsA<glib::Object>,
) {
    if item1.as_ref() == item2.as_ref() {
        return;
    }
    let Some(mut position1) = store.find(item1) else {
        eprintln!("Item1 wasn't found.");
        return;
    };
    let Some(mut position2) = store.find(item2) else {
        eprintln!("Item2 wasn't found.");
        return;
    };
    if position1 > position2 {
        swap(&mut position1, &mut position2);
    }
    let mut items: Vec<_> = (position1..=position2)
        .map(|p| store.item(p).unwrap())
        .collect();
    let len = items.len();
    items.swap(0, len - 1);

    store.splice(position1, len as u32, &items);
}

pub fn size_to_string(size: u64, mode: SizeDisplayMode) -> String {
    let size_u32 = u32::try_from(size).unwrap_or(u32::MAX);
    match mode {
        SizeDisplayMode::Powered => {
            const PIBI: u64 = 1024 * 1024 * 1024 * 1024 * 1024;
            const TIBI: u64 = 1024 * 1024 * 1024 * 1024;
            const GIBI: u64 = 1024 * 1024 * 1024;
            const MIBI: u64 = 1024 * 1024;
            const KIBI: u64 = 1024;

            if size >= PIBI {
                ngettext("{} PiB", "{} PiB", size_u32)
                    .replace("{}", &format!("{:.1}", size as f64 / PIBI as f64))
            } else if size >= TIBI {
                ngettext("{} TiB", "{} TiB", size_u32)
                    .replace("{}", &format!("{:.1}", size as f64 / TIBI as f64))
            } else if size >= GIBI {
                ngettext("{} GiB", "{} GiB", size_u32)
                    .replace("{}", &format!("{:.1}", size as f64 / GIBI as f64))
            } else if size >= MIBI {
                ngettext("{} MiB", "{} MiB", size_u32)
                    .replace("{}", &format!("{:.1}", size as f64 / MIBI as f64))
            } else if size >= KIBI {
                ngettext("{} KiB", "{} KiB", size_u32)
                    .replace("{}", &format!("{:.1}", size as f64 / KIBI as f64))
            } else {
                ngettext("{} byte", "{} bytes", size_u32).replace("{}", &size.to_string())
            }
        }
        SizeDisplayMode::Grouped => {
            let mut digits: Vec<char> = size.to_string().chars().collect();
            let mut i = digits.len() as isize - 3;
            while i > 0 {
                digits.insert(i as usize, ' ');
                i -= 3;
            }
            let value: String = digits.into_iter().collect();
            ngettext("{} byte", "{} bytes", size_u32).replace("{}", &value.to_string())
        }
        SizeDisplayMode::Locale => size.to_string(), // TODO
        SizeDisplayMode::Plain => {
            ngettext("{} byte", "{} bytes", size_u32).replace("{}", &size.to_string())
        }
    }
}

pub fn nice_size(size: u64, mode: SizeDisplayMode) -> String {
    match mode {
        SizeDisplayMode::Powered if size >= 1024 => {
            format!(
                "{} ({})",
                size_to_string(size, mode),
                nice_size(size, SizeDisplayMode::Grouped)
            )
        }
        _ => size_to_string(size, mode),
    }
}

pub fn time_to_string(
    date_time: glib::DateTime,
    format: &str,
) -> Result<String, Box<dyn std::error::Error>> {
    let local = date_time.to_local()?;
    let string = local.format(format).or_else(|_| local.format("%c"))?;
    Ok(string.to_string())
}

pub fn bold(text: &str) -> String {
    format!(
        "<span weight=\"bold\">{}</span>",
        glib::markup_escape_text(text)
    )
}

pub fn attributes_bold() -> pango::AttrList {
    let attrs = pango::AttrList::new();
    attrs.insert(pango::AttrInt::new_weight(pango::Weight::Bold));
    attrs
}

pub fn grid_attach(
    parent: &impl IsA<gtk::Widget>,
    child: &impl IsA<gtk::Widget>,
    column: i32,
    row: i32,
    column_span: i32,
    row_span: i32,
) {
    child.set_parent(parent);
    if let Some(layout_child) = parent
        .layout_manager()
        .and_downcast::<gtk::GridLayout>()
        .map(|l| l.layout_child(child))
        .and_downcast::<gtk::GridLayoutChild>()
    {
        layout_child.set_column(column);
        layout_child.set_row(row);
        layout_child.set_column_span(column_span);
        layout_child.set_row_span(row_span);
    }
}

pub trait MenuBuilderExt {
    fn item(self, label: impl Into<String>, detailed_action: impl AsRef<str>) -> Self;

    fn item_param(
        self,
        label: impl Into<String>,
        action: impl AsRef<str>,
        param: impl glib::variant::ToVariant,
    ) -> Self;

    fn action(self, action: UserAction) -> Self;

    fn section(self, section: gio::Menu) -> Self;

    fn submenu(self, label: impl Into<String>, section: gio::Menu) -> Self;
}

impl MenuBuilderExt for gio::Menu {
    fn item(self, label: impl Into<String>, detailed_action: impl AsRef<str>) -> Self {
        self.append(Some(&label.into()), Some(detailed_action.as_ref()));
        self
    }

    fn item_param(
        self,
        label: impl Into<String>,
        action: impl AsRef<str>,
        param: impl glib::variant::ToVariant,
    ) -> Self {
        let item = gio::MenuItem::new(Some(&label.into()), None);
        item.set_action_and_target_value(Some(action.as_ref()), Some(&param.to_variant()));
        self.append_item(&item);
        self
    }

    fn action(self, action: UserAction) -> Self {
        self.item(action.menu_description(), action.name())
    }

    fn section(self, section: gio::Menu) -> Self {
        self.append_section(None, &section);
        self
    }

    fn submenu(self, label: impl Into<String>, section: gio::Menu) -> Self {
        self.append_submenu(Some(&label.into()), &section);
        self
    }
}

pub trait GnomeCmdFileExt {
    fn all_children(
        &self,
        attributes: &str,
        flags: gio::FileQueryInfoFlags,
        cancellable: Option<&impl IsA<gio::Cancellable>>,
    ) -> Result<Vec<gio::FileInfo>, glib::Error>;
}

impl GnomeCmdFileExt for gio::File {
    fn all_children(
        &self,
        attributes: &str,
        flags: gio::FileQueryInfoFlags,
        cancellable: Option<&impl IsA<gio::Cancellable>>,
    ) -> Result<Vec<gio::FileInfo>, glib::Error> {
        let enumerator = self.enumerate_children(attributes, flags, cancellable)?;
        let mut vec = Vec::new();
        let result = loop {
            match enumerator.next_file(cancellable) {
                Ok(Some(file_info)) => {
                    vec.push(file_info);
                }
                Ok(None) => {
                    break Ok(());
                }
                Err(error) => {
                    break Err(error);
                }
            };
        };
        let close_result = enumerator.close(cancellable);
        result?;
        match close_result {
            (true, None) => Ok(vec),
            (false, None) => Err(glib::Error::new(
                gio::IOErrorEnum::Failed,
                &gettext("Closing of a file enumerator failed"),
            )),
            (_, Some(error)) => Err(error),
        }
    }
}

/// Gtk doesn't allow changing focused row while the list isn't focused, things end up in an
/// invalid state. This type encapsulates the row selection logic, delaying focus change if
/// necessary.
pub struct ListRowSelector {
    view: gtk::ColumnView,
    focus_controller: gtk::EventControllerFocus,
    delayed_focus: Cell<Option<u32>>,
}

impl ListRowSelector {
    pub fn new(view: &gtk::ColumnView) -> Rc<Self> {
        let focus_controller = gtk::EventControllerFocus::new();
        view.add_controller(focus_controller.clone());

        let result = Rc::new(Self {
            view: view.clone(),
            focus_controller,
            delayed_focus: Cell::new(None),
        });

        let weak_ref = Rc::downgrade(&result);
        result
            .focus_controller
            .connect_contains_focus_notify(move |controller| {
                if controller.contains_focus()
                    && let Some(this) = weak_ref.upgrade()
                    && let Some(pos) = this.delayed_focus.replace(None)
                {
                    let view = this.view.clone();
                    glib::spawn_future_local(async move {
                        view.scroll_to(pos, None, gtk::ListScrollFlags::FOCUS, None);
                    });
                }
            });

        result
    }

    pub fn select_row(&self, pos: u32) {
        if pos != gtk::INVALID_LIST_POSITION {
            if self.focus_controller.contains_focus() {
                self.view.scroll_to(
                    pos,
                    None,
                    gtk::ListScrollFlags::FOCUS | gtk::ListScrollFlags::SELECT,
                    None,
                );
                self.delayed_focus.set(None);
            } else {
                self.view
                    .scroll_to(pos, None, gtk::ListScrollFlags::SELECT, None);
                self.delayed_focus.set(Some(pos));
            }
        }
    }
}

#[derive(Default)]
pub struct Max<A>(Option<A>);

impl<A> Max<A> {
    pub fn take(self) -> Option<A> {
        self.0
    }
}

impl<A: PartialOrd> Extend<A> for Max<A> {
    fn extend<T: IntoIterator<Item = A>>(&mut self, iter: T) {
        for item in iter {
            if let Some(ref mut max) = self.0 {
                if item > *max {
                    *max = item;
                }
            } else {
                self.0 = Some(item);
            }
        }
    }
}

#[allow(dead_code)] // used by unit tests
pub trait IterableEnum {
    fn iter() -> impl Iterator<Item = Self>;
}

/// Defines an enum type that can be represented as a u32 value. One of the enum variants has to
/// be marked with #[default], it will be used when converting numeric values that don't map to any
/// of the enum variants.
macro_rules! u32_enum {
    ($(#[$type_meta:meta])* $vis:vis enum $type:ident {
        $($(#[$meta:meta])* $variant:ident,)+
    }) => {
        #[derive(Debug, Copy, Clone, PartialEq, Eq, PartialOrd, Ord, Hash, Default)]
        #[derive(::gtk::glib::ValueDelegate, ::gtk::glib::Variant)]
        #[value_delegate(from = u32)]
        #[variant_enum(repr)]
        #[repr(u32)]
        $(#[$type_meta])*
        $vis enum $type {
            $($(#[$meta])* $variant,)+
        }

        #[allow(dead_code)]
        impl $type {
            pub fn all() -> impl Iterator<Item=Self> {
                $(
                    let _max_index: u32 = Self::$variant.into();
                )*
                (0..=_max_index).map(|n| Self::from(n))
            }

            pub const fn count() -> usize {
                let count = 0;
                $(
                    let count = (count + 1, Self::$variant).0;
                )*
                count
            }
        }

        impl From<$type> for u32 {
            fn from(value: $type) -> Self {
                value as Self
            }
        }

        impl From<&$type> for u32 {
            fn from(value: &$type) -> Self {
                *value as Self
            }
        }

        impl From<u32> for $type {
            fn from(value: u32) -> Self {
                match value {
                    $(v if v == u32::from($type::$variant) => $type::$variant,)+
                    _ => Default::default(),
                }
            }
        }

        impl $crate::utils::IterableEnum for $type {
            fn iter() -> impl Iterator<Item = Self> {
                Self::all()
            }
        }
    }
}

pub(crate) use u32_enum;
