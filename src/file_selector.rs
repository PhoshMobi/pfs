/*
 * Copyright 2024-2025 Phosh.mobi e.V.
 *
 * SPDX-License-Identifier: GPL-3.0-or-later
 *
 * Author: Guido Günther <agx@sigxcpu.org>
 */

//! File selector widget for Phosh.
//!
//! This module provides [`FileSelector`], a GTK4/libadwaita widget for
//! selecting files and directories. It supports opening files, saving files,
//! and selecting directories for saving multiple files.
//!
//! # Example
//!
//! ```no_run
//! use gtk::prelude::*;
//! use pfs::file_selector::{FileSelector, FileSelectorMode};
//!
//! pfs::init::init();
//!
//! let selector = FileSelector::new();
//! selector.set_mode(FileSelectorMode::OpenFile);
//! selector.set_accept_label("Open");
//! selector.present();
//! ```

use adw::{prelude::*, subclass::prelude::*};
use glib::subclass::Signal;
use glib::translate::*;
use glib::Properties;
use gtk::{gdk, gio, glib, CompositeTemplate};
use std::cell::{Cell, RefCell};
use std::sync::OnceLock;

use crate::{
    bookmarks_box::BookmarksBox,
    config::LOG_DOMAIN,
    dir_stack::DirStack,
    dir_view::DirView,
    mounts_box::MountsBox,
    path_bar::PathBar,
    places_box::PlacesBox,
    util::{self, stateful_action},
};

const ICON_SIZES: &[u32] = &[32, 48, 64, 96, 128, 256];
const ICON_SIZE_MIN: u32 = ICON_SIZES[0];
const ICON_SIZE_MAX: u32 = ICON_SIZES[ICON_SIZES.len() - 1];

/// The operation mode for a [`FileSelector`].
///
/// Determines whether the file selector is used for opening files,
/// saving a single file, or selecting a directory to save multiple files.
#[derive(Debug, Copy, Clone, Default, PartialEq, gio::glib::Enum)]
#[enum_type(name = "PfsFileSelectorMode")]
pub enum FileSelectorMode {
    /// Select one or more existing files to open.
    #[default]
    OpenFile,
    /// Save a single file (prompts for filename).
    SaveFile,
    /// Select a directory to save multiple files into.
    SaveFiles,
}

/// The sorting mode for files in a [`FileSelector`].
#[derive(Debug, Copy, Clone, Default, PartialEq, gio::glib::Enum)]
#[enum_type(name = "PfsSortMode")]
pub enum SortMode {
    /// Sort files alphabetically by display name.
    #[default]
    #[enum_value(nick = "name")]
    DisplayName = 0,
    /// Sort files by modification time (newest first when reversed).
    #[enum_value(nick = "mtime")]
    ModificationTime = 1,
}

/// Implementation details for [`FileSelector`].
pub mod imp {
    use super::*;

    #[derive(Debug, Default, CompositeTemplate, Properties)]
    #[template(resource = "/mobi/phosh/FileSelector/file-selector.ui")]
    #[properties(wrapper_type = super::FileSelector)]
    pub struct FileSelector {
        #[template_child]
        pub dir_view: TemplateChild<DirView>,

        #[template_child]
        pub bookmarks_box: TemplateChild<BookmarksBox>,

        #[template_child]
        pub places_box: TemplateChild<PlacesBox>,

        #[template_child]
        pub mounts_box: TemplateChild<MountsBox>,

        #[template_child]
        pub path_bar: TemplateChild<PathBar>,

        #[template_child]
        pub dir_stack: TemplateChild<DirStack>,

        #[template_child]
        pub accept_button: TemplateChild<gtk::Button>,

        #[template_child]
        pub window_title: TemplateChild<adw::WindowTitle>,

        #[template_child]
        pub toast_overlay: TemplateChild<adw::ToastOverlay>,

        #[template_child]
        pub bottom_sheet: TemplateChild<adw::BottomSheet>,

        #[template_child]
        pub choices_menu_button: TemplateChild<gtk::MenuButton>,

        #[template_child]
        pub search_bar: TemplateChild<gtk::SearchBar>,

        #[template_child]
        pub search_entry: TemplateChild<gtk::SearchEntry>,

        #[template_child]
        pub new_folder_entry: TemplateChild<gtk::Entry>,

        #[template_child]
        pub new_folder_msg_banner: TemplateChild<adw::Banner>,

        pub(super) choices_actions: RefCell<Option<gio::SimpleActionGroup>>,

        pub(super) settings: RefCell<Option<gio::Settings>>,

        #[property(set, get)]
        pub done: Cell<bool>,

        // Whether we have write access for the current folder
        #[property(get, set)]
        pub can_write: Cell<bool>,

        //
        // Properties mapping to the portal spec
        //
        #[property(get, set)]
        pub accept_label: RefCell<String>,

        #[property(get, set)]
        pub title: RefCell<String>,

        // Select directory instead of files
        #[property(get, set)]
        pub directory: Cell<bool>,

        // The filters
        #[property(get, set, construct)]
        pub filters: RefCell<Option<gio::ListModel>>,

