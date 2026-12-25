//! The GTK window: a list of cameras on the left, and the chosen camera's
//! preview and controls on the right.

mod preview;

use std::sync::Arc;

use relm4::adw::prelude::*;
use relm4::gtk::gdk;
use relm4::{ComponentParts, ComponentSender, RelmApp, RelmWidgetExt, SimpleComponent, adw, gtk};

use iris::device::v4l2::VideoDevice;
use iris::device::{self, Camera};

use preview::Preview;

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
    /// The selected camera's preview, while it's streaming.
    preview: Option<Preview>,
    /// The newest frame shown.
    frame: Option<gdk::Texture>,
    /// Why the selected camera can't be shown, if it can't.
    preview_error: Option<String>,
}

#[derive(Debug)]
enum Message {
    Select(usize),
    FrameReady,
    PreviewFailed(String),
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

                        gtk::Stack {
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
            preview: None,
            frame: None,
            preview_error: None,
        };
        if let Some(index) = selected {
            model.select(index, &sender);
        }
        let widgets = view_output!();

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
                if let Some(frame) = self.preview.as_ref().and_then(Preview::take_frame) {
                    self.frame = Some(frame);
                }
            }
            Message::PreviewFailed(error) => {
                self.preview = None;
                self.frame = None;
                self.preview_error = Some(error);
            }
        }
    }
}

impl App {
    /// Switches to another camera: stops the old preview, and starts one for
    /// the new camera.
    fn select(&mut self, index: usize, sender: &ComponentSender<Self>) {
        let Some(camera) = self.cameras.get(index) else {
            return;
        };
        self.selected = Some(index);
        // Stop the old stream before opening the new one.
        self.preview = None;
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
        let input = sender.input_sender().clone();
        self.preview = Some(Preview::start(device, move |event| {
            let message = match event {
                preview::Event::FrameReady => Message::FrameReady,
                preview::Event::Failed(error) => Message::PreviewFailed(error),
            };
            input.emit(message);
        }));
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
