//! The GTK window: a camera menu above the preview and controls.

mod compact;
mod controls;
mod preview;
mod tray;

use std::sync::Arc;
use std::time::Duration;

use relm4::adw::prelude::*;
use relm4::gtk::{gdk, glib};
use relm4::{ComponentParts, ComponentSender, RelmApp, RelmWidgetExt, SimpleComponent, adw, gtk};

use iris::controls::{CameraControl, Provider, SoftwareControl, WriteResult, Writer};
use iris::device::hotplug::{self, HotplugMonitor};
use iris::device::v4l2::VideoDevice;
use iris::device::{self, Camera};
use iris::pipeline;
use iris::profiles::{self, Profile, Settings};

use controls::ControlsPanel;
use preview::Preview;

/// How often to read the controls again, to show changes the camera makes
/// itself, such as the ISO chosen by auto exposure.
const REFRESH_INTERVAL: Duration = Duration::from_secs(1);

/// How many times to list the cameras again after a hotplug event when
/// listing fails, as it can while udev is still setting up a new camera.
const RELIST_ATTEMPTS: u32 = 5;

pub const APP_ID: &str = "io.github.rhinoceraptor.Iris";

/// Closing the window keeps the session alive while a tray host is available.
pub fn run() {
    // Our own arguments were already parsed; don't let GTK see them.
    let app = RelmApp::new(APP_ID)
        .with_args(Vec::new())
        .visible_on_activate(false);
    app.run::<App>(());
}

struct App {
    window: adw::ApplicationWindow,
    compact: compact::Compact,
    shell_panel: bool,
    tray_available: bool,
    tray: relm4::Sender<tray::State>,
    last_menu: Option<tray::State>,
    blur_strength: i64,
    cameras: Vec<Camera>,
    selected: Option<usize>,
    /// The camera the user chose, kept while it's unplugged so we can open it
    /// again when it comes back.
    chosen: Option<Camera>,
    /// Set while a hotplug event is waiting for `hotplug::SETTLE_TIME` before
    /// we list the cameras again.
    relist_pending: bool,
    camera_list: gtk::ListBox,
    /// Set when listing the cameras failed, to show in place of the list.
    error: Option<String>,
    /// The selected camera, opened.
    session: Option<Session>,
    /// The newest frame shown.
    frame: Option<gdk::Texture>,
    /// Why the selected camera can't be shown, if it can't.
    preview_error: Option<String>,
    /// Where profiles are saved, or `None` if we couldn't work it out.
    profile_directory: Option<std::path::PathBuf>,
    /// Whether the PipeWire virtual camera is switched on. It follows the
    /// selected camera.
    virtual_camera: gtk::Switch,
    /// iris's own settings, such as whether the virtual camera is on.
    settings: Settings,
    /// Where `settings` are saved, or `None` if we couldn't work it out.
    settings_path: Option<std::path::PathBuf>,
    /// Set when the virtual camera failed and we turned the switch off, so
    /// that turning it off isn't saved as the user's choice.
    virtual_camera_failed: bool,
    /// Holds the selected camera's controls panel.
    controls_holder: gtk::Box,
    toasts: adw::ToastOverlay,
}

/// The selected camera, open, with its preview and controls.
struct Session {
    device: Arc<VideoDevice>,
    /// The software controls' settings, shared with the preview thread.
    software: Arc<std::sync::Mutex<pipeline::Settings>>,
    camera: Camera,
    controls: Vec<CameraControl>,
    panel: ControlsPanel,
    compact_panel: ControlsPanel,
    writer: Writer,
    /// The preview, while it's streaming. Insta360 cameras also need this
    /// stream for their vendor controls to take effect.
    preview: Option<Preview>,
    /// The camera's saved settings, with the user's changes since.
    profile: Profile,
    /// Set when the profile has changes not yet saved.
    profile_changed: bool,
    /// Set once the profile has been applied. We wait for the first frame,
    /// since Insta360 cameras ignore vendor writes until they're streaming.
    profile_applied: bool,
}