        // Position in filters that is currently selected
        #[property(get, set = Self::set_current_filter, explicit_notify,
                   construct, default=gtk::INVALID_LIST_POSITION)]
        pub current_filter: Cell<u32>,

        // The current folder to open
        #[property(get, set)]
        pub current_folder: RefCell<Option<gio::File>>,

        // The file name (basename) when saving a file
        #[property(get, set = Self::set_filename)]
        pub filename: RefCell<String>,

        // Whether this is OpenFile, SaveFile or SaveFiles
        #[property(get, set = Self::set_mode, builder(FileSelectorMode::default()))]
        pub mode: RefCell<FileSelectorMode>,

        // Whether multiple files can be selected.
        #[property(get, set)]
        pub multiple: Cell<bool>,

        // The additional choices to present
        #[property(get, set = Self::set_choices, builder(glib::VariantTy::ARRAY))]
        pub choices: RefCell<Option<glib::Variant>>,

        // The user selected choices
        #[property(get = Self::get_selected_choices, builder(glib::VariantTy::ARRAY))]
        pub selected_choices: RefCell<Option<glib::Variant>>,

        //
        // Non portal props
        //

        // Whether to close the window after a selection
        #[property(get, set, construct, default = true)]
        pub close_on_done: Cell<bool>,
    }

    #[glib::object_subclass]
    impl ObjectSubclass for FileSelector {
        const NAME: &'static str = "PfsFileSelector";
        type Type = super::FileSelector;
        type ParentType = adw::Window;

        fn class_init(klass: &mut Self::Class) {
            klass.bind_template();
            klass.bind_template_callbacks();

            klass.install_action("file-selector.accept", None, move |file_selector, _, _| {
                file_selector.imp().on_accept_clicked();
            });

            klass.set_accessible_role(gtk::AccessibleRole::Group);

            klass.add_binding_action(
                gdk::Key::Escape,
                gdk::ModifierType::NO_MODIFIER_MASK,
                "window.close",
            );

            Self::add_sort_keybinding(
                klass,
                gdk::Key::N,
                gdk::ModifierType::CONTROL_MASK,
                "name",
                false,
            );
            Self::add_sort_keybinding(
                klass,
                gdk::Key::N,
                gdk::ModifierType::CONTROL_MASK | gdk::ModifierType::SHIFT_MASK,
                "name",
                true,
            );
            Self::add_sort_keybinding(
                klass,
                gdk::Key::T,
                gdk::ModifierType::CONTROL_MASK | gdk::ModifierType::SHIFT_MASK,
                "mtime",
                false,
            );
            Self::add_sort_keybinding(
                klass,
                gdk::Key::T,
                gdk::ModifierType::CONTROL_MASK,
                "mtime",
                true,
            );
        }

        fn instance_init(obj: &glib::subclass::InitializingObject<Self>) {
            obj.init_template();
        }
    }

    #[glib::derived_properties]
    impl ObjectImpl for FileSelector {
        fn constructed(&self) {
            self.parent_constructed();

            let obj = self.obj();
            obj.setup_gsettings();
            obj.setup_gactions();

            obj.bind_property("current-folder", &*obj, "can-write")
                .transform_to(|binding: &glib::Binding, folder: Option<gio::File>| {
                    let (Some(this), Some(folder)) = (binding.source(), folder) else {
                        return Some(false);
                    };

                    let attribute = gio::FILE_ATTRIBUTE_ACCESS_CAN_WRITE;
                    folder.query_info_async(
                        attribute,
                        gio::FileQueryInfoFlags::NONE,
                        glib::source::Priority::DEFAULT,
                        gio::Cancellable::NONE,
                        |result| {
                            let this = this.downcast::<super::FileSelector>().unwrap();
                            let can_write = match result {
                                Ok(file_info) => {
                                    // When the attribute doesn't exist we assume writable
                                    !file_info.has_attribute(attribute)
                                        || file_info.boolean(attribute)
                                }
                                Err(_) => false,
                            };
                            glib::g_debug!(LOG_DOMAIN, "Folder writable: {can_write}");
                            this.set_can_write(can_write);
                        },
                    );

                    Some(false)
                })
                .sync_create()
                .build();
        }

        fn signals() -> &'static [Signal] {
            static SIGNALS: OnceLock<Vec<Signal>> = OnceLock::new();
            SIGNALS.get_or_init(|| {
                vec![Signal::builder("done")
                    .param_types([bool::static_type()])
                    .build()]
            })
        }
    }

    impl WidgetImpl for FileSelector {}
    impl WindowImpl for FileSelector {}
    impl AdwWindowImpl for FileSelector {}

    #[gtk::template_callbacks]
    impl FileSelector {
        pub(super) fn send_done(&self, success: bool, close: bool) {
            let obj = self.obj();

            if !obj.done() {
                glib::g_debug!(LOG_DOMAIN, "Done, success: {success:#?}");
                obj.set_done(true);
                obj.emit_by_name::<()>("done", &[&success]);
            }

            if close && self.close_on_done.get() {
                obj.close();
            }
        }

        fn set_current_filter(&self, pos: u32) {
            let obj = self.obj();

            if obj.current_filter() == pos {
                return;
            }

            self.current_filter.replace(pos);
            obj.notify_current_filter();

            let filters = obj.filters();
            let mut filter: Option<gtk::FileFilter> = None;

            if pos != gtk::INVALID_LIST_POSITION {
                if let Some(value) = filters {
                    filter = match value.item(pos) {
                        Some(object) => object.downcast_ref::<gtk::FileFilter>().cloned(),
                        None => None,
                    }
                }
            }

            self.dir_view.set_type_filter(filter);
        }

        fn set_filename(&self, filename: String) {
            let obj = self.obj();

            if obj.filename() == filename {
                return;
            }

            // TODO: check validity

            *self.filename.borrow_mut() = filename;
            obj.notify_filename();
        }

        fn set_mode(&self, mode: FileSelectorMode) {
            let obj = self.obj();

            if *self.mode.borrow() == mode {
                return;
            }

            let directories_only = match mode {
                FileSelectorMode::OpenFile | FileSelectorMode::SaveFile => false,
                FileSelectorMode::SaveFiles => true,
            };
            obj.set_directory(directories_only);

            self.search_bar.set_key_capture_widget(None::<&gtk::Widget>);
            if mode == FileSelectorMode::OpenFile {
                self.search_bar
                    .set_key_capture_widget(Some(obj.upcast_ref::<gtk::Widget>()));
            }

            *self.mode.borrow_mut() = mode;
            obj.notify_mode();
        }

        fn set_choices_menu(&self, actions: gio::SimpleActionGroup, menu: &gio::Menu) {
            let obj = self.obj();

            obj.insert_action_group("custom-choices", Some(&actions));

            self.choices_menu_button.set_menu_model(Some(menu));
            self.choices_menu_button.set_visible(menu.n_items() > 0);

            *self.choices_actions.borrow_mut() = Some(actions);
        }

        pub fn set_choices(&self, choices: Option<glib::Variant>) {
            let actions = gio::SimpleActionGroup::new();
            let menu = gio::Menu::new();

            let Some(choices) = choices else {
                self.set_choices_menu(actions, &menu);
                *self.choices.borrow_mut() = choices;
                return;
            };

            let iter = choices.iter();
            for variant in iter {
                let Some((choice_id, label, choices_iter, selected)) =
                    <(String, String, glib::Variant, String)>::from_variant(&variant)
                else {
                    glib::g_critical!(LOG_DOMAIN, "Invalid choices format");
                    return;
                };

                if choices_iter.n_children() > 0 {
                    let submenu = gio::Menu::new();
                    let submenu_item = gio::MenuItem::new_submenu(Some(&label), &submenu);
                    menu.append_item(&submenu_item);

                    let action = gio::SimpleAction::new_stateful(
                        &choice_id,
                        Some("".to_variant().type_()),
                        &"".to_variant(),
                    );
                    actions.add_action(&action);

                    for choices_list in choices_iter.iter() {
                        let Some(choice_tuple) = <(String, String)>::from_variant(&choices_list)
                        else {
                            glib::g_critical!(LOG_DOMAIN, "Invalid choices list format");
                            return;
                        };

                        let (option_id, option_label) = choice_tuple;
                        let item = gio::MenuItem::new(
                            Some(&option_label),
                            Some(&format!("custom-choices.{choice_id}::{option_id}")),
                        );

                        submenu.append_item(&item);
                        if option_id == selected {
                            action.set_state(&option_id.to_variant());
                        }
                    }
                } else {
                    let action = gio::SimpleAction::new_stateful(
                        &choice_id,
                        None,
                        &(selected == "true").to_variant(),
                    );
                    actions.add_action(&action);
                    menu.append(Some(&label), Some(&format!("custom-choices.{choice_id}")));
                }
            }

            self.set_choices_menu(actions, &menu);
            *self.choices.borrow_mut() = Some(choices);
        }

        fn get_selected_choices(&self) -> Option<glib::Variant> {
            let action_group = self.choices_actions.borrow().clone()?;
            let action_names = action_group.list_actions();
            let mut ret: Vec<(String, String)> = Vec::new();

            for name in action_names {
                let action = action_group.lookup_action(&name).unwrap();
                let type_ = action.state_type().unwrap();
                let state = action.state().unwrap();

                if type_.as_str() == "b" {
                    let state: bool = state.get().unwrap();
                    ret.push((name.to_string(), state.to_string()));
                } else if type_.as_str() == "s" {
                    ret.push((name.to_string(), state.get().unwrap()));
                } else {
                    glib::g_critical!(LOG_DOMAIN, "Action {name:#?} has invalid format");
                }
            }
            Some(ret.to_variant())
        }

        pub(super) fn get_file_for_name(&self, filename: &str) -> Option<gio::File> {
            if filename.is_empty() {
                return None;
            }

            let cur_folder = self.obj().current_folder()?.path()?;

            Some(gio::File::for_path(cur_folder.join(filename)))
        }

        #[template_callback]
        fn on_accept_clicked(&self) {
            glib::g_debug!(LOG_DOMAIN, "Selection done");

            if self.obj().mode() == FileSelectorMode::SaveFile {
                let selected = self.obj().selected().unwrap();
                let first = selected.first().unwrap();
                let file = gio::File::for_uri(first);

                if file.query_exists(None::<&gio::Cancellable>) {
                    self.obj().confirm_overwrite(&file);
                    return;
                }
            }

            self.send_done(true, true);
        }

        #[template_callback]
        fn on_new_uri(&self, uri: &str) {
            glib::g_debug!(LOG_DOMAIN, "New uri {uri:#?}");
            self.obj().set_current_folder(gio::File::for_uri(uri));
            self.bottom_sheet.get().set_open(false);
            self.search_entry.set_text("");
        }

        #[template_callback]
        fn on_new_filename(&self, filename: String) {
            if self.obj().mode() != FileSelectorMode::SaveFile {
                return;
            }
            glib::g_debug!(LOG_DOMAIN, "New filename: {filename:#?}");
            if !filename.is_empty() {
                self.set_filename(filename);
            }
        }

        #[template_callback]
        fn on_close_requested(&self) -> bool {
            self.send_done(false, false);
            false
        }

        #[template_callback]
        fn folder_to_label(&self) -> String {
            let Some(file) = self.obj().current_folder() else {
                return "Unknown".to_string();
            };

            self.mounts_box
                .folder_to_name(&file)
                .unwrap_or(util::folder_to_name(file))
        }

        #[template_callback]
        fn folder_to_gicon(&self) -> gio::Icon {
            let Some(file) = self.obj().current_folder() else {
                return gio::ThemedIcon::new("folder-symbolic").upcast();
            };

            self.mounts_box
                .folder_to_gicon(&file)
                .unwrap_or(gio::ThemedIcon::new(util::folder_to_icon_name(file)).upcast())
        }

        #[template_callback]
        fn folder_to_bookmark_icon_name(&self) -> &str {
            let Some(file) = self.obj().current_folder() else {
                return "bookmark-outline-symbolic";
            };

            if !self.bookmarks_box.available() {
                return "bookmark-outline-symbolic";
            }

            let uri = file.uri();
            if self.bookmarks_box.is_bookmark(&uri) {
                "bookmark-filled-symbolic"
            } else {
                "bookmark-outline-symbolic"
            }
        }

        #[template_callback]
        fn on_bookmark_clicked(&self, button: &gtk::Button) {
            let Some(file) = self.obj().current_folder() else {
                return;
            };

            let uri = file.uri();
            let icon_name = if self.bookmarks_box.is_bookmark(&uri) {
                self.bookmarks_box.del_bookmark(&uri);
                "bookmark-outline-symbolic"
            } else {
                self.bookmarks_box.add_bookmark(&uri);
                "bookmark-filled-symbolic"
            };
            button.set_icon_name(icon_name);
        }

        #[template_callback]
        fn folder_to_tooltip(&self) -> String {
            let Some(file) = self.obj().current_folder() else {
                return "".to_string();
            };
            let path = file.path().unwrap_or_default();
            path.to_str().unwrap_or_default().to_string()
        }

        #[template_callback]
        fn n_items_to_visible(&self) -> bool {
            let Some(filters) = self.obj().filters() else {
                return false;
            };
            filters.n_items() > 0
        }

        #[template_callback]
        fn filters_to_menu_model(&self) -> Option<gio::MenuModel> {
            let filters = self.obj().filters()?;
            let menu = gio::Menu::new();
            let mut pos = 0;
            for item in &filters {
                let item = item.unwrap();
                let Some(filter) = item.downcast_ref::<gtk::FileFilter>() else {
                    continue;
                };
                let name = filter.name().unwrap_or("Unknown filter".into());
                let action = format!("file-selector.set-filter::{pos}");
                menu.insert(pos, Some(&name), Some(&action));
                pos += 1;
            }

            Some(menu.into())
        }

        #[template_callback]
        fn can_accept_file_or_dir(
            &self,
            _mode: FileSelectorMode,
            folder: Option<&gio::File>,
            has_selection: bool,
            text: &str,
        ) -> bool {
            if self.obj().mode() == FileSelectorMode::SaveFile {
                if text.is_empty() {
                    return false;
                }

                util::is_valid_folder(folder)
            } else {
                has_selection
            }
        }

        #[template_callback]
        fn mode_to_filename_entry(&self, mode: FileSelectorMode) -> bool {
            match mode {
                FileSelectorMode::OpenFile | FileSelectorMode::SaveFiles => false,
                FileSelectorMode::SaveFile => true,
            }
        }

        #[template_callback]
        fn on_search_changed(&self, entry: gtk::Editable) {
            let search_term = entry.text();

            self.dir_view.set_search_term(search_term);
        }

        #[template_callback]
        fn on_create_new_folder_clicked(&self, _button: gtk::Button) {
            let entry = self.new_folder_entry.get();
            let Some(file) = self.get_file_for_name(&entry.buffer().text()) else {
                return;
            };
            let dir_view = self.dir_view.get();

            // If we don't disable the monitoring before creating a subdirectory
            // then when it's created and we "enter" it (change `GtkDirectoryList:file`
            // to this new subdirectory), the `GFileMonitor` of the directory list will
            // report (correctly) that a new directory was created. Since we are now
            // inside the new directory, we will end up processing a "stale" signal.
            // With this we can avoid processing the signal and re-enable monitoring
            // after the directory creation succeeds or fails.
            dir_view.set_monitored(false);
            file.make_directory_async(
                glib::Priority::DEFAULT,
                gio::Cancellable::NONE,
                glib::clone!(
                    #[strong]
                    file,
                    #[weak(rename_to = this)]
                    self,
                    move |result| {
                        dir_view.set_monitored(true);
                        let Err(e) = result else {
                            this.obj().set_current_folder(file);
                            entry.set_text("");

                            return;
                        };

                        let banner = this.new_folder_msg_banner.get();
                        banner.set_title(&util::create_folder_error_message(&e));
                        banner.set_revealed(true);
                        entry.grab_focus_without_selecting();
                        entry.add_css_class("error");
                    }
                ),
            );
        }

        #[template_callback]
        fn folder_name_exists(&self, banner: &adw::Banner, text: &str) -> bool {
            let Some(file) = self.get_file_for_name(text) else {
                return false;
            };

            let exists = file.query_exists(gio::Cancellable::NONE);
            if exists {
                let msg = gettextrs::gettext("Folder exists");
                self.new_folder_entry.get().add_css_class("warning");
                banner.set_title(msg.as_str());
                banner.set_revealed(true);
            } else {
                self.new_folder_entry.get().set_css_classes(&[""]);
                banner.set_revealed(false);
            }

            !exists
        }

        fn add_sort_keybinding<K>(
            klass: &mut K,
            key: gdk::Key,
            mods: gdk::ModifierType,
            field: &str,
            descending: bool,
        ) where
            K: gtk::subclass::widget::WidgetClassExt,
        {
            let shortcut = gtk::Shortcut::with_arguments(
                Some(gtk::KeyvalTrigger::new(key, mods)),
                Some(gtk::NamedAction::new("file-selector.sort")),
                &glib::Variant::from((field, descending)),
            );

            klass.add_shortcut(&shortcut);
        }
    }
}

