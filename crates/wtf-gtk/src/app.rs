//! The main window: path bar, places, grid/list views and the detail panel.
//!
//! The core streams items in by slot; the GUI mirrors them in a `ListStore`
//! (slot == store position), then filters (hidden files) and sorts on top.
//! Grid and list views share one selection model, so switching views keeps
//! the selection.

use std::cell::Cell;
use std::path::{Path, PathBuf};
use std::rc::Rc;
use std::time::Duration;

use relm4::adw::{self, prelude::*};
use relm4::gtk::{self, gio, glib, pango};
use relm4::prelude::*;
use wtf_core::seq::format_gaps;
use wtf_core::{Core, Event, Item, ItemKind, ListingStats, PatternStyle, RequestId, compare_items};

use crate::cells::{self, item_of, thousands};
use crate::places;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ViewMode {
    Grid,
    List,
}

impl ViewMode {
    fn name(self) -> &'static str {
        match self {
            ViewMode::Grid => "grid",
            ViewMode::List => "list",
        }
    }
}

enum Status {
    Listing,
    Done { stats: ListingStats, elapsed: Duration, errors: usize },
    Failed(String),
}

pub struct App {
    core: Core,
    req: RequestId,
    cwd: PathBuf,
    back: Vec<PathBuf>,
    forward: Vec<PathBuf>,
    store: gio::ListStore,
    filter: gtk::CustomFilter,
    selection: gtk::SingleSelection,
    show_hidden: Rc<Cell<bool>>,
    view_mode: ViewMode,
    selected: Option<Item>,
    status: Status,
}

#[derive(Debug)]
pub enum Msg {
    Navigate(PathBuf),
    PathEntered(String),
    Back,
    Forward,
    Up,
    Refresh,
    Activate(u32),
    SelectionChanged,
    Unselect,
    ToggleHidden,
    SetView(ViewMode),
    FocusPath,
    Copy(String),
}

#[relm4::component(pub)]
impl Component for App {
    type Init = PathBuf;
    type Input = Msg;
    type Output = ();
    type CommandOutput = Event;