#[derive(Debug)]
enum Message {
    TrayAvailable(bool),
    ShellPanel(bool),
    Compact,
    Show(Option<String>),
    ToggleVirtual,
    ToggleEffect(SoftwareControl),
    Quit,
    Select(usize),
    FrameReady,
    PreviewFailed(String),
    /// The user changed a control in the panel: its index, and the new value.
    ControlChanged(usize, i64),
    Written(WriteResult),
    Refresh,
    /// The user switched the virtual camera on or off.
    VirtualCamera(bool),
    VirtualCameraFailed(String),
    /// The GPU pipeline couldn't start, so software controls do nothing.
    PipelineFailed(String),
    /// The chosen colour filter couldn't be loaded.
    LutFailed(String),
    /// Person segmentation couldn't start, so background blur is off.
    SegmentationFailed(String),
    /// A video device was plugged in or unplugged.
    DevicesChanged,
    /// Time to list the cameras again; the number counts attempts.
    Relist(u32),
}

#[relm4::component]
impl SimpleComponent for App {
    type Init = ();
    type Input = Message;
    type Output = ();

    view! {
        adw::ApplicationWindow {
            #[watch]
            set_title: Some(model.selected_camera().map(Camera::name).unwrap_or("iris")),
            set_icon_name: Some(APP_ID),
            set_default_size: (1100, 700),

            adw::ToolbarView {
                add_top_bar = &adw::HeaderBar {
                    pack_start = &gtk::MenuButton {
                        set_icon_name: "open-menu-symbolic",
                        set_tooltip_text: Some("Select camera"),
                        #[watch]
                        set_sensitive: !model.cameras.is_empty(),

                        #[wrap(Some)]
                        set_popover = &gtk::Popover {
                            gtk::ScrolledWindow {
                                set_hscrollbar_policy: gtk::PolicyType::Never,
                                set_width_request: 300,
                                set_max_content_height: 360,
                                set_propagate_natural_height: true,

                                #[local_ref]
                                camera_list -> gtk::ListBox {
                                    add_css_class: "navigation-sidebar",
                                    connect_row_activated[sender] => move |list, row| {
                                        if let Some(menu) = list.ancestor(gtk::Popover::static_type()) {
                                            menu.downcast::<gtk::Popover>().unwrap().popdown();
                                        }
                                        sender.input(Message::Select(row.index() as usize));
                                    },
                                },
                            },
                        },
                    },

                    pack_end = &gtk::Box {
                        set_spacing: 6,
                        set_tooltip_text: Some("Offer this camera to other apps as a PipeWire camera named \"iris\""),
                        gtk::Label {
                            set_label: "Virtual camera",
                        },
                        // Setting active on every preview frame interrupts GTK's click animation.
                        #[local_ref]
                        virtual_camera -> gtk::Switch {
                            set_valign: gtk::Align::Center,
                            connect_active_notify[sender] => move |switch| {
                                sender.input(Message::VirtualCamera(switch.is_active()));
                            },
                        },
                    },
                },
                #[local_ref]
                toasts -> adw::ToastOverlay {
                    gtk::Box {
                        gtk::Stack {
                            set_hexpand: true,

                            add_named[Some("status")] = &adw::StatusPage {
                                #[watch]
                                set_title: &model.status_title(),
                                #[watch]
                                set_description: model.status_description().as_deref(),
                                set_icon_name: Some("camera-web-symbolic"),
                                set_vexpand: true,
                            },

                            add_named[Some("preview")] = &gtk::Picture {
                                #[watch]
                                set_paintable: model.frame.as_ref(),
                                set_content_fit: gtk::ContentFit::Contain,
                                set_margin_all: 12,
                            },

                            // After the pages: relm4 sets properties in the
                            // order written, and the page must exist first.
                            #[watch]
                            set_visible_child_name: if model.frame.is_some() { "preview" } else { "status" },
                        },

                        gtk::Separator {
                            #[watch]
                            set_visible: model.session.is_some(),
                        },

                        #[local_ref]
                        controls_holder -> gtk::Box {
                            set_width_request: 440,
                            #[watch]
                            set_visible: model.session.is_some(),
                        },
                    },
                },
            },
        }
    }

