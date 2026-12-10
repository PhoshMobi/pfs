/*
 * Copyright 2024-2025 Phosh.mobi e.V.
 *
 * SPDX-License-Identifier: GPL-3.0-or-later
 *
 * Author: Guido Günther <agx@sigxcpu.org>
 */

use adw::prelude::*;
use adw::subclass::prelude::*;
use glib::subclass::Signal;
use glib::Properties;
use gtk::{gio, glib, CompositeTemplate};
use std::cell::{Cell, RefCell};
use std::cmp::Ordering;
use std::collections::HashMap;
use std::sync::OnceLock;

use crate::{config::LOG_DOMAIN, file_selector::SortMode, grid_item::GridItem, util};

#[derive(Debug, Copy, Clone, Default, PartialEq, gio::glib::Enum)]
#[enum_type(name = "PfsDirViewThumbnailMode")]
pub enum ThumbnailMode {
    #[default]
    Never,
    Local,
}

#[derive(Debug, Copy, Clone, Default, PartialEq, gio::glib::Enum)]
#[enum_type(name = "PfsDirViewDisplayMode")]
pub enum DisplayMode {
    #[default]
    Content, // folder content is displayed
    Search,  // search results are displayed
    Loading, // folder content is loading
}

// Used to create thumbnails, optional, so any code using it should be fail-safe.
const THUMBNAILER_NAME: &str = "mobi.phosh.Thumbnailer";
const THUMBNAILER_PATH: &str = "/mobi/phosh/Thumbnailer";
const THUMBNAILER_IFACE: &str = "mobi.phosh.Thumbnailer";

// We will store the files without thumbnail in a map.
// Once we get no more files for these seconds, then we will send them for thumbnailing.
const THUMBNAILS_DEBOUNCE_SECS: u32 = 1;

mod imp {
    use super::*;

    #[derive(Debug, Default, CompositeTemplate, Properties)]
    #[template(resource = "/mobi/phosh/FileSelector/dir-view.ui")]
    #[properties(wrapper_type = super::DirView)]
    pub struct DirView {
        #[template_child]
        pub grid_view: TemplateChild<gtk::GridView>,

        #[template_child]
        pub view_stack: TemplateChild<gtk::Stack>,

        #[template_child]
        pub directory_list: TemplateChild<gtk::DirectoryList>,

        #[template_child]
        pub sorted_list: TemplateChild<gtk::SortListModel>,

        #[template_child]
        pub filtered_list: TemplateChild<gtk::FilterListModel>,

        #[template_child]
        pub item_factory: TemplateChild<gtk::SignalListItemFactory>,

        // The folder to display
        #[property(get, set = Self::set_folder, explicit_notify)]
        folder: RefCell<Option<gio::File>>,

        // `true` if there's a selected item
        #[property(get, explicit_notify)]
        pub(super) has_selection: Cell<bool>,

        #[property(get, builder(DisplayMode::default()))]
        pub display_mode: Cell<DisplayMode>,

        // The current search term (if any)
        #[property(get, set = Self::set_search_term, explicit_notify)]
        pub(super) search_term: RefCell<Option<String>>,

        // Icon size of the items in the grid view
        #[property(get, set)]
        icon_size: Cell<u32>,

        // What to sort for
        #[property(get, set = Self::set_sort_mode, builder(SortMode::default()))]
        pub sort_mode: RefCell<SortMode>,

        // Whether sort is reversed
        #[property(get, set = Self::set_reversed, explicit_notify)]
        pub(super) reversed: Cell<bool>,

        // Whether to sort directories before files
        #[property(get, set)]
        pub(super) directories_first: Cell<bool>,

        // Whether to show hidden files
        #[property(get, set, set = Self::set_show_hidden, explicit_notify)]
        pub(super) show_hidden: Cell<bool>,

        // Whether to select a directory rather than a file
        #[property(get, set = Self::set_directories_only, explicit_notify)]
        pub(super) directories_only: Cell<bool>,

        // Whether multiple files can be selected.
        #[property(get, set = Self::set_multiple, explicit_notify)]
        pub(super) multiple: Cell<bool>,

        // The current filter type filter
        #[property(get, set = Self::set_type_filter, construct, nullable, explicit_notify)]
        pub(super) type_filter: RefCell<Option<gtk::FileFilter>>,