glib::wrapper! {
    pub struct FileSelector(ObjectSubclass<imp::FileSelector>)
        @extends adw::Window, gtk::Window, gtk::Widget,
        @implements gtk::Accessible, gtk::Buildable, gtk::ConstraintTarget, gtk::Native, gtk::Root, gtk::ShortcutManager;
}

impl Default for FileSelector {
    fn default() -> Self {
        glib::Object::new::<Self>()
    }
}

impl FileSelector {
    /// Creates a new `FileSelector` widget.
    ///
    /// The selector defaults to [`FileSelectorMode::OpenFile`] mode.
    /// Use [`set_mode`](Self::set_mode) to change the operation mode.
    pub fn new() -> Self {
        Self::default()
    }

    /// Creates a new [`glib::object::ObjectBuilder`] for constructing [`FileSelector`] objects.
    ///
    /// ```no_run
    /// use pfs::file_selector::FileSelector;
    ///
    /// let selector = FileSelector::builder()
    ///     .property("title", "Open File")
    ///     .property("accept-label", "Open")
    ///     .build();
    /// ```
    /// For a typed wrapper with named setter methods, see [`FileSelectorBuilder`].
    pub fn builder() -> glib::object::ObjectBuilder<'static, Self> {
        glib::Object::builder()
    }

    fn setup_gsettings(&self) {
        if !util::is_schema_installed() {
            glib::g_debug!(
                LOG_DOMAIN,
                "Not creating settings as schema is not available"
            );
            return;
        }

        let settings = gio::Settings::new("mobi.phosh.FileSelector");
        *self.imp().settings.borrow_mut() = Some(settings);
    }

    fn set_sort_mode(&self, name: &str, reversed: bool) {
        let enum_type = glib::EnumClass::with_type(SortMode::static_type()).unwrap();
        let mode = enum_type
            .value_by_nick(name)
            .expect("Invalid Sort mode {name}");

        let binding = self.imp().settings.borrow();
        if let Some(settings) = binding.as_ref() {
            let _ = settings.set_enum("sort-by", mode.value());
            let _ = settings.set_boolean("sort-reverse", reversed);
        }

        let m = unsafe { SortMode::from_glib(mode.value()) };
        self.imp().dir_view.get().set_sorting(m, reversed);
    }

    fn update_icon_size_action_sensitivity(&self) {
        let settings_binding = self.imp().settings.borrow();
        if let Some(settings) = settings_binding.as_ref() {
            let current_size = settings.uint("icon-size");
            self.action_set_enabled(
                "file-selector.increase-icon-size",
                current_size < ICON_SIZE_MAX,
            );
            self.action_set_enabled(
                "file-selector.decrease-icon-size",
                current_size > ICON_SIZE_MIN,
            );
        }
    }

    fn change_icon_size(&self, increase: bool) {
        let settings_binding = self.imp().settings.borrow();

        if let Some(settings) = settings_binding.as_ref() {
            let current_size = settings.uint("icon-size");

            let new_size = if increase {
                ICON_SIZES
                    .iter()
                    .copied()
                    .find(|s| *s > current_size)
                    .unwrap_or(ICON_SIZE_MAX)
            } else {
                ICON_SIZES
                    .iter()
                    .rev()
                    .copied()
                    .find(|s| *s < current_size)
                    .unwrap_or(ICON_SIZE_MIN)
            };

            if new_size != current_size {
                glib::g_debug!(LOG_DOMAIN, "Icon size changed to {new_size}");
                let _ = settings.set_uint("icon-size", new_size);
                self.update_icon_size_action_sensitivity();
            }
        }
    }

    fn setup_gactions(&self) {
        let actions = gio::SimpleActionGroup::new();
        stateful_action!(
            actions,
            "show-hidden-files",
            false,
            glib::clone!(
                #[weak(rename_to = this)]
                self,
                move |action, _| {
                    let state = action.state().unwrap();
                    let action_state: bool = state.get().unwrap();
                    let show_hidden = !action_state;
                    action.set_state(&show_hidden.to_variant());

                    this.imp().dir_view.get().set_show_hidden(show_hidden);
                }
            )
        );

        stateful_action!(
            actions,
            "select-multiple",
            false,
            glib::clone!(
                #[weak(rename_to = this)]
                self,
                move |action, _| {
                    let state = action.state().unwrap();
                    let action_state: bool = state.get().unwrap();
                    let select_multiple = !action_state;
                    action.set_state(&select_multiple.to_variant());

                    this.imp().dir_view.get().set_multiple(select_multiple);
                }
            )
        );

        let binding = self.imp().settings.borrow();
        let (sort_by_value, reversed) = if let Some(settings) = binding.as_ref() {
            let sort_by_value = settings.enum_("sort-by");
            let reversed = settings.boolean("sort-reverse");
            (sort_by_value, reversed)
        } else {
            (0, false)
        };

        let enum_type = glib::EnumClass::with_type(SortMode::static_type()).unwrap();
        let mode_name = enum_type.value(sort_by_value).unwrap().nick();
        let sort_by = (mode_name, reversed);
        stateful_action!(
            actions,
            "sort",
            Some(sort_by.to_variant().type_()),
            sort_by,
            glib::clone!(
                #[weak(rename_to = this)]
                self,
                move |action, param| {
                    let param = param.unwrap();
                    let new_state: (String, bool) = param.get().unwrap();
                    let (what, reversed) = new_state;

                    this.set_sort_mode(&what, reversed);
                    action.set_state(&(what, reversed).to_variant());
                }
            )
        );
        self.set_sort_mode(mode_name, reversed);

        let pos = self.imp().current_filter.get().to_string();
        stateful_action!(
            actions,
            "set-filter",
            Some("".to_variant().type_()),
            pos,
            glib::clone!(
                #[weak(rename_to = this)]
                self,
                move |action, param| {
                    let param = param.unwrap();
                    let new_pos: String = param.get().unwrap();

                    action.set_state(&new_pos.to_variant());
                    let pos = new_pos.parse::<u32>().unwrap();
                    this.set_current_filter(pos);
                }
            )
        );

        self.insert_action_group("file-selector", Some(&actions));

        let select_multiple_action = actions.lookup_action("select-multiple").unwrap();
        self.bind_property("multiple", &select_multiple_action, "enabled")
            .sync_create()
            .build();
        self.imp().dir_view.set_multiple(false);

        // Keep `current-filter` in sync with action
        let filter_action = actions.lookup_action("set-filter").unwrap();
        self.bind_property("current-filter", &filter_action, "state")
            .sync_create()
            .bidirectional()
            .transform_to(|_, pos: u32| Some(pos.to_string().to_variant()))
            .transform_from(|_, state: glib::Variant| {
                let state: String = state.get().unwrap();
                Some(state.parse::<u32>().unwrap())
            })
            .build();

        // Control icon-size actions
        for (name, inc) in [("increase-icon-size", true), ("decrease-icon-size", false)] {
            stateful_action!(
                actions,
                name,
                false,
                glib::clone!(
                    #[weak(rename_to = this)]
                    self,
                    move |_, _| this.change_icon_size(inc)
                )
            );
        }

        self.update_icon_size_action_sensitivity();
    }

    pub(crate) fn new_folder_dialog(&self) {
        let entry = gtk::Entry::builder()
            .placeholder_text(gettextrs::gettext("Enter folder name…"))
            .activates_default(true)
            .build();

        let dialog = adw::AlertDialog::builder()
            .heading(gettextrs::gettext("New folder"))
            .extra_child(&entry)
            .close_response("cancel")
            .default_response("create")
            .build();

        dialog.add_response("cancel", &gettextrs::gettext("Cancel"));
        dialog.add_response("create", &gettextrs::gettext("_Create"));
        dialog.set_response_appearance("create", adw::ResponseAppearance::Suggested);
        dialog.set_response_enabled("create", false);

        entry.connect_changed(glib::clone!(
            #[weak(rename_to = this)]
            self,
            #[weak]
            dialog,
            move |entry| {
                let exists = this
                    .imp()
                    .get_file_for_name(&entry.text())
                    .map(|file| file.query_exists(gio::Cancellable::NONE));

                if exists == Some(true) {
                    entry.add_css_class("warning");
                    dialog.set_body(&gettextrs::gettext("Folder exists"));
                } else {
                    entry.remove_css_class("warning");
                    dialog.set_body("");
                }
                dialog.set_response_enabled("create", exists == Some(false));
            }
        ));

        dialog.choose(
            Some(self),
            None::<&gio::Cancellable>,
            glib::clone!(
                #[weak(rename_to = this)]
                self,
                move |response| {
                    if response == "create" {
                        this.create_folder(&entry.text());
                    }
                }
            ),
        );
    }

    fn create_folder(&self, name: &str) {
        let Some(file) = self.imp().get_file_for_name(name) else {
            return;
        };

        glib::g_debug!(LOG_DOMAIN, "Creating folder {}", file.uri());
        file.make_directory_async(
            glib::Priority::DEFAULT,
            gio::Cancellable::NONE,
            glib::clone!(
                #[weak(rename_to = this)]
                self,
                move |result| {
                    let Err(e) = result else {
                        return;
                    };

                    glib::g_warning!(LOG_DOMAIN, "Failed to create folder: {e}");
                    let toast = adw::Toast::builder()
                        .title(util::create_folder_error_message(&e))
                        .timeout(2)
                        .build();
                    this.show_toast(toast);
                }
            ),
        );
    }

    fn confirm_overwrite(&self, file: &gio::File) {
        let basename = file.basename().unwrap();
        let dirname = file.parent().unwrap().path().unwrap();
        let body = gettextrs::gettext("Overwrite existing file {} in {}?")
            .replacen("{}", basename.to_str().unwrap(), 1)
            .replacen("{}", dirname.to_str().unwrap(), 1);

        let dialog = adw::AlertDialog::builder()
            .title(gettextrs::gettext("Replace existing file?"))
            .body(&body)
            .close_response("cancel")
            .default_response("cancel")
            .build();

        dialog.add_response("cancel", &gettextrs::gettext("Cancel"));
        dialog.add_response("replace", &gettextrs::gettext("_Replace"));
        dialog.set_response_appearance("replace", adw::ResponseAppearance::Destructive);

        dialog.choose(
            Some(self),
            None::<&gio::Cancellable>,
            glib::clone!(
                #[weak(rename_to = this)]
                self,
                move |response| {
                    if response == "replace" {
                        this.imp().send_done(true, true);
                    }
                }
            ),
        );
    }

    /// Returns the URIs of the selected files.
    ///
    /// In [`FileSelectorMode::OpenFile`] mode, returns the URIs of the selected files.
    /// In [`FileSelectorMode::SaveFile`] mode, returns exactly one URI of the file to save
    /// (constructed from `current-folder` and `filename`).
    /// In [`FileSelectorMode::SaveFiles`] mode, returns URIs (one per file) to save.
    ///
    /// Returns `None` if no selection has been made.
    pub fn selected(&self) -> Option<Vec<String>> {
        let items = self.imp().dir_view.get().selected();

        if self.mode() == FileSelectorMode::SaveFile {
            let path = self.current_folder().unwrap().path().unwrap();
            let file = gio::File::for_path(path.join(self.filename()));

            Some(vec![file.uri().to_string()])
        } else {
            items
        }
    }

    /// Sets the current directory from a path string.
    ///
    /// This is a convenience method that creates a [`gio::File`] from the path
    /// and calls [`set_current_folder`](Self::set_current_folder).
    pub fn set_current_directory(&self, directory: String) {
        let file = gio::File::for_path(directory);

        self.set_current_folder(file);
    }

    /// Programmatically selects a file in the current directory view.
    ///
    /// The file must be in the currently displayed directory.
    pub fn select_item(&self, item: &gio::File) {
        self.imp().dir_view.select_item(item);
    }

    /// Displays a toast notification in the file selector.
    pub fn show_toast(&self, toast: adw::Toast) {
        self.imp().toast_overlay.add_toast(toast);
    }

    pub fn is_bookmarks_available(&self) -> bool {
        self.imp().bookmarks_box.available()
    }

    pub fn add_bookmark(&self, uri: &str) {
        self.imp().bookmarks_box.add_bookmark(uri);
    }

    pub fn del_bookmark(&self, uri: &str) {
        self.imp().bookmarks_box.del_bookmark(uri);
    }

    pub fn is_bookmark(&self, uri: &str) -> bool {
        self.imp().bookmarks_box.is_bookmark(uri)
    }

    /// Whether the user switched the directory view to multiple selection.
    pub(crate) fn selecting_multiple(&self) -> bool {
        self.imp().dir_view.multiple()
    }

    /// close-on-done currently indicates portal mode
    pub fn is_file_manager(&self) -> bool {
        !self.close_on_done()
    }
}