    fn init(
        _init: Self::Init,
        root: Self::Root,
        sender: ComponentSender<Self>,
    ) -> ComponentParts<Self> {
        let (cameras, error) = match device::list_cameras() {
            Ok(cameras) => (cameras, None),
            Err(error) => (Vec::new(), Some(format!("{error:#}"))),
        };
        // Start on the first camera, as there's nothing else to show.
        let selected = if cameras.is_empty() { None } else { Some(0) };
        let app = relm4::main_application();
        let quit = gtk::gio::SimpleAction::new("quit", None);
        let input = sender.input_sender().clone();
        quit.connect_activate(move |_, _| input.emit(Message::Quit));
        app.add_action(&quit);
        app.set_accels_for_action("app.quit", &["<Primary>q"]);
        let virtual_camera = gtk::Switch::new();
        let input = sender.input_sender().clone();
        let activate = input.clone();
        app.connect_activate(move |_| activate.emit(Message::Show(None)));
        if let Some(bus) = app.dbus_connection() {
            let appeared = input.clone();
            let vanished = input.clone();
            gtk::gio::bus_watch_name_on_connection(
                &bus,
                "io.github.rhinoceraptor.Iris.Panel",
                gtk::gio::BusNameWatcherFlags::NONE,
                move |_, _, _| appeared.emit(Message::ShellPanel(true)),
                move |_, _| vanished.emit(Message::ShellPanel(false)),
            );
        }
        // The hidden compact window also belongs to the application. Quit
        // explicitly on close when neither tray host can reopen the window.
        let close = input.clone();
        root.connect_close_request(move |window| {
            if !window.hides_on_close() {
                close.emit(Message::Quit);
                return glib::Propagation::Stop;
            }
            glib::Propagation::Proceed
        });
        let mut model = App {
            compact: compact::Compact::new(&app, &virtual_camera, input),
            shell_panel: false,
            tray_available: false,
            window: root.clone(),
            tray: tray::start(sender.input_sender().clone()),
            last_menu: None,
            blur_strength: 50,
            cameras,
            selected: None,
            chosen: None,
            relist_pending: false,
            camera_list: gtk::ListBox::new(),
            error,
            profile_directory: None,
            virtual_camera,
            settings: Settings::default(),
            settings_path: None,
            virtual_camera_failed: false,
            session: None,
            frame: None,
            preview_error: None,
            controls_holder: gtk::Box::new(gtk::Orientation::Vertical, 0),
            toasts: adw::ToastOverlay::new(),
        };
        match profiles::directory() {
            Ok(directory) => model.profile_directory = Some(directory),
            Err(error) => model.toast(&format!("Settings won't be saved: {error:#}")),
        }
        model.load_settings();
        if let Some(index) = selected {
            model.select(index, &sender);
        }
        let controls_holder = model.controls_holder.clone();
        let toasts = model.toasts.clone();
        let camera_list = model.camera_list.clone();
        let virtual_camera = model.virtual_camera.clone();
        let widgets = view_output!();
        model.fill_camera_list();
        model.sync_tray();
        model.watch_hotplug(&sender);

        let input = sender.input_sender().clone();
        glib::timeout_add_local(REFRESH_INTERVAL, move || {
            input.emit(Message::Refresh);
            glib::ControlFlow::Continue
        });

        ComponentParts { model, widgets }
    }