        // The current filter type filter plus directories
        #[property(get, set = Self::set_type_filter, nullable, explicit_notify)]
        pub(super) real_filter: RefCell<Option<gtk::FileFilter>>,

        // Whether to show thumbnails
        #[property(get, set, builder(ThumbnailMode::default()))]
        pub thumbnail_mode: RefCell<ThumbnailMode>,

        pub selection_model: RefCell<Option<gtk::SelectionModel>>,
        pub cancellable: RefCell<gio::Cancellable>,
        pub debounce_id: RefCell<Option<glib::SourceId>>,
        pub no_thumbnails: RefCell<HashMap<String, GridItem>>,
        pub thumbnailer_proxy: RefCell<Option<gio::DBusProxy>>,

        pub select_item_id: RefCell<Option<glib::SignalHandlerId>>,
    }

    #[glib::object_subclass]
    impl ObjectSubclass for DirView {
        const NAME: &'static str = "PfsDirView";
        type Type = super::DirView;
        type ParentType = adw::Bin;

        fn class_init(klass: &mut Self::Class) {
            klass.bind_template();
            klass.bind_template_instance_callbacks();

            klass.set_accessible_role(gtk::AccessibleRole::Group);
        }

        fn instance_init(obj: &glib::subclass::InitializingObject<Self>) {
            obj.init_template();
        }
    }

    impl DirView {
        // r/o property
        pub(super) fn set_has_selection(&self, has_selection: bool) {
            if has_selection == self.has_selection.get() {
                return;
            }

            self.has_selection.replace(has_selection);
            self.obj().notify_has_selection();
        }

        fn update_directory_selection(&self) {
            // In directory selection mode we have a selection whenever
            // we're in a valid dir (e.g. not in recent:///
            if !self.directories_only.get() {
                return;
            }

            let has_selection = util::is_valid_folder(self.folder.borrow().as_ref());
            self.set_has_selection(has_selection);
        }

        fn update_has_selection(&self) {
            // In directory selection mode `update_directory_selection` decides
            if self.directories_only.get() {
                return;
            }

            let Some(model) = self.selection_model.borrow().clone() else {
                return;
            };
            self.set_has_selection(!model.selection().is_empty());
        }

        fn set_folder(&self, folder: Option<gio::File>) {
            let obj = self.obj();
            let oldfolder = self.folder.borrow().clone();

            if folder.is_none() {
                return;
            }

            let folder = folder.unwrap();
            if oldfolder.is_some() && folder.equal(&oldfolder.unwrap()) {
                return;
            }

            let uri = folder.uri();
            glib::g_debug!(LOG_DOMAIN, "Loading folder for {uri:#?}");

            self.no_thumbnails.borrow_mut().clear();

            *self.folder.borrow_mut() = Some(folder);
            obj.notify_folder();

            self.update_directory_selection();
        }

        fn set_show_hidden(&self, show_hidden: bool) {
            let obj = self.obj();

            if self.show_hidden.get() == show_hidden {
                return;
            }

            glib::g_debug!(LOG_DOMAIN, "show_hidden {show_hidden:#?}");

            self.show_hidden.replace(show_hidden);
            obj.notify_show_hidden();

            // Refilter
            let filter = self.filtered_list.filter().unwrap();
            let strict = if show_hidden {
                gtk::FilterChange::LessStrict
            } else {
                gtk::FilterChange::MoreStrict
            };
            filter.emit_by_name::<()>("changed", &[&strict]);
        }

        fn set_sort_mode(&self, mode: SortMode) {
            if *self.sort_mode.borrow() == mode {
                return;
            }

            let reversed = self.reversed.get();
            self.obj().set_sorting(mode, reversed);
        }

        fn set_reversed(&self, reversed: bool) {
            if self.reversed.get() == reversed {
                return;
            }

            let mode = *self.sort_mode.borrow();
            self.obj().set_sorting(mode, reversed);
        }

        fn set_directories_only(&self, directories_only: bool) {
            let obj = self.obj();

            if self.directories_only.get() == directories_only {
                return;
            }

            glib::g_debug!(LOG_DOMAIN, "directories_only {directories_only:#?}");

            self.directories_only.replace(directories_only);

            // Refilter
            let filter = self.filtered_list.filter().unwrap();
            let strict = if directories_only {
                gtk::FilterChange::MoreStrict
            } else {
                gtk::FilterChange::LessStrict
            };
            filter.emit_by_name::<()>("changed", &[&strict]);

            obj.notify_directories_only();
            self.update_directory_selection();
        }