/// A [builder-pattern] type to construct [`FileSelector`] objects.
///
/// Provides typed, named setters for [`FileSelector`]'s construction-time
/// properties.
///
/// ```no_run
/// use gtk::gio;
/// use pfs::file_selector::FileSelectorBuilder;
///
/// let folder = gio::File::for_path("/home/user/Documents");
/// let selector = FileSelectorBuilder::new()
///     .title("Open File")
///     .accept_label("Open")
///     .current_folder(folder)
///     .build();
/// ```
pub struct FileSelectorBuilder {
    builder: glib::object::ObjectBuilder<'static, FileSelector>,
}

impl Default for FileSelectorBuilder {
    fn default() -> Self {
        Self::new()
    }
}

impl FileSelectorBuilder {
    /// Creates a new [`FileSelectorBuilder`].
    pub fn new() -> Self {
        Self {
            builder: FileSelector::builder(),
        }
    }

    /// Sets the `title` property used as the window title of the selector.
    pub fn title(mut self, title: &str) -> Self {
        self.builder = self.builder.property("title", title);
        self
    }

    /// Sets the `accept-label` property shown on the accept button (e.g. `"Open"` or `"Save"`).
    pub fn accept_label(mut self, label: &str) -> Self {
        self.builder = self.builder.property("accept-label", label);
        self
    }

