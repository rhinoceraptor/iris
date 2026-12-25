//! The panel dropdown uses the same camera, decoded textures and control
//! builder as the main window. No video or control writes go over D-Bus.
use relm4::adw::prelude::*;
use relm4::gtk::{gdk, gio, glib};
use relm4::{RelmWidgetExt, adw, gtk};

use super::{Message, controls::ControlsPanel};
use iris::device::Camera;

pub(super) struct Compact {
    window: adw::Window,
    picture: gtk::Picture,
    status: gtk::Label,
    cameras: gtk::DropDown,
    updating: std::rc::Rc<std::cell::Cell<bool>>,
    holder: gtk::Box,
}

impl Compact {
    pub fn new(app: &gtk::Application, share: &gtk::Switch, input: relm4::Sender<Message>) -> Self {
        let window = adw::Window::builder()
            .application(app)
            .title("Iris Quick Controls")
            .default_width(430)
            .default_height(680)
            .hide_on_close(true)
            .build();
        window.add_css_class("compact");
        let column = gtk::Box::new(gtk::Orientation::Vertical, 0);
        window.set_content(Some(&column));

        let preview = gtk::Overlay::new();
        preview.set_height_request(220);
        preview.add_css_class("card");
        preview.set_margin_all(10);
        preview.set_overflow(gtk::Overflow::Hidden);
        let picture = gtk::Picture::builder()
            .content_fit(gtk::ContentFit::Contain)
            .build();
        // An overlay prevents a 4K texture's natural size from growing the window.
        preview.add_overlay(&picture);
        let status = gtk::Label::builder()
            .wrap(true)
            .justify(gtk::Justification::Center)
            .build();
        preview.add_overlay(&status);
        column.append(&preview);

        let bar = gtk::Box::new(gtk::Orientation::Horizontal, 6);
        bar.set_margin_start(12);
        bar.set_margin_end(12);
        bar.set_margin_bottom(8);
        let cameras = gtk::DropDown::from_strings(&[]);
        cameras.set_hexpand(true);
        cameras.set_tooltip_text(Some("Select camera"));
        let updating = std::rc::Rc::new(std::cell::Cell::new(false));
        let busy = updating.clone();
        let select = input.clone();
        cameras.connect_selected_notify(move |list| {
            if !busy.get() && list.selected() != gtk::INVALID_LIST_POSITION {
                select.emit(Message::Select(list.selected() as usize));
            }
        });
        bar.append(&cameras);
        for (icon, label, quit) in [
            ("view-fullscreen-symbolic", "Open Iris", false),
            ("application-exit-symbolic", "Quit Iris", true),
        ] {
            let button = gtk::Button::from_icon_name(icon);
            button.set_tooltip_text(Some(label));
            button.add_css_class("flat");
            let sender = input.clone();
            button.connect_clicked(move |_| {
                sender.emit(if quit {
                    Message::Quit
                } else {
                    Message::Show(None)
                })
            });
            bar.append(&button);
        }
        column.append(&bar);
        let sharing = gtk::Box::new(gtk::Orientation::Horizontal, 8);
        sharing.set_margin_start(16);
        sharing.set_margin_end(16);
        sharing.set_margin_bottom(10);
        let label = gtk::Label::builder()
            .label("Virtual camera")
            .xalign(0.0)
            .hexpand(true)
            .build();
        sharing.append(&label);
        let toggle = gtk::Switch::new();
        share
            .bind_property("active", &toggle, "active")
            .bidirectional()
            .sync_create()
            .build();
        sharing.append(&toggle);
        column.append(&sharing);
        column.append(&gtk::Separator::new(gtk::Orientation::Horizontal));
        let holder = gtk::Box::new(gtk::Orientation::Vertical, 0);
        holder.set_vexpand(true);
        column.append(&holder);

        let keys = gtk::EventControllerKey::new();
        let weak = window.downgrade();
        keys.connect_key_pressed(move |_, key, _, _| {
            if key == gdk::Key::Escape
                && let Some(window) = weak.upgrade()
            {
                window.set_visible(false);
                return glib::Propagation::Stop;
            }
            glib::Propagation::Proceed
        });
        window.add_controller(keys);
        window.connect_is_active_notify(|window| {
            if !window.is_active() {
                window.set_visible(false);
            }
        });
        let action = gio::SimpleAction::new("compact", None);
        action.connect_activate(move |_, _| input.emit(Message::Compact));
        app.add_action(&action);
        Self {
            window,
            picture,
            status,
            cameras,
            updating,
            holder,
        }
    }

    pub fn toggle(&self) {
        if self.window.is_visible() {
            self.hide();
        } else {
            self.window.present();
        }
    }

    pub fn hide(&self) {
        self.window.set_visible(false);
    }

    pub fn set_cameras(&self, cameras: &[Camera], selected: Option<usize>) {
        self.updating.set(true);
        let names: Vec<_> = cameras.iter().map(Camera::name).collect();
        self.cameras.set_model(Some(&gtk::StringList::new(&names)));
        self.cameras
            .set_selected(selected.map_or(gtk::INVALID_LIST_POSITION, |i| i as u32));
        self.cameras.set_sensitive(!names.is_empty());
        self.updating.set(false);
    }

    pub fn set_panel(&self, panel: Option<&ControlsPanel>) {
        if let Some(old) = self.holder.first_child() {
            self.holder.remove(&old);
        }
        if let Some(panel) = panel {
            self.holder.append(&panel.page);
        }
    }

    pub fn set_frame(&self, frame: Option<&gdk::Texture>, status: &str) {
        self.picture.set_paintable(frame);
        self.status.set_visible(frame.is_none());
        if frame.is_none() {
            self.status.set_label(status);
        }
    }
}