        fn set_multiple(&self, multiple: bool) {
            let obj = self.obj();

            if self.selection_model.borrow().is_some() && self.multiple.get() == multiple {
                return;
            }

            glib::g_debug!(LOG_DOMAIN, "Multiple changed to {multiple}");
            self.multiple.set(multiple);

            let vadjustment = self.grid_view.vadjustment();
            let scroll_value = vadjustment.as_ref().map_or(0.0, |adj| adj.value());

            let selection_model: gtk::SelectionModel = if multiple {
                gtk::MultiSelection::new(Some(self.sorted_list.get())).into()
            } else {
                gtk::SingleSelection::builder()
                    .model(&self.sorted_list.get())
                    .autoselect(false)
                    .build()
                    .into()
            };

            selection_model.connect_selection_changed(glib::clone!(
                #[weak(rename_to = this)]
                self,
                move |_, position, n_items| this.obj().on_selection_changed(position, n_items)
            ));

            // Removing selected items doesn't emit `selection-changed`
            selection_model.connect_items_changed(glib::clone!(
                #[weak(rename_to = this)]
                self,
                move |_, _, removed, _| {
                    if removed > 0 {
                        this.update_has_selection();
                    }
                }
            ));

            *self.selection_model.borrow_mut() = Some(selection_model);

            let binding = self.selection_model.borrow();
            self.grid_view.set_model(binding.as_ref());

            // Gtk's GridView resets the scroll position on model change in the next layout
            // phase so we need to restore one frame later.
            if let Some(vadjustment) = vadjustment.filter(|_| scroll_value > 0.0) {
                let ticks = Cell::new(0);
                self.grid_view.add_tick_callback(move |_, _| {
                    ticks.set(ticks.get() + 1);
                    if ticks.get() < 2 {
                        return glib::ControlFlow::Continue;
                    }
                    vadjustment.set_value(scroll_value);
                    glib::ControlFlow::Break
                });
            }

            obj.notify_multiple();
        }

        fn set_type_filter(&self, type_filter: Option<gtk::FileFilter>) {
            let obj = self.obj();

            if *self.type_filter.borrow() == type_filter {
                return;
            }

            // Ensure directories are always included in the filter so users can browse
            // through them. We don't modify the passed in filter as the user might read
            // it back
            if type_filter.is_some() {
                let filter = type_filter.clone().unwrap();
                let real_filter = gtk::FileFilter::from_gvariant(&filter.to_gvariant());
                real_filter.add_mime_type("inode/directory");

                let name = real_filter.name().unwrap_or_default();
                glib::g_debug!(LOG_DOMAIN, "Setting file filter to {name:#?}");
                *self.real_filter.borrow_mut() = Some(real_filter);
            } else {
                *self.real_filter.borrow_mut() = None;
                glib::g_debug!(LOG_DOMAIN, "Setting file filter to None");
            }

            *self.type_filter.borrow_mut() = type_filter;
            obj.notify_type_filter();
            obj.notify_real_filter();
        }

        fn set_search_term(&self, search_term: Option<String>) {
            let strict;
            let obj = self.obj();
            let mut new_term: Option<String> = None;

            {
                if let Some(term) = &search_term {
                    new_term = Some(term.trim().to_lowercase());
                }

                // old_term only borrowed in this block
                let old_term = self.search_term.borrow();
                if *old_term == new_term {
                    return;
                }

                #[allow(clippy::unnecessary_unwrap)]
                if old_term.is_none() || new_term.is_none() {
                    strict = gtk::FilterChange::Different;
                } else if old_term
                    .as_ref()
                    .unwrap()
                    .starts_with(new_term.as_ref().unwrap())
                {
                    strict = gtk::FilterChange::LessStrict;
                } else if new_term
                    .as_ref()
                    .unwrap()
                    .starts_with(old_term.as_ref().unwrap())
                {
                    strict = gtk::FilterChange::MoreStrict;
                } else {
                    strict = gtk::FilterChange::Different;
                }
            }

            let mode = if new_term.is_some() && !new_term.as_ref().unwrap().is_empty() {
                DisplayMode::Search
            } else {
                DisplayMode::Content
            };
            if self.display_mode.get() != mode {
                self.display_mode.replace(mode);
                obj.notify_display_mode();
            }

            *self.search_term.borrow_mut() = new_term;

            let filter = self.filtered_list.filter().unwrap();
            filter.emit_by_name::<()>("changed", &[&strict]);
            obj.notify_search_term();
        }