    /// Sets the `directory` property.
    ///
    /// When `true`, the selector picks a directory instead of files.
    pub fn directory(mut self, is_dir: bool) -> Self {
        self.builder = self.builder.property("directory", is_dir);
        self
    }

    /// Sets the `filters` property, a [`gio::ListModel`] of
    /// [`gtk::FileFilter`]s to filter the visible files by.
    pub fn filters(mut self, filters: gio::ListModel) -> Self {
        self.builder = self.builder.property("filters", filters);
        self
    }

    /// Sets the `current-filter` property to the position (within
    /// [`filters`](Self::filters)) of the filter that should be active
    /// initially.
    pub fn current_filter(mut self, filter: u32) -> Self {
        self.builder = self.builder.property("current-filter", filter);
        self
    }

    /// Sets the `current-folder` property, the folder the selector displays
    /// initially.
    pub fn current_folder(mut self, folder: gio::File) -> Self {
        self.builder = self.builder.property("current-folder", folder);
        self
    }

    /// Sets the `filename` property, the suggested basename when saving a file.
    pub fn filename(mut self, filename: &str) -> Self {
        self.builder = self.builder.property("filename", filename);
        self
    }

    /// Sets the `choices` property, a [`struct@glib::Variant`] of additional
    /// choices (toggles or combo boxes) presented in the selector's options
    /// menu.
    pub fn choices(mut self, choices: glib::Variant) -> Self {
        self.builder = self.builder.property("choices", choices);
        self
    }