    view! {
        #[root]
        adw::ApplicationWindow {
            #[watch]
            set_title: Some(&model.window_title()),
            set_default_size: (1440, 900),

            #[name = "toasts"]
            adw::ToastOverlay {
                gtk::Box {
                    set_orientation: gtk::Orientation::Vertical,

                    adw::HeaderBar {
                        add_css_class: "wtf-header",

                        pack_start = &gtk::Box {
                            add_css_class: "linked",
                            gtk::Button {
                                set_icon_name: "go-previous-symbolic",
                                set_tooltip_text: Some("Back (Alt+Left)"),
                                #[watch]
                                set_sensitive: !model.back.is_empty(),
                                connect_clicked => Msg::Back,
                            },
                            gtk::Button {
                                set_icon_name: "go-next-symbolic",
                                set_tooltip_text: Some("Forward (Alt+Right)"),
                                #[watch]
                                set_sensitive: !model.forward.is_empty(),
                                connect_clicked => Msg::Forward,
                            },
                            gtk::Button {
                                set_icon_name: "go-up-symbolic",
                                set_tooltip_text: Some("Up (Alt+Up)"),
                                #[watch]
                                set_sensitive: model.cwd.parent().is_some(),
                                connect_clicked => Msg::Up,
                            },
                        },

                        #[wrap(Some)]
                        set_title_widget: path_entry = &gtk::Entry {
                            add_css_class: "wtf-path",
                            set_hexpand: true,
                            set_width_chars: 72,
                            set_text: &model.cwd.to_string_lossy(),
                            set_primary_icon_name: Some("folder-open-symbolic"),
                            connect_activate[sender] => move |e| {
                                sender.input(Msg::PathEntered(e.text().to_string()));
                            },
                        },

                        pack_end = &gtk::Box {
                            add_css_class: "linked",
                            #[name = "grid_btn"]
                            gtk::ToggleButton {
                                set_icon_name: "view-grid-symbolic",
                                set_tooltip_text: Some("Grid (Ctrl+1)"),
                                #[watch]
                                #[block_signal(grid_toggled)]
                                set_active: model.view_mode == ViewMode::Grid,
                                connect_toggled[sender] => move |b| {
                                    if b.is_active() { sender.input(Msg::SetView(ViewMode::Grid)); }
                                } @grid_toggled,
                            },
                            gtk::ToggleButton {
                                set_icon_name: "view-list-symbolic",
                                set_tooltip_text: Some("List (Ctrl+2)"),
                                set_group: Some(&grid_btn),
                                #[watch]
                                #[block_signal(list_toggled)]
                                set_active: model.view_mode == ViewMode::List,
                                connect_toggled[sender] => move |b| {
                                    if b.is_active() { sender.input(Msg::SetView(ViewMode::List)); }
                                } @list_toggled,
                            },
                        },
                        pack_end = &gtk::ToggleButton {
                            set_icon_name: "view-reveal-symbolic",
                            set_tooltip_text: Some("Show hidden files (Ctrl+H)"),
                            #[watch]
                            #[block_signal(hidden_toggled)]
                            set_active: model.show_hidden.get(),
                            connect_toggled => Msg::ToggleHidden @hidden_toggled,
                        },
                        pack_end = &gtk::Button {
                            set_icon_name: "view-refresh-symbolic",
                            set_tooltip_text: Some("Refresh (F5)"),
                            connect_clicked => Msg::Refresh,
                        },
                    },

                    gtk::Box {
                        set_orientation: gtk::Orientation::Horizontal,
                        set_vexpand: true,

                        gtk::ScrolledWindow {
                            add_css_class: "wtf-sidebar",
                            set_width_request: 200,
                            set_hscrollbar_policy: gtk::PolicyType::Never,
                            #[local_ref]
                            sidebar -> gtk::ListBox {},
                        },

                        gtk::Stack {
                            set_hexpand: true,
                            set_transition_type: gtk::StackTransitionType::Crossfade,
                            set_transition_duration: 120,
                            add_named[Some("grid")] = &gtk::ScrolledWindow {
                                add_css_class: "wtf-content",
                                set_hscrollbar_policy: gtk::PolicyType::Never,
                                #[local_ref]
                                grid_view -> gtk::GridView {},
                            },
                            add_named[Some("list")] = &gtk::ScrolledWindow {
                                add_css_class: "wtf-content",
                                #[local_ref]
                                column_view -> gtk::ColumnView {},
                            },
                            #[watch]
                            set_visible_child_name: model.view_mode.name(),
                        },

                        gtk::ScrolledWindow {
                            add_css_class: "wtf-detail",
                            set_width_request: 340,
                            set_hscrollbar_policy: gtk::PolicyType::Never,

                            gtk::Box {
                                set_orientation: gtk::Orientation::Vertical,
                                set_spacing: 6,

                                // Dark gray, not black: true black in a frame
                                // must stay distinguishable from the chrome.
                                gtk::Box {
                                    add_css_class: "wtf-preview",
                                    set_height_request: 186,
                                    // Explicit, so the children's centring
                                    // doesn't propagate and push the facts
                                    // to the bottom of the panel.
                                    set_vexpand: false,
                                    set_orientation: gtk::Orientation::Vertical,
                                    set_valign: gtk::Align::Start,
                                    gtk::Box {
                                        set_orientation: gtk::Orientation::Vertical,
                                        set_spacing: 8,
                                        set_vexpand: true,
                                        set_valign: gtk::Align::Center,
                                        gtk::Image {
                                            add_css_class: "wtf-thumb-icon",
                                            set_pixel_size: 56,
                                            #[watch]
                                            set_icon_name: Some(model.detail_icon()),
                                        },
                                        gtk::Label {
                                            add_css_class: "wtf-dim",
                                            set_label: "No preview yet",
                                        },
                                    },
                                },

                                gtk::Label {
                                    add_css_class: "wtf-detail-title",
                                    set_xalign: 0.0,
                                    set_wrap: true,
                                    set_wrap_mode: pango::WrapMode::WordChar,
                                    set_selectable: true,
                                    #[watch]
                                    set_label: &model.detail_title(),
                                },
                                gtk::Label {
                                    add_css_class: "wtf-detail-kind",
                                    set_xalign: 0.0,
                                    #[watch]
                                    set_label: &model.detail_kind(),
                                },

                                #[name = "facts"]
                                gtk::Grid {
                                    add_css_class: "wtf-facts",
                                    set_row_spacing: 6,
                                    set_column_spacing: 12,
                                },
                            },
                        },
                    },

                    gtk::Box {
                        add_css_class: "wtf-footer",
                        set_spacing: 12,

                        gtk::Label {
                            add_css_class: "wtf-brand",
                            set_label: "WTF",
                            set_tooltip_text: Some("Wrangling Toolkit for Files"),
                        },
                        adw::Spinner {
                            #[watch]
                            set_visible: matches!(model.status, Status::Listing),
                        },
                        gtk::Label {
                            add_css_class: "wtf-status",
                            set_hexpand: true,
                            set_xalign: 0.0,
                            set_ellipsize: pango::EllipsizeMode::End,
                            #[watch]
                            set_label: &model.status_text(),
                        },
                    },
                },
            },
        }
    }