        fn on_thumbnail_files_ready(
            &self,
            result: std::result::Result<glib::Variant, glib::Error>,
        ) {
            if result.is_ok() {
                return;
            }

            let error = result.err().unwrap();
            if let Some(dbus_error) = error.kind::<gio::DBusError>() {
                if dbus_error != gio::DBusError::ServiceUnknown {
                    glib::g_warning!(LOG_DOMAIN, "ThumbnailFiles failed: {error}");
                }
            }
        }

        pub fn send_for_thumbnailing(&self) {
            let proxy = self.thumbnailer_proxy.borrow();
            let Some(ref proxy) = *proxy else {
                return;
            };

            let files: Vec<String> = self.no_thumbnails.borrow().keys().cloned().collect();
            let options: HashMap<&str, glib::Variant> = HashMap::new();
            let params = (files, options).to_variant();
            proxy.call(
                "ThumbnailFiles",
                Some(&params),
                gio::DBusCallFlags::NONE,
                -1,
                Some(&*self.cancellable.borrow()),
                glib::clone!(
                    #[weak(rename_to = this)]
                    self,
                    move |result: std::result::Result<glib::Variant, glib::Error>| this
                        .on_thumbnail_files_ready(result)
                ),
            );
        }

        fn on_thumbnailing_done(&self, params: glib::Variant) {
            let (thumbnails, _options) = <(
                HashMap<String, glib::Variant>,
                HashMap<String, glib::Variant>,
            )>::from_variant(&params)
            .unwrap_or_default();
            let mut no_thumbnails = self.no_thumbnails.borrow_mut();

            for (file_uri, value_var) in &thumbnails {
                if let Some(item) = no_thumbnails.remove(file_uri) {
                    if let Some(path) = String::from_variant(value_var) {
                        item.set_thumbnail(path);
                    }
                }
            }
        }

        fn on_proxy_ready(&self, result: std::result::Result<gio::DBusProxy, glib::Error>) {
            match result {
                Ok(proxy) => {
                    proxy.connect_closure(
                        "g-signal::ThumbnailingDone",
                        false,
                        glib::closure_local!(
                            #[weak(rename_to = this)]
                            self,
                            move |_: &gio::DBusProxy,
                                  _: String,
                                  _: String,
                                  params: glib::Variant| this
                                .on_thumbnailing_done(params)
                        ),
                    );
                    *self.thumbnailer_proxy.borrow_mut() = Some(proxy);
                }
                Err(error) => {
                    glib::g_message!(LOG_DOMAIN, "Failed to load thumbnailer: {error}");
                }
            }
        }
    }

    #[glib::derived_properties]
    impl ObjectImpl for DirView {
        fn constructed(&self) {
            self.parent_constructed();
            let obj = self.obj();

            *self.cancellable.borrow_mut() = gio::Cancellable::new();

            gio::DBusProxy::for_bus(
                gio::BusType::Session,
                gio::DBusProxyFlags::NONE,
                None,
                THUMBNAILER_NAME,
                THUMBNAILER_PATH,
                THUMBNAILER_IFACE,
                Some(&*self.cancellable.borrow()),
                glib::clone!(
                    #[weak(rename_to = this)]
                    self,
                    move |result: std::result::Result<gio::DBusProxy, glib::Error>| this
                        .on_proxy_ready(result)
                ),
            );

            obj.setup_gsettings();
            obj.set_directories_first(true);
            obj.setup_sort_and_filter();
            obj.on_n_items_changed();

            obj.bind_property("folder", &self.directory_list.get(), "file")
                .sync_create()
                .build();
        }

        fn dispose(&self) {
            self.cancellable.borrow().cancel();
        }

        fn signals() -> &'static [Signal] {
            static SIGNALS: OnceLock<Vec<Signal>> = OnceLock::new();
            SIGNALS.get_or_init(|| {
                vec![
                    Signal::builder("new-uri")
                        .param_types([String::static_type()])
                        .build(),
                    // The UI should consider updating the displayed
                    // filename
                    Signal::builder("new-filename")
                        .param_types([String::static_type()])
                        .build(),
                ]
            })
        }
    }

    impl WidgetImpl for DirView {}
    impl BinImpl for DirView {}
}