    fn update(&mut self, message: Self::Input, sender: ComponentSender<Self>) {
        let update_menu = !matches!(message, Message::FrameReady);
        match message {
            Message::TrayAvailable(available) => self.tray_available = available,
            Message::ShellPanel(available) => self.shell_panel = available,
            Message::Compact => self.compact.toggle(),
            Message::Show(token) => {
                if let Some(token) = token {
                    self.window.set_startup_id(&token);
                }
                self.compact.hide();
                self.window.present();
            }
            Message::Quit => {
                self.close_session();
                relm4::main_application().quit();
                return;
            }
            Message::ToggleVirtual => self
                .virtual_camera
                .set_active(!self.virtual_camera.is_active()),
            Message::ToggleEffect(effect) => {
                if let Some(session) = &self.session
                    && let Some(index) = session.controls.iter().position(
                        |c| matches!(c.provider, Provider::Software(control) if control == effect),
                    )
                {
                    let current = effect.get(&session.software.lock().unwrap());
                    let value = if current != 0 {
                        0
                    } else if effect == SoftwareControl::BackgroundBlur {
                        self.blur_strength
                    } else {
                        1
                    };
                    sender.input(Message::ControlChanged(index, value));
                }
            }
            Message::Select(index) => {
                self.select(index, &sender);
                self.camera_list
                    .select_row(self.camera_list.row_at_index(index as i32).as_ref());
            }
            Message::FrameReady => {
                let Some(session) = &mut self.session else {
                    return;
                };
                if let Some(frame) = session.preview.as_ref().and_then(Preview::take_frame) {
                    self.compact.set_frame(Some(&frame), "");
                    self.frame = Some(frame);
                }
                if !session.profile_applied {
                    session.profile_applied = true;
                    session.profile.apply(&session.controls, &session.writer);
                }
            }
            Message::PreviewFailed(error) => {
                if let Some(session) = &mut self.session {
                    session.preview = None;
                }
                self.frame = None;
                self.preview_error = Some(error);
            }
            Message::ControlChanged(index, value) => {
                if let Some(session) = &mut self.session
                    && let Some(control) = session.controls.get(index)
                {
                    session.writer.set(control, value);
                    session.profile.controls.insert(control.key.clone(), value);
                    session.profile_changed = true;
                }
            }
            Message::Written(WriteResult::Written { .. }) => {
                // Other controls may have changed with it: turning automatic
                // white balance off makes the temperature active.
                self.refresh_controls();
            }
            Message::Written(WriteResult::Failed { error, .. }) => {
                self.toast(&error);
                self.refresh_controls();
            }
            Message::Refresh => {
                self.save_profile();
                self.refresh_controls();
            }
            Message::VirtualCamera(on) => {
                if std::mem::take(&mut self.virtual_camera_failed) && !on {
                    // We turned the switch off ourselves; keep the user's
                    // choice so the next launch tries again.
                } else if on != self.settings.virtual_camera {
                    self.settings.virtual_camera = on;
                    self.save_settings();
                }
                let preview = self
                    .session
                    .as_ref()
                    .and_then(|session| session.preview.as_ref());
                if let Some(preview) = preview {
                    preview.set_virtual_camera(on);
                }
            }
            Message::VirtualCameraFailed(error) => {
                self.virtual_camera_failed = self.virtual_camera.is_active();
                self.virtual_camera.set_active(false);
                self.toast(&format!("The virtual camera couldn't start: {error}"));
            }
            Message::PipelineFailed(error) => {
                self.toast(&format!("iris's own effects are off: {error}"));
            }
            Message::LutFailed(error) => {
                self.toast(&format!("The colour filter couldn't be loaded: {error}"));
            }
            Message::SegmentationFailed(error) => {
                self.toast(&format!("Background blur couldn't start: {error}"));
            }
            Message::DevicesChanged => {
                // A camera's nodes each send their own events; list the
                // cameras once they've settled.
                if !self.relist_pending {
                    self.relist_pending = true;
                    let input = sender.input_sender().clone();
                    glib::timeout_add_local_once(hotplug::SETTLE_TIME, move || {
                        input.emit(Message::Relist(1));
                    });
                }
            }
            Message::Relist(attempt) => self.relist(attempt, &sender),
        }
        if update_menu {
            self.sync_tray();
        }
    }

    fn shutdown(&mut self, _: &mut Self::Widgets, _: relm4::Sender<Self::Output>) {
        self.close_session();
    }
}

