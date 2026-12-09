//! Grid and list cells. The list store holds `BoxedAnyObject(Item)`, shared by
//! both views through one selection model.

use relm4::gtk::{self, glib, pango, prelude::*};
use wtf_core::{Item, ItemKind, MediaClass};

pub fn item_of(obj: &glib::Object) -> std::cell::Ref<'_, Item> {
    obj.downcast_ref::<glib::BoxedAnyObject>().expect("store holds BoxedAnyObject").borrow::<Item>()
}

pub fn icon_for(item: &Item) -> &'static str {
    match (&item.kind, item.media_class()) {
        (ItemKind::Dir, _) => "folder-symbolic",
        (ItemKind::Sequence(_), _) => "image-x-generic-symbolic",
        (_, MediaClass::Image) => "image-x-generic-symbolic",
        (_, MediaClass::Video) => "video-x-generic-symbolic",
        (_, MediaClass::Audio) => "audio-x-generic-symbolic",
        (_, MediaClass::Scene) => "applications-graphics-symbolic",
        (_, MediaClass::Other) => "text-x-generic-symbolic",
    }
}

/// `EXR`, `SEQ`-less type tag shown on cells and in the list.
pub fn type_text(item: &Item) -> String {
    match &item.kind {
        ItemKind::Dir => "Folder".into(),
        _ => item.ext().map(str::to_uppercase).unwrap_or_default(),
    }
}

pub fn thousands(n: impl Into<u64>) -> String {
    let s = n.into().to_string();
    let mut out = String::with_capacity(s.len() + s.len() / 3);
    for (i, c) in s.chars().enumerate() {
        if i > 0 && (s.len() - i) % 3 == 0 {
            out.push(',');
        }
        out.push(c);
    }
    out
}

fn list_item(obj: &glib::Object) -> &gtk::ListItem {
    obj.downcast_ref::<gtk::ListItem>().expect("ListItem")
}

// ---------------------------------------------------------------- grid ----

/// Thumbnail-well size. 16:9, since most of what we browse is plates.
pub const THUMB_W: i32 = 176;
pub const THUMB_H: i32 = 99;

/// Missing-frame red; must match `--wtf-error-400` in style.css (Pango
/// markup can't read CSS variables).
const WARN: &str = "#f87171";

pub fn grid_factory() -> gtk::SignalListItemFactory {
    let factory = gtk::SignalListItemFactory::new();
    factory.connect_setup(|_, obj| {
        let icon = gtk::Image::builder().pixel_size(36).css_classes(["wtf-thumb-icon"]).build();
        let badge = gtk::Label::builder()
            .halign(gtk::Align::End)
            .valign(gtk::Align::Start)
            .css_classes(["wtf-badge"])
            .build();
        let well = gtk::Overlay::builder()
            .width_request(THUMB_W)
            .height_request(THUMB_H)
            .css_classes(["wtf-thumb"])
            .overflow(gtk::Overflow::Hidden)
            .child(&icon)
            .build();
        well.add_overlay(&badge);

        let name = gtk::Label::builder()
            .ellipsize(pango::EllipsizeMode::Middle)
            .max_width_chars(1)
            .hexpand(true)
            .css_classes(["wtf-cell-name"])
            .build();
        let sub = gtk::Label::builder()
            .ellipsize(pango::EllipsizeMode::End)
            .max_width_chars(1)
            .css_classes(["wtf-cell-sub", "wtf-mono"])
            .build();

        let cell = gtk::Box::builder()
            .orientation(gtk::Orientation::Vertical)
            .spacing(4)
            .width_request(THUMB_W)
            .css_classes(["wtf-cell"])
            .build();
        cell.append(&well);
        cell.append(&name);
        cell.append(&sub);
        list_item(obj).set_child(Some(&cell));
    });
    factory.connect_bind(|_, obj| {
        let li = list_item(obj);
        let obj = li.item().expect("bound item");
        let item = item_of(&obj);
        let cell = li.child().expect("cell");
        let well = cell.first_child().and_downcast::<gtk::Overlay>().expect("well");
        let icon = well.child().and_downcast::<gtk::Image>().expect("icon");
        let badge = well.last_child().and_downcast::<gtk::Label>().expect("badge");
        let name = well.next_sibling().and_downcast::<gtk::Label>().expect("name");
        let sub = name.next_sibling().and_downcast::<gtk::Label>().expect("sub");

        icon.set_icon_name(Some(icon_for(&item)));
        name.set_label(&item.name);
        name.set_tooltip_text(Some(&item.name));
        cell.set_css_classes(if item.is_dir() { &["wtf-cell", "wtf-dir"] } else { &["wtf-cell"] });

        match &item.kind {
            ItemKind::Sequence(s) => {
                badge.set_label("SEQ");
                badge.set_visible(true);
                // Only the gap count goes red, so the range stays readable.
                let mut markup = format!("{}  ·  {}f", item.range_text().unwrap_or_default(), s.count);
                if !s.gaps.is_empty() {
                    markup.push_str(&format!("  ·  <span foreground=\"{WARN}\">−{}</span>", s.missing()));
                }
                sub.set_markup(&markup);
                sub.set_tooltip_text(
                    (!s.gaps.is_empty())
                        .then(|| format!("missing: {}", wtf_core::seq::format_gaps(&s.gaps, 12)))
                        .as_deref(),
                );
            }
            ItemKind::File => {
                sub.set_tooltip_text(None);
                let t = type_text(&item);
                badge.set_label(&t);
                badge.set_visible(!t.is_empty());
                sub.set_label("");
            }
            ItemKind::Dir => {
                sub.set_tooltip_text(None);
                badge.set_visible(false);
                sub.set_label("");
            }
        }
    });
    factory
}