    fn init(start_dir: PathBuf, root: Self::Root, sender: ComponentSender<Self>) -> ComponentParts<Self> {
        // USER priority: libadwaita applies the desktop's accent colour above
        // APPLICATION priority, and WTF's orange must win over it.
        relm4::set_global_css_with_priority(include_str!("style.css"), gtk::STYLE_PROVIDER_PRIORITY_USER);
        adw::StyleManager::default().set_color_scheme(adw::ColorScheme::ForceDark);

        let (core, mut events) = Core::start();
        sender.command(move |out, shutdown| {
            shutdown
                .register(async move {
                    while let Some(ev) = events.recv().await {
                        if out.send(ev).is_err() {
                            break;
                        }
                    }
                })
                .drop_on_shutdown()
        });

        // store (slot order) -> hidden filter -> browser sort -> selection
        let store = gio::ListStore::new::<glib::BoxedAnyObject>();
        let show_hidden = Rc::new(Cell::new(false));
        let filter = {
            let show = show_hidden.clone();
            gtk::CustomFilter::new(move |o| show.get() || !item_of(o).hidden)
        };
        let sorter = gtk::CustomSorter::new(|a, b| compare_items(&item_of(a), &item_of(b)).into());
        let filtered = gtk::FilterListModel::new(Some(store.clone()), Some(filter.clone()));
        let sorted = gtk::SortListModel::new(Some(filtered), Some(sorter));
        let selection = gtk::SingleSelection::new(Some(sorted));
        selection.set_autoselect(false);
        selection.set_can_unselect(true);
        {
            let s = sender.clone();
            selection.connect_selected_item_notify(move |_| s.input(Msg::SelectionChanged));
        }

        let grid_view = gtk::GridView::new(Some(selection.clone()), Some(cells::grid_factory()));
        grid_view.set_max_columns(64);
        grid_view.add_css_class("wtf-grid");
        {
            let s = sender.clone();
            grid_view.connect_activate(move |_, pos| s.input(Msg::Activate(pos)));
        }

        let column_view = gtk::ColumnView::new(Some(selection.clone()));
        cells::add_list_columns(&column_view);
        column_view.add_css_class("wtf-list");
        {
            let s = sender.clone();
            column_view.connect_activate(move |_, pos| s.input(Msg::Activate(pos)));
        }

        let sidebar = build_sidebar(&sender);

        let cwd = start_dir;
        let req = core.open_dir(&cwd);
        let model = App {
            core,
            req,
            cwd,
            back: Vec::new(),
            forward: Vec::new(),
            store,
            filter,
            selection,
            show_hidden,
            view_mode: ViewMode::Grid,
            selected: None,
            status: Status::Listing,
        };

        let widgets = view_output!();
        root.add_controller(shortcuts(&sender));
        grid_view.grab_focus();
        model.fill_facts(&widgets.facts, &sender);
        ComponentParts { model, widgets }
    }