    /// Sets the `close-on-done` property.
    ///
    /// When `true` (the default), the window is closed automatically after the
    /// user accepts the selection. Cancellation always closes the window
    /// regardless of this property.
    pub fn close_on_done(mut self, close_on_done: bool) -> Self {
        self.builder = self.builder.property("close-on-done", close_on_done);
        self
    }

    /// Sets the `multiple` property.
    ///
    /// Setting it to `true` allows selecting multiple files. Defaults to `false`.
    pub fn multiple(mut self, multiple: bool) -> Self {
        self.builder = self.builder.property("multiple", multiple);
        self
    }

    /// Build the [`FileSelector`].
    pub fn build(self) -> FileSelector {
        self.builder.build()
    }
}

// C bindings:

pub type PfsFileSelector = <imp::FileSelector as ObjectSubclass>::Instance;

use glib::ffi::GType;
#[no_mangle]
pub extern "C" fn pfs_file_selector_get_type() -> GType {
    <FileSelector as StaticType>::static_type().into_glib()
}

#[allow(clippy::missing_safety_doc)]
#[no_mangle]
pub unsafe extern "C" fn pfs_file_selector_new() -> *mut PfsFileSelector {
    FileSelector::new().into_glib_ptr()
}

#[allow(clippy::missing_safety_doc)]
#[no_mangle]
pub unsafe extern "C" fn pfs_file_selector_set_current_directory(
    fs: *mut PfsFileSelector,
    directory: *const std::ffi::c_char,
) {
    let obj = FileSelector::from_glib_ptr_borrow(&fs);
    let dir: Borrowed<glib::GString> = from_glib_borrow(directory);

    obj.set_current_directory(dir.to_string());
}

