//! The GTK window: a list of cameras on the left, and the chosen camera's
//! preview and controls on the right.

mod controls;
mod preview;

use std::sync::Arc;
use std::time::Duration;

use relm4::adw::prelude::*;
use relm4::gtk::{gdk, glib};
use relm4::{ComponentParts, ComponentSender, RelmApp, RelmWidgetExt, SimpleComponent, adw, gtk};

use iris::controls::{CameraControl, WriteResult, Writer};
use iris::device::v4l2::VideoDevice;
use iris::device::{self, Camera};
use iris::profiles::{self, Profile};

use controls::ControlsPanel;
use preview::Preview;

/// How often to read the controls again, to show changes the camera makes
/// itself, such as the ISO chosen by auto exposure.
const REFRESH_INTERVAL: Duration = Duration::from_secs(1);

pub const APP_ID: &str = "io.github.rhinoceraptor.Iris";

/// Opens the window and runs until it's closed.
pub fn run() {
    // Our own arguments were already parsed; don't let GTK see them.
    let app = RelmApp::new(APP_ID).with_args(Vec::new());
    app.run::<App>(());
}

struct App {
    cameras: Vec<Camera>,
    selected: Option<usize>,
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
    /// Holds the selected camera's controls panel.
    controls_holder: gtk::Box,
    toasts: adw::ToastOverlay,
}

/// The selected camera, open, with its preview and controls.
struct Session {
    device: Arc<VideoDevice>,
    camera: Camera,
    controls: Vec<CameraControl>,
    panel: ControlsPanel,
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
    Select(usize),
    FrameReady,
    PreviewFailed(String),
    /// The user changed a control in the panel: its index, and the new value.
    ControlChanged(usize, i64),
    Written(WriteResult),
    Refresh,
}

#[relm4::component]
impl SimpleComponent for App {
    type Init = ();
    type Input = Message;
    type Output = ();

    view! {
        adw::ApplicationWindow {
            set_title: Some("iris"),
            set_default_size: (1100, 700),

            adw::NavigationSplitView {
                #[wrap(Some)]
                set_sidebar = &adw::NavigationPage {
                    set_title: "Cameras",

                    adw::ToolbarView {
                        add_top_bar = &adw::HeaderBar {},

                        #[name = "camera_list"]
                        gtk::ListBox {
                            add_css_class: "navigation-sidebar",
                            connect_row_activated[sender] => move |_, row| {
                                sender.input(Message::Select(row.index() as usize));
                            },
                        },
                    },
                },

                #[wrap(Some)]
                set_content = &adw::NavigationPage {
                    #[watch]
                    set_title: model.selected_camera().map(Camera::name).unwrap_or("iris"),

                    adw::ToolbarView {
                        add_top_bar = &adw::HeaderBar {},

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
        let mut model = App {
            cameras,
            selected: None,
            error,
            profile_directory: None,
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
        if let Some(index) = selected {
            model.select(index, &sender);
        }
        let controls_holder = model.controls_holder.clone();
        let toasts = model.toasts.clone();
        let widgets = view_output!();

        let input = sender.input_sender().clone();
        glib::timeout_add_local(REFRESH_INTERVAL, move || {
            input.emit(Message::Refresh);
            glib::ControlFlow::Continue
        });

        for camera in &model.cameras {
            let row = adw::ActionRow::builder()
                .title(camera.name())
                .subtitle(camera.usb.id.to_string())
                .activatable(true)
                .build();
            widgets.camera_list.append(&row);
        }
        if let Some(index) = model.selected {
            let row = widgets.camera_list.row_at_index(index as i32);
            widgets.camera_list.select_row(row.as_ref());
        }

        ComponentParts { model, widgets }
    }

    fn update(&mut self, message: Self::Input, sender: ComponentSender<Self>) {
        match message {
            Message::Select(index) => self.select(index, &sender),
            Message::FrameReady => {
                let Some(session) = &mut self.session else {
                    return;
                };
                if let Some(frame) = session.preview.as_ref().and_then(Preview::take_frame) {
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
        }
    }
}

impl App {
    /// Switches to another camera: stops the old preview, and starts one for
    /// the new camera.
    fn select(&mut self, index: usize, sender: &ComponentSender<Self>) {
        let Some(camera) = self.cameras.get(index).cloned() else {
            return;
        };
        self.selected = Some(index);
        // Close the old camera before opening the new one.
        self.save_profile();
        if let Some(session) = self.session.take() {
            self.controls_holder.remove(&session.panel.page);
        }
        self.frame = None;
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
        let panel = {
            let input = sender.input_sender().clone();
            ControlsPanel::new(&controls, move |index, value| {
                input.emit(Message::ControlChanged(index, value));
            })
        };
        self.controls_holder.append(&panel.page);
        let writer = {
            let input = sender.input_sender().clone();
            Writer::start(device.clone(), camera.clone(), move |result| {
                input.emit(Message::Written(result));
            })
        };
        let preview = {
            let input = sender.input_sender().clone();
            Preview::start(device.clone(), move |event| {
                let message = match event {
                    preview::Event::FrameReady => Message::FrameReady,
                    preview::Event::Failed(error) => Message::PreviewFailed(error),
                };
                input.emit(message);
            })
        };
        self.session = Some(Session {
            device,
            camera,
            controls,
            panel,
            writer,
            preview: Some(preview),
            profile,
            profile_changed: false,
            profile_applied: false,
        });
        self.refresh_controls();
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
        let values: Vec<Option<i64>> = session
            .controls
            .iter()
            .map(|control| control.read(&session.device, &session.camera).ok())
            .collect();
        session.panel.show(&session.controls, &values);
    }

    fn selected_camera(&self) -> Option<&Camera> {
        self.selected.and_then(|index| self.cameras.get(index))
    }

    fn status_title(&self) -> String {
        if self.error.is_some() {
            return "Couldn't list the cameras".to_string();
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
        let camera = self.selected_camera()?;
        Some(format!(
            "{}, firmware {}. Starting the preview…",
            camera.usb.id,
            camera.usb.firmware_version()
        ))
    }
}