glib::wrapper! {
    pub struct DirView(ObjectSubclass<imp::DirView>)
        @extends adw::Bin, gtk::Widget,
        @implements gtk::Accessible, gtk::Buildable, gtk::ConstraintTarget;
}

impl Default for DirView {
    fn default() -> Self {
        glib::Object::new::<Self>()
    }
}

#[gtk::template_callbacks]
impl DirView {
    pub fn new() -> Self {
        Self::default()
    }

    fn is_directory(&self, fileinfo: &gio::FileInfo) -> bool {
        let content_type = fileinfo.content_type().unwrap_or_default();

        if content_type == "inode/directory" {
            return true;
        }
        false
    }

    fn on_item_released(&self, list_item: gtk::ListItem, gesture: &gtk::GestureClick) {
        let binding = self.imp().selection_model.borrow();
        let model = binding.as_ref().unwrap();

        let position = list_item.position();
        let selected = model.is_selected(position);
        glib::g_debug!(
            LOG_DOMAIN,
            "Item at position {position} is selected: {selected}"
        );

        if selected {
            model.unselect_item(position);
        } else {
            model.select_item(position, false);
        }

        gesture.set_state(gtk::EventSequenceState::Claimed);
    }

    #[template_callback]
    fn on_item_setup(&self, object: glib::Object) {
        let list_item = object.downcast_ref::<gtk::ListItem>().unwrap();
        let grid_item = GridItem::new();

        self.bind_property("icon-size", &grid_item, "icon-size")
            .sync_create()
            .build();

        self.bind_property("thumbnail-mode", &grid_item, "thumbnail-mode")
            .sync_create()
            .build();

        let gesture = gtk::GestureClick::new();
        gesture.connect_released(glib::clone!(
            #[weak(rename_to=this)]
            self,
            #[weak]
            list_item,
            move |gesture, _, _, _| this.on_item_released(list_item, gesture)
        ));
        grid_item.add_controller(gesture);

        list_item.set_child(Some(&grid_item));
    }

    #[template_callback]
    fn on_item_bind(&self, object: glib::Object) {
        let list_item = object.downcast_ref::<gtk::ListItem>().unwrap();
        let item = list_item.item().unwrap();
        let info = item.downcast_ref::<gio::FileInfo>().unwrap();

        let widget = list_item.child().unwrap();
        let grid_item = widget.downcast_ref::<GridItem>().unwrap();

        grid_item.set_fileinfo(info);

        if info.boolean(gio::FILE_ATTRIBUTE_THUMBNAIL_IS_VALID)
            || self.thumbnail_mode() == ThumbnailMode::Never
        {
            return;
        }

        let imp = self.imp();

        if let Some(source_id) = imp.debounce_id.take() {
            source_id.remove();
        }

        let mut no_thumbnails = imp.no_thumbnails.borrow_mut();
        let binding = info.attribute_object("standard::file").unwrap();
        let file = binding.downcast_ref::<gio::File>().unwrap();
        no_thumbnails.insert(file.uri().to_string(), grid_item.clone());

        let source_id = glib::source::timeout_add_seconds_local_once(
            THUMBNAILS_DEBOUNCE_SECS,
            glib::clone!(
                #[weak(rename_to = this)]
                imp,
                move || {
                    *this.debounce_id.borrow_mut() = None;
                    this.send_for_thumbnailing();
                }
            ),
        );
        *imp.debounce_id.borrow_mut() = Some(source_id);
    }