// ---------------------------------------------------------------- list ----

fn label_cell(xalign: f32, classes: &[&str]) -> gtk::Label {
    gtk::Label::builder()
        .xalign(xalign)
        .ellipsize(pango::EllipsizeMode::Middle)
        .css_classes(classes.to_vec())
        .build()
}

/// A column whose cell is one label, filled by `text(item) -> (label, warn)`.
fn text_column(
    title: &str,
    width: i32,
    xalign: f32,
    mono: bool,
    text: fn(&Item) -> (String, bool),
) -> gtk::ColumnViewColumn {
    let factory = gtk::SignalListItemFactory::new();
    factory.connect_setup(move |_, obj| {
        let classes: &[&str] = if mono { &["wtf-mono"] } else { &[] };
        list_item(obj).set_child(Some(&label_cell(xalign, classes)));
    });
    factory.connect_bind(move |_, obj| {
        let li = list_item(obj);
        let obj = li.item().expect("bound item");
        let item = item_of(&obj);
        let label = li.child().and_downcast::<gtk::Label>().expect("label");
        let (s, warn) = text(&item);
        label.set_label(&s);
        if warn {
            label.add_css_class("wtf-warn");
        } else {
            label.remove_css_class("wtf-warn");
        }
    });
    let col = gtk::ColumnViewColumn::new(Some(title), Some(factory));
    col.set_fixed_width(width);
    col.set_resizable(true);
    col
}

fn name_column() -> gtk::ColumnViewColumn {
    let factory = gtk::SignalListItemFactory::new();
    factory.connect_setup(|_, obj| {
        let row = gtk::Box::new(gtk::Orientation::Horizontal, 8);
        row.append(&gtk::Image::builder().pixel_size(16).css_classes(["wtf-row-icon"]).build());
        // Names get a floor; in a narrow window the list scrolls sideways
        // instead of squeezing every name to "sho…exr".
        let name = label_cell(0.0, &[]);
        name.set_width_chars(22);
        row.append(&name);
        list_item(obj).set_child(Some(&row));
    });
    factory.connect_bind(|_, obj| {
        let li = list_item(obj);
        let obj = li.item().expect("bound item");
        let item = item_of(&obj);
        let row = li.child().expect("row");
        let icon = row.first_child().and_downcast::<gtk::Image>().expect("icon");
        let label = row.last_child().and_downcast::<gtk::Label>().expect("label");
        icon.set_icon_name(Some(icon_for(&item)));
        label.set_label(&item.name);
        row.set_css_classes(if item.is_dir() { &["wtf-dir"] } else { &[] });
    });
    let col = gtk::ColumnViewColumn::new(Some("Name"), Some(factory));
    col.set_expand(true);
    col.set_resizable(true);
    col
}

pub fn add_list_columns(view: &gtk::ColumnView) {
    view.append_column(&name_column());
    view.append_column(&text_column("Frames", 110, 0.0, true, |i| {
        (i.range_text().unwrap_or_default(), false)
    }));
    view.append_column(&text_column("Count", 64, 1.0, true, |i| {
        (i.sequence().map(|s| thousands(s.count as u64)).unwrap_or_default(), false)
    }));
    view.append_column(&text_column("Missing", 64, 1.0, true, |i| match i.sequence() {
        Some(s) if !s.gaps.is_empty() => (thousands(s.missing()), true),
        _ => (String::new(), false),
    }));
    view.append_column(&text_column("Type", 64, 0.0, false, |i| (type_text(i), false)));
}