#[allow(clippy::missing_safety_doc)]
#[no_mangle]
pub unsafe extern "C" fn pfs_file_selector_set_accept_label(
    fs: *mut PfsFileSelector,
    accept_label: *const std::ffi::c_char,
) {
    let obj = FileSelector::from_glib_ptr_borrow(&fs);
    let label: Borrowed<glib::GString> = from_glib_borrow(accept_label);

    obj.set_accept_label(label.to_string());
}

#[allow(clippy::missing_safety_doc)]
#[no_mangle]
pub unsafe extern "C" fn pfs_file_selector_get_selected(
    fs: *mut PfsFileSelector,
) -> *const *mut std::ffi::c_char {
    let obj = FileSelector::from_glib_ptr_borrow(&fs);
    let strv: glib::StrV = obj.selected().unwrap().into();

    strv.into_raw()
}

#[allow(clippy::missing_safety_doc)]
#[no_mangle]
pub unsafe extern "C" fn pfs_file_selector_set_mode(fs: *mut PfsFileSelector, mode: i32) {
    let mode = FileSelectorMode::from_glib(mode);
    let obj = FileSelector::from_glib_ptr_borrow(&fs);

    obj.set_mode(mode);
}

#[allow(clippy::missing_safety_doc)]
#[no_mangle]
pub unsafe extern "C" fn pfs_file_selector_set_filename(
    fs: *mut PfsFileSelector,
    filename: *const std::ffi::c_char,
) {
    let obj = FileSelector::from_glib_ptr_borrow(&fs);
    let name: Borrowed<glib::GString> = from_glib_borrow(filename);

    if filename.is_null() {
        obj.set_filename("");
    } else {
        obj.set_filename(name.to_string());
    }
}