    fn on_selection_changed(&self, position: u32, n_items: u32) {
        // `multiple` and `directories_only ` decides the selection algorithm.
        // * `multiple` = false and `directories_only` = false:
        //   - Get the selection.
        //   - If there is none, skip.
        //   - If the selection is a directory, emit `new-uri`.
        //   - If the selection is a file, emit `new-filename` and set `has_selection` to true.
        // * `multiple` = false and `directories_only` = true:
        //   - Same as above.
        //   - `update_directory_selection` by `set_current_folder` sets has_selection to true.
        //   - So clicking `Open` uses the current directory.
        // * `multiple` = true and `directories_only` = false:
        //   - Go through the selection.
        //   - If the selection is a directory, emit `new-uri`.
        //   - Set `has_selection` to true only if there is at least one file selected.
        // * `multiple` = true and `directories_only` = true:
        //   - Currently not possible, so fallback to `multiple` = false mode.
        // * Overall:
        //   - Go through the selection.
        //   - If the selection is a directory, emit `new-uri`.
        //   - Set `has_selection` to true only if there is at least one file selected.

        let bitset = self
            .imp()
            .selection_model
            .borrow()
            .as_ref()
            .unwrap()
            .selection();
        let binding = self.imp().selection_model.borrow();
        let model = binding.as_ref().unwrap();
        let mut has_selection = false;

        glib::g_debug!(
            LOG_DOMAIN,
            "Selected {} items ({position} {n_items})",
            bitset.size()
        );

        let Some((bitset_iter, start)) = gtk::BitsetIter::init_first(&bitset) else {
            self.imp().set_has_selection(has_selection);
            return;
        };
        let mut value = Some(start);
        let mut iter = bitset_iter.into_iter();

        while let Some(i) = value {
            let selected_item = model.item(i);
            if let Some(info) = selected_item {
                let fileinfo = info.downcast_ref::<gio::FileInfo>().unwrap();
                let object = fileinfo.attribute_object("standard::file").unwrap();
                let file = object.downcast_ref::<gio::File>().unwrap();

                if self.is_directory(fileinfo) {
                    let uri = file.uri();
                    // Emit `new-uri` in idle callback due to
                    // https://gitlab.gnome.org/GNOME/gtk/-/work_items/8165
                    glib::source::idle_add_local_once(glib::clone!(
                        #[weak(rename_to = this)]
                        self,
                        move || {
                            glib::g_debug!(LOG_DOMAIN, "Should open {uri:#?}");
                            this.emit_by_name::<()>("new-uri", &[&uri]);
                        }
                    ));
                    has_selection = false;
                    break;
                } else {
                    has_selection = true;
                    let filename = file.basename();
                    self.imp()
                        .obj()
                        .emit_by_name::<()>("new-filename", &[&filename]);
                }
            }
            value = iter.next();
        }

        self.imp().set_has_selection(has_selection);
    }

    #[template_callback]
    fn on_n_items_changed(&self) {
        let n_items = self.imp().filtered_list.get().n_items();
        let pagename = if n_items > 0 { "folder" } else { "empty" };
        self.imp().view_stack.get().set_visible_child_name(pagename);
    }

    #[template_callback]
    fn on_activate(&self, pos: u32) {
        glib::g_debug!(LOG_DOMAIN, "Item Activated {pos:#?}");

        let binding = self.imp().selection_model.borrow();
        binding.as_ref().unwrap().select_item(pos, true);
        // Only accept when we have a selection
        if !self.has_selection() {
            return;
        }

        let _ = self.activate_action("file-selector.accept", None);
    }

    #[template_callback]
    fn searching_to_status_page_icon(&self) -> &str {
        match self.display_mode() {
            DisplayMode::Search => "nautilus-folder-search-symbolic",
            DisplayMode::Content | DisplayMode::Loading => "folder-symbolic",
        }
    }

    #[template_callback]
    fn searching_to_status_page_title(&self) -> String {
        match self.display_mode() {
            DisplayMode::Search => gettextrs::gettext("Search is empty"),
            DisplayMode::Content => gettextrs::gettext("Folder is empty"),
            DisplayMode::Loading => gettextrs::gettext("Folder is loading…"),
        }
    }

    #[template_callback]
    fn on_loading_changed(&self) {
        let mode = if self.imp().directory_list.is_loading() {
            DisplayMode::Loading
        } else {
            DisplayMode::Content
        };
        self.imp().display_mode.replace(mode);
        self.notify_display_mode();
    }

    #[template_callback]
    fn loading_to_status_page_spinner(&self) -> bool {
        matches!(self.display_mode(), DisplayMode::Loading)
    }