impl App {
    fn sync_tray(&mut self) {
        self.window
            .set_hide_on_close(self.tray_available || self.shell_panel);
        if self.frame.is_none() {
            self.compact.set_frame(
                None,
                &self
                    .status_description()
                    .unwrap_or_else(|| self.status_title()),
            );
        }
        if let Some(session) = &self.session {
            let strength = SoftwareControl::BackgroundBlur.get(&session.software.lock().unwrap());
            if strength > 0 {
                self.blur_strength = strength;
            }
        }
        let state = tray::State::read(self);
        if self.last_menu.as_ref() != Some(&state) {
            self.last_menu = Some(state.clone());
            let _ = self.tray.send(state);
        }
    }

    /// Switches to another camera: stops the old preview, and starts one for
    /// the new camera.
    fn select(&mut self, index: usize, sender: &ComponentSender<Self>) {
        let Some(camera) = self.cameras.get(index).cloned() else {
            return;
        };
        self.blur_strength = 50;
        self.selected = Some(index);
        self.compact.set_cameras(&self.cameras, self.selected);
        self.chosen = Some(camera.clone());
        // Close the old camera before opening the new one.
        self.close_session();
        self.preview_error = None;

        let Some(node) = camera.capture_node() else {
            self.preview_error = Some(format!("{} has no video capture node", camera.name()));
            return;
        };
        let device = match VideoDevice::open(&node.path) {
            Ok(device) => Arc::new(device),
            Err(error) => {
                self.preview_error = Some(format!("{error:#}"));
                return;
            }
        };
        let controls = match iris::controls::list(&device, &camera) {
            Ok(controls) => controls,
            Err(error) => {
                self.toast(&format!("Couldn't list the controls: {error:#}"));
                Vec::new()
            }
        };
        let profile = match &self.profile_directory {
            Some(directory) => Profile::load(directory, &camera).unwrap_or_else(|error| {
                self.toast(&format!("Couldn't load the saved settings: {error:#}"));
                Profile::default()
            }),
            None => Profile::default(),
        };
        let make_panel = || {
            let input = sender.input_sender().clone();
            ControlsPanel::new(&controls, move |index, value| {
                input.emit(Message::ControlChanged(index, value));
            })
        };
        let panel = make_panel();
        let compact_panel = make_panel();
        self.compact.set_panel(Some(&compact_panel));
        self.controls_holder.append(&panel.page);
        let software = Arc::new(std::sync::Mutex::new(pipeline::Settings::default()));
        let writer = {
            let input = sender.input_sender().clone();
            Writer::start(
                device.clone(),
                camera.clone(),
                software.clone(),
                move |result| {
                    input.emit(Message::Written(result));
                },
            )
        };
        let preview = {
            let input = sender.input_sender().clone();
            let description = format!("iris: {}", camera.name());
            let options = preview::Options {
                description,
                virtual_camera: self.virtual_camera.is_active(),
                software: software.clone(),
            };
            Preview::start(device.clone(), options, move |event| {
                let message = match event {
                    preview::Event::FrameReady => Message::FrameReady,
                    preview::Event::VirtualCameraFailed(error) => {
                        Message::VirtualCameraFailed(error)
                    }
                    preview::Event::PipelineFailed(error) => Message::PipelineFailed(error),
                    preview::Event::LutFailed(error) => Message::LutFailed(error),
                    preview::Event::SegmentationFailed(error) => Message::SegmentationFailed(error),
                    preview::Event::Failed(error) => Message::PreviewFailed(error),
                };
                input.emit(message);
            })
        };
        self.session = Some(Session {
            device,
            software,
            camera,
            controls,
            panel,
            compact_panel,
            writer,
            preview: Some(preview),
            profile,
            profile_changed: false,
            profile_applied: false,
        });
        self.refresh_controls();
    }

    /// Closes the open camera, if there is one, saving its profile first.
    fn close_session(&mut self) {
        self.save_profile();
        if let Some(session) = self.session.take() {
            self.compact.set_panel(None);
            self.controls_holder.remove(&session.panel.page);
        }
        self.frame = None;
    }