    fn update_with_view(
        &mut self,
        widgets: &mut Self::Widgets,
        msg: Msg,
        sender: ComponentSender<Self>,
        _root: &Self::Root,
    ) {
        match msg {
            Msg::Navigate(dir) => self.open(dir, true, widgets),
            Msg::PathEntered(text) => {
                let path = expand_tilde(text.trim());
                if path.is_dir() {
                    self.open(path, true, widgets);
                } else if let Some(parent) = path.parent().filter(|_| path.exists()) {
                    self.open(parent.to_path_buf(), true, widgets);
                } else {
                    widgets.toasts.add_toast(adw::Toast::new(&format!("No such folder: {}", path.display())));
                    widgets.path_entry.set_text(&self.cwd.to_string_lossy());
                }
            }
            Msg::Back => {
                if let Some(dir) = self.back.pop() {
                    self.forward.push(self.cwd.clone());
                    self.open(dir, false, widgets);
                }
            }
            Msg::Forward => {
                if let Some(dir) = self.forward.pop() {
                    self.back.push(self.cwd.clone());
                    self.open(dir, false, widgets);
                }
            }
            Msg::Up => {
                if let Some(parent) = self.cwd.parent().map(Path::to_path_buf) {
                    self.open(parent, true, widgets);
                }
            }
            Msg::Refresh => self.open(self.cwd.clone(), false, widgets),
            Msg::Activate(pos) => {
                let Some(obj) = self.selection.item(pos) else { return };
                let item = item_of(&obj).clone();
                match &item.kind {
                    ItemKind::Dir => self.open(item.path, true, widgets),
                    ItemKind::File => {
                        let uri = gio::File::for_path(&item.path).uri();
                        if let Err(e) =
                            gio::AppInfo::launch_default_for_uri(&uri, None::<&gio::AppLaunchContext>)
                        {
                            widgets
                                .toasts
                                .add_toast(adw::Toast::new(&format!("Can't open {}: {e}", item.name)));
                        }
                    }
                    ItemKind::Sequence(_) => {
                        widgets.toasts.add_toast(adw::Toast::new(
                            "Opening sequences arrives with Open With (milestone 3)",
                        ));
                    }
                }
            }
            Msg::SelectionChanged => self.sync_selected(),
            Msg::Unselect => {
                self.selection.unselect_all();
            }
            Msg::ToggleHidden => {
                let show = !self.show_hidden.get();
                self.show_hidden.set(show);
                self.filter.changed(if show {
                    gtk::FilterChange::LessStrict
                } else {
                    gtk::FilterChange::MoreStrict
                });
            }
            Msg::SetView(mode) => self.view_mode = mode,
            Msg::FocusPath => {
                widgets.path_entry.grab_focus();
                widgets.path_entry.select_region(0, -1);
            }
            Msg::Copy(text) => {
                if let Some(display) = gtk::gdk::Display::default() {
                    display.clipboard().set_text(&text);
                    let toast = adw::Toast::new(&format!("Copied {text}"));
                    toast.set_timeout(2);
                    widgets.toasts.add_toast(toast);
                }
            }
        }
        self.fill_facts(&widgets.facts, &sender);
        self.update_view(widgets, sender);
    }

    fn update_cmd_with_view(
        &mut self,
        widgets: &mut Self::Widgets,
        ev: Event,
        sender: ComponentSender<Self>,
        _root: &Self::Root,
    ) {
        if ev.req() != self.req {
            return; // a folder we've already left
        }
        match ev {
            Event::Listing { .. } => {}
            Event::Batch { start, added, updated, .. } => {
                debug_assert_eq!(start, self.store.n_items() as usize, "slots mirror store positions");
                let objs: Vec<glib::BoxedAnyObject> =
                    added.into_iter().map(glib::BoxedAnyObject::new).collect();
                self.store.extend_from_slice(&objs);
                // Updated slots get a fresh object: GTK's views don't rebind a
                // cell when the same object is re-announced, so mutating in
                // place leaves stale frame ranges on screen. A replaced
                // object drops out of the selection, so re-select its
                // successor if it was the selected one.
                let selected = self.selection.selected_item();
                let mut reselect = None;
                for (slot, item) in updated {
                    let slot = slot as u32;
                    let fresh = glib::BoxedAnyObject::new(item);
                    if selected.is_some() && self.store.item(slot) == selected {
                        reselect = Some(fresh.clone());
                    }
                    self.store.splice(slot, 1, &[fresh]);
                }
                if let Some(obj) = reselect.map(|o| o.upcast::<glib::Object>()) {
                    let n = self.selection.n_items();
                    if let Some(pos) = (0..n).find(|&i| self.selection.item(i).as_ref() == Some(&obj)) {
                        self.selection.set_selected(pos);
                    }
                }
                self.sync_selected();
            }
            Event::ListingDone { stats, elapsed, errors, .. } => {
                self.status = Status::Done { stats, elapsed, errors };
            }
            Event::ListingFailed { dir, error, .. } => {
                widgets.toasts.add_toast(adw::Toast::new(&format!("{}: {error}", dir.display())));
                self.status = Status::Failed(error);
            }
        }
        self.fill_facts(&widgets.facts, &sender);
        self.update_view(widgets, sender);
    }
}