    pub fn selected(&self) -> Option<Vec<String>> {
        if self.directories_only() {
            match self.folder().unwrap().path() {
                None => return None,
                Some(_) => return Some(vec![self.folder().unwrap().uri().to_string()]),
            }
        }

        let mut vec = Vec::new();

        let bitset = self
            .imp()
            .selection_model
            .borrow()
            .as_ref()
            .unwrap()
            .selection();
        let binding = self.imp().selection_model.borrow();
        let model = binding.as_ref().unwrap();

        let (bitset_iter, start) = gtk::BitsetIter::init_first(&bitset)?;
        let mut value = Some(start);
        let mut iter = bitset_iter.into_iter();

        while let Some(i) = value {
            let selected = model.item(i);
            let item = selected?;

            let file = item
                .downcast_ref::<gio::FileInfo>()
                .unwrap()
                .attribute_object("standard::file")
                .unwrap();

            let uri = file.downcast_ref::<gio::File>().unwrap().uri();
            glib::g_debug!(LOG_DOMAIN, "Uri {uri:#?}");

            vec.push(uri.to_string());

            value = iter.next();
        }

        Some(vec)
    }

    fn sort_by_name(&self, info1: &gio::FileInfo, info2: &gio::FileInfo) -> gtk::Ordering {
        match info1.display_name().cmp(&info2.display_name()) {
            Ordering::Less => {
                if self.imp().reversed.get() {
                    return gtk::Ordering::Larger;
                }
                gtk::Ordering::Smaller
            }
            Ordering::Greater => {
                if self.imp().reversed.get() {
                    return gtk::Ordering::Smaller;
                }
                gtk::Ordering::Larger
            }
            Ordering::Equal => gtk::Ordering::Equal,
        }
    }

    fn sort_by_modification_time(
        &self,
        info1: &gio::FileInfo,
        info2: &gio::FileInfo,
    ) -> gtk::Ordering {
        match info1
            .modification_date_time()
            .cmp(&info2.modification_date_time())
        {
            Ordering::Less => {
                if self.imp().reversed.get() {
                    return gtk::Ordering::Larger;
                }
                gtk::Ordering::Smaller
            }
            Ordering::Greater => {
                if self.imp().reversed.get() {
                    return gtk::Ordering::Smaller;
                }
                gtk::Ordering::Larger
            }
            Ordering::Equal => gtk::Ordering::Equal,
        }
    }

    fn setup_sort_and_filter(&self) {
        let sorter = gtk::CustomSorter::new(glib::clone!(
            #[weak(rename_to = this)]
            self,
            #[upgrade_or]
            gtk::Ordering::Equal,
            move |obj1, obj2| {
                let info1 = obj1
                    .downcast_ref::<gio::FileInfo>()
                    .expect("Should be file info");
                let info2 = obj2
                    .downcast_ref::<gio::FileInfo>()
                    .expect("Should be file info");

                if this.directories_first() {
                    let is_dir1 = this.is_directory(info1);
                    let is_dir2 = this.is_directory(info2);

                    if is_dir1 && !is_dir2 {
                        return gtk::Ordering::Smaller;
                    }

                    if is_dir2 && !is_dir1 {
                        return gtk::Ordering::Larger;
                    }
                }

                let mode = *this.imp().sort_mode.borrow();
                match mode {
                    SortMode::DisplayName => this.sort_by_name(info1, info2),
                    SortMode::ModificationTime => this.sort_by_modification_time(info1, info2),
                }
            }
        ));
        self.imp().sorted_list.set_sorter(Some(&sorter));

        let custom_filter = gtk::CustomFilter::new(glib::clone!(
            #[weak(rename_to = this)]
            self,
            #[upgrade_or]
            true,
            move |obj| {
                let info = obj
                    .downcast_ref::<gio::FileInfo>()
                    .expect("Should be file info");
                let search_term = this.imp().search_term.borrow();

                if search_term.is_some()
                    && !info
                        .display_name()
                        .trim()
                        .to_lowercase()
                        .starts_with(search_term.as_ref().unwrap())
                {
                    return false;
                }

                if this.imp().directories_only.get() && !this.is_directory(info) {
                    return false;
                }

                if this.imp().show_hidden.get() {
                    return true;
                }

                if info.display_name().starts_with('.') {
                    return false;
                }
                return true;
            }
        ));
        self.imp().filtered_list.set_filter(Some(&custom_filter));
    }

    fn setup_gsettings(&self) {
        if !util::is_schema_installed() {
            glib::g_debug!(
                LOG_DOMAIN,
                "Not binding to settings as schema is not available"
            );
            self.set_icon_size(96);
            self.set_thumbnail_mode(ThumbnailMode::Local);
            return;
        }

        let settings = gio::Settings::new("mobi.phosh.FileSelector");
        settings.bind("icon-size", self, "icon-size").build();
        settings
            .bind("thumbnail-mode", self, "thumbnail-mode")
            .build();
    }