    /// Watches for cameras being plugged in and unplugged.
    fn watch_hotplug(&self, sender: &ComponentSender<Self>) {
        let monitor = match HotplugMonitor::new() {
            Ok(monitor) => monitor,
            Err(error) => {
                self.toast(&format!("Cameras plugged in later won't show up: {error}"));
                return;
            }
        };
        let input = sender.input_sender().clone();
        // The thread runs until the process exits.
        std::thread::spawn(move || {
            loop {
                if let Err(error) = wait_for_readable(&monitor) {
                    eprintln!("iris: stopped watching for cameras: {error}");
                    return;
                }
                if let Ok(true) = monitor.video_devices_changed() {
                    input.emit(Message::DevicesChanged);
                }
            }
        });
    }

    /// Lists the cameras again after a hotplug event. Closes the chosen
    /// camera if it's gone, and opens it again if it has come back.
    fn relist(&mut self, attempt: u32, sender: &ComponentSender<Self>) {
        self.relist_pending = false;
        let cameras = match device::list_cameras() {
            Ok(cameras) => cameras,
            // udev may not have given us access to a new node yet.
            Err(_) if attempt < RELIST_ATTEMPTS => {
                let input = sender.input_sender().clone();
                glib::timeout_add_local_once(hotplug::SETTLE_TIME, move || {
                    input.emit(Message::Relist(attempt + 1));
                });
                return;
            }
            Err(error) => {
                self.toast(&format!("Couldn't list the cameras: {error:#}"));
                return;
            }
        };
        self.cameras = cameras;
        self.error = None;

        let chosen = self.chosen.clone();
        let found = chosen.as_ref().and_then(|chosen| {
            self.cameras
                .iter()
                .position(|camera| is_same_camera(camera, chosen))
        });
        match (found, chosen) {
            // The chosen camera is here. If its stream has stopped, it was
            // unplugged and plugged back in, so open it again.
            (Some(index), Some(_)) => {
                self.selected = Some(index);
                let stopped = self
                    .session
                    .as_ref()
                    .is_none_or(|session| session.preview.is_none());
                if stopped {
                    self.select(index, sender);
                }
            }
            // The chosen camera has gone. Keep `chosen` so we notice when it
            // comes back.
            (None, Some(_)) => {
                self.close_session();
                self.selected = None;
                self.preview_error = None;
            }
            // Nothing was chosen yet: open the first camera, if there's one
            // now.
            (_, None) => {
                if !self.cameras.is_empty() {
                    self.select(0, sender);
                }
            }
        }
        self.fill_camera_list();
    }

    /// Fills the camera menu from `cameras`, and selects the chosen camera's row.
    fn fill_camera_list(&self) {
        self.compact.set_cameras(&self.cameras, self.selected);
        while let Some(row) = self.camera_list.row_at_index(0) {
            self.camera_list.remove(&row);
        }
        for camera in &self.cameras {
            let row = adw::ActionRow::builder()
                .title(camera.name())
                .subtitle(camera.usb.id.to_string())
                .activatable(true)
                .build();
            self.camera_list.append(&row);
        }
        if let Some(index) = self.selected {
            let row = self.camera_list.row_at_index(index as i32);
            self.camera_list.select_row(row.as_ref());
        }
    }

    /// Saves the selected camera's profile, if it has unsaved changes.
    fn save_profile(&mut self) {
        let Some(session) = &mut self.session else {
            return;
        };
        let Some(directory) = &self.profile_directory else {
            return;
        };
        if !session.profile_changed {
            return;
        }
        session.profile_changed = false;
        if let Err(error) = session.profile.save(directory, &session.camera) {
            let message = format!("Couldn't save the settings: {error:#}");
            self.toast(&message);
        }
    }