impl App {
    fn open(&mut self, dir: PathBuf, push_history: bool, widgets: &AppWidgets) {
        if push_history && dir != self.cwd {
            self.back.push(std::mem::replace(&mut self.cwd, dir));
            self.forward.clear();
        } else {
            self.cwd = dir;
        }
        self.req = self.core.open_dir(&self.cwd);
        self.store.remove_all();
        self.selected = None;
        self.status = Status::Listing;
        widgets.path_entry.set_text(&self.cwd.to_string_lossy());
    }

    fn sync_selected(&mut self) {
        self.selected = self.selection.selected_item().map(|o| item_of(&o).clone());
    }

    fn window_title(&self) -> String {
        let name = self.cwd.file_name().map_or_else(|| self.cwd.to_string_lossy(), |n| n.to_string_lossy());
        format!("{name} — WTF")
    }

    fn detail_icon(&self) -> &'static str {
        self.selected.as_ref().map_or("folder-open-symbolic", cells::icon_for)
    }

    fn detail_title(&self) -> String {
        match &self.selected {
            Some(item) => item.name.clone(),
            None => self.cwd.file_name().map_or_else(|| "/".into(), |n| n.to_string_lossy().into_owned()),
        }
    }

    fn detail_kind(&self) -> String {
        match &self.selected {
            None => "Current folder".into(),
            Some(item) => match &item.kind {
                ItemKind::Dir => "Folder".into(),
                ItemKind::Sequence(_) => format!("{} sequence", cells::type_text(item)),
                ItemKind::File => match cells::type_text(item) {
                    t if t.is_empty() => "File".into(),
                    t => format!("{t} file"),
                },
            },
        }
    }

    fn status_text(&self) -> String {
        match &self.status {
            Status::Listing => format!("Listing…  {} items", thousands(self.store.n_items())),
            Status::Failed(e) => format!("Can't list this folder: {e}"),
            Status::Done { stats: s, elapsed, errors } => {
                let mut parts = vec![format!("{} items", thousands(s.items as u64))];
                if s.sequences > 0 {
                    parts.push(format!(
                        "{} sequences ({} frames)",
                        thousands(s.sequences as u64),
                        thousands(s.frames as u64)
                    ));
                }
                parts.push(format!("{} folders", thousands(s.dirs as u64)));
                parts.push(format!("{} files", thousands(s.files as u64)));
                if *errors > 0 {
                    parts.push(format!("{errors} unreadable"));
                }
                format!("{}   ·   listed in {:.2} s", parts.join("  ·  "), elapsed.as_secs_f64())
            }
        }
    }

    /// Rebuild the key/value rows under the detail title.
    fn fill_facts(&self, grid: &gtk::Grid, sender: &ComponentSender<Self>) {
        while let Some(child) = grid.first_child() {
            grid.remove(&child);
        }
        let mut row = 0;
        let mut fact = |key: &str, value: &str, warn: bool, copy: Option<String>| {
            // Rows with a copy button centre on it; plain rows align to the top.
            let valign = if copy.is_some() { gtk::Align::Center } else { gtk::Align::Start };
            let k =
                gtk::Label::builder().label(key).xalign(0.0).valign(valign).css_classes(["wtf-key"]).build();
            let v = gtk::Label::builder()
                .label(value)
                .xalign(0.0)
                .hexpand(true)
                .valign(valign)
                .wrap(true)
                .wrap_mode(pango::WrapMode::WordChar)
                .selectable(true)
                .css_classes(if warn { vec!["wtf-mono", "wtf-warn"] } else { vec!["wtf-mono"] })
                .build();
            grid.attach(&k, 0, row, 1, 1);
            grid.attach(&v, 1, row, 1, 1);
            if let Some(text) = copy {
                let b = gtk::Button::builder()
                    .icon_name("edit-copy-symbolic")
                    .tooltip_text("Copy full path")
                    .valign(gtk::Align::Center)
                    .css_classes(["flat", "wtf-copy"])
                    .build();
                let s = sender.clone();
                b.connect_clicked(move |_| s.input(Msg::Copy(text.clone())));
                grid.attach(&b, 2, row, 1, 1);
            }
            row += 1;
        };

        match &self.selected {
            None => {
                fact("Path", &self.cwd.to_string_lossy(), false, Some(self.cwd.to_string_lossy().into()));
                if let Status::Done { stats, .. } = &self.status {
                    fact("Items", &thousands(stats.items as u64), false, None);
                    fact("Entries", &thousands(stats.entries as u64), false, None);
                }
            }
            Some(item) => match &item.kind {
                ItemKind::Sequence(s) => {
                    fact("Range", &item.range_text().unwrap_or_default(), false, None);
                    let frames = if s.gaps.is_empty() {
                        thousands(s.count as u64)
                    } else {
                        format!("{} of {}", thousands(s.count as u64), thousands(s.span()))
                    };
                    fact("Frames", &frames, false, None);
                    if !s.gaps.is_empty() {
                        fact("Missing", &format_gaps(&s.gaps, 12), true, None);
                    }
                    fact("Padding", &s.padding.to_string(), false, None);
                    for style in PatternStyle::ALL {
                        let full = s.path_pattern(style).to_string_lossy().into_owned();
                        fact(style.label(), &s.pattern(style), false, Some(full));
                    }
                    fact("Folder", &s.dir.to_string_lossy(), false, None);
                }
                ItemKind::Dir | ItemKind::File => {
                    let p = item.path.to_string_lossy().into_owned();
                    fact("Path", &p, false, Some(p.clone()));
                }
            },
        }
    }
}