    pub fn set_sorting(&self, sort_mode: SortMode, reversed: bool) {
        glib::g_debug!(
            LOG_DOMAIN,
            "Sorting mode {sort_mode:#?}, reversed: {reversed:#?}"
        );

        *self.imp().sort_mode.borrow_mut() = sort_mode;
        self.imp().reversed.replace(reversed);

        self.notify_sort_mode();
        self.notify_reversed();

        // Resort
        let sorter = self.imp().sorted_list.sorter().unwrap();
        let change = gtk::SorterChange::Inverted;
        sorter.emit_by_name::<()>("changed", &[&change]);
    }

    fn select_item_real(&self, item: &gio::File) {
        let imp = self.imp();
        let uri = item.uri();
        glib::g_debug!(LOG_DOMAIN, "Selecting {uri}");

        if let Some(select_item_id) = imp.select_item_id.replace(None) {
            imp.directory_list.disconnect(select_item_id);
        }

        let binding = imp.selection_model.borrow();
        let model = binding.as_ref().unwrap();
        let n_items = model.n_items();

        if n_items == 0 {
            return;
        }

        if let Some(name) = item.basename() {
            for n in 0..n_items - 1 {
                let s = model.item(n);

                if let Some(info) = s {
                    if info.downcast_ref::<gio::FileInfo>().unwrap().name() == name {
                        glib::g_debug!(LOG_DOMAIN, "Found {name:?}, selecting");
                        imp.grid_view
                            .scroll_to(n, gtk::ListScrollFlags::SELECT, None);
                        return;
                    }
                }
            }
            glib::g_warning!(LOG_DOMAIN, "Couldn't find {name:?} in folder");
        }
    }

    pub fn select_item(&self, item: &gio::File) {
        let imp = self.imp();

        if imp.display_mode.get() == DisplayMode::Loading {
            glib::g_debug!(LOG_DOMAIN, "Folder content still Loading");

            if let Some(select_item_id) = imp.select_item_id.replace(None) {
                imp.directory_list.disconnect(select_item_id);
            }

            let select_item_id = imp.directory_list.connect_loading_notify(glib::clone!(
                #[weak(rename_to = this)]
                self,
                #[strong(rename_to = toselect)]
                item,
                move |dirlist| {
                    if dirlist.is_loading() {
                        return;
                    }
                    glib::g_debug!(LOG_DOMAIN, "Loading finished");
                    this.select_item_real(&toselect);
                }
            ));
            imp.select_item_id.replace(Some(select_item_id));
        } else {
            self.select_item_real(item);
        }
    }

    pub fn set_monitored(&self, monitored: bool) {
        let imp = self.imp();
        let dlist = imp.directory_list.get();

        dlist.set_monitored(monitored);
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::time::{Duration, Instant};

    fn wait_for(what: &str, cond: impl Fn() -> bool) {
        let ctx = glib::MainContext::default();
        let deadline = Instant::now() + Duration::from_secs(5);

        while !cond() {
            assert!(Instant::now() < deadline, "timed out: {what}");
            ctx.iteration(false);
        }
    }

    fn removing_selected_item_clears_has_selection(multiple: bool) {
        let dir = std::env::temp_dir().join(format!("pfs-test-{}-{multiple}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        std::fs::write(dir.join("a.txt"), "").unwrap();

        let view = DirView::new();
        view.set_multiple(multiple);
        view.set_property("folder", gio::File::for_path(&dir));
        let n_items = || view.imp().sorted_list.n_items();
        wait_for("load", || n_items() == 1);

        view.imp()
            .selection_model
            .borrow()
            .as_ref()
            .unwrap()
            .select_item(0, true);
        wait_for("select", || view.has_selection());

        std::fs::remove_file(dir.join("a.txt")).unwrap();
        wait_for("remove", || n_items() == 0);

        assert!(!view.has_selection(), "multiple={multiple}");
        let _ = std::fs::remove_dir(&dir);
    }

    #[test]
    fn test_removing_selected_item_clears_has_selection() {
        gtk::init().unwrap();
        crate::init::init();

        removing_selected_item_clears_has_selection(false);
        removing_selected_item_clears_has_selection(true);
    }
}