    /// Loads iris's own settings and shows them, before the first camera
    /// opens so its preview starts with the virtual camera as it was.
    fn load_settings(&mut self) {
        let path = match Settings::path() {
            Ok(path) => path,
            Err(error) => {
                self.toast(&format!("Settings won't be saved: {error:#}"));
                return;
            }
        };
        match Settings::load(&path) {
            Ok(settings) => self.settings = settings,
            Err(error) => self.toast(&format!("Couldn't load the settings: {error:#}")),
        }
        self.settings_path = Some(path);
        self.virtual_camera.set_active(self.settings.virtual_camera);
    }

    fn save_settings(&self) {
        let Some(path) = &self.settings_path else {
            return;
        };
        if let Err(error) = self.settings.save(path) {
            self.toast(&format!("Couldn't save the settings: {error:#}"));
        }
    }

    fn toast(&self, message: &str) {
        self.toasts.add_toast(adw::Toast::new(message));
    }

    /// Reads every control from the camera and shows the values in the
    /// panel. Lists the controls again too, since whether each is active
    /// can change.
    fn refresh_controls(&mut self) {
        let Some(session) = &mut self.session else {
            return;
        };
        // Keep the old list if the new one doesn't match the panel; a camera
        // doesn't change which controls it has while open.
        if let Ok(controls) = iris::controls::list(&session.device, &session.camera)
            && session.panel.matches(&controls)
        {
            session.controls = controls;
        }
        let software = *session.software.lock().unwrap();
        let values: Vec<Option<i64>> = session
            .controls
            .iter()
            .map(|control| {
                control
                    .read(&session.device, &session.camera, &software)
                    .ok()
            })
            .collect();
        session.panel.show(&session.controls, &values);
        session.compact_panel.show(&session.controls, &values);
    }

    fn selected_camera(&self) -> Option<&Camera> {
        self.selected.and_then(|index| self.cameras.get(index))
    }

    fn status_title(&self) -> String {
        if self.error.is_some() {
            return "Couldn't list the cameras".to_string();
        }
        if self.selected.is_none()
            && let Some(chosen) = &self.chosen
        {
            return format!("{} was unplugged", chosen.name());
        }
        if self.cameras.is_empty() {
            return "No cameras found".to_string();
        }
        match self.selected_camera() {
            Some(camera) => camera.name().to_string(),
            None => "Choose a camera".to_string(),
        }
    }

    fn status_description(&self) -> Option<String> {
        if let Some(error) = &self.error {
            return Some(error.clone());
        }
        if let Some(error) = &self.preview_error {
            return Some(format!("The preview stopped: {error}"));
        }
        if self.selected.is_none() && self.chosen.is_some() {
            return Some("iris will open it again when it's plugged back in.".to_string());
        }
        let camera = self.selected_camera()?;
        Some(format!(
            "{}, firmware {}. Starting the preview…",
            camera.usb.id,
            camera.usb.firmware_version()
        ))
    }
}

/// Returns whether two listings are of the same physical camera: plugged into
/// the same USB port, or with the same serial number.
fn is_same_camera(a: &Camera, b: &Camera) -> bool {
    let same_port = a.usb.sysfs_path == b.usb.sysfs_path && a.usb.id == b.usb.id;
    let same_serial =
        a.usb.id == b.usb.id && a.usb.serial.is_some() && a.usb.serial == b.usb.serial;
    same_port || same_serial
}

/// Blocks until `fd` has something to read.
fn wait_for_readable(fd: &impl std::os::fd::AsFd) -> std::io::Result<()> {
    use std::os::fd::AsRawFd;
    let mut pollfd = libc::pollfd {
        fd: fd.as_fd().as_raw_fd(),
        events: libc::POLLIN,
        revents: 0,
    };
    loop {
        // SAFETY: we pass one pollfd, and say so.
        let ready = unsafe { libc::poll(&mut pollfd, 1, -1) };
        if ready > 0 {
            return Ok(());
        }
        let error = std::io::Error::last_os_error();
        if error.kind() != std::io::ErrorKind::Interrupted {
            return Err(error);
        }
    }
}