fn build_sidebar(sender: &ComponentSender<App>) -> gtk::ListBox {
    let list = gtk::ListBox::new();
    list.add_css_class("navigation-sidebar");
    let places = places::places();
    for place in &places {
        let row = gtk::Box::new(gtk::Orientation::Horizontal, 10);
        row.append(&gtk::Image::from_icon_name(place.icon));
        row.append(
            &gtk::Label::builder()
                .label(&place.label)
                .xalign(0.0)
                .ellipsize(pango::EllipsizeMode::End)
                .tooltip_text(place.path.to_string_lossy())
                .build(),
        );
        list.append(&row);
    }
    let paths: Vec<PathBuf> = places.into_iter().map(|p| p.path).collect();
    let s = sender.clone();
    list.connect_row_activated(move |_, row| {
        if let Some(p) = usize::try_from(row.index()).ok().and_then(|i| paths.get(i)) {
            s.input(Msg::Navigate(p.clone()));
        }
    });
    list
}

fn shortcuts(sender: &ComponentSender<App>) -> gtk::ShortcutController {
    let controller = gtk::ShortcutController::new();
    let bind = |accel: &str, msg: fn() -> Msg| {
        let s = sender.clone();
        let action = gtk::CallbackAction::new(move |_, _| {
            s.input(msg());
            glib::Propagation::Stop
        });
        controller.add_shortcut(gtk::Shortcut::new(gtk::ShortcutTrigger::parse_string(accel), Some(action)));
    };
    bind("<Alt>Left", || Msg::Back);
    bind("<Alt>Right", || Msg::Forward);
    bind("<Alt>Up", || Msg::Up);
    bind("BackSpace", || Msg::Up);
    bind("<Control>l", || Msg::FocusPath);
    bind("<Control>h", || Msg::ToggleHidden);
    bind("<Control>1", || Msg::SetView(ViewMode::Grid));
    bind("<Control>2", || Msg::SetView(ViewMode::List));
    bind("F5", || Msg::Refresh);
    bind("<Control>r", || Msg::Refresh);
    bind("Escape", || Msg::Unselect);
    controller
}

fn expand_tilde(text: &str) -> PathBuf {
    match text.strip_prefix('~') {
        Some(rest) if rest.is_empty() || rest.starts_with('/') => {
            glib::home_dir().join(rest.trim_start_matches('/'))
        }
        _ => PathBuf::from(text),
    }
}
