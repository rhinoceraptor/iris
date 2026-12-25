//! The GTK window: a list of cameras on the left, and the chosen camera's
//! preview and controls on the right.

use relm4::adw::prelude::*;
use relm4::{ComponentParts, ComponentSender, RelmApp, SimpleComponent, adw, gtk};

use iris::device::{self, Camera};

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
}

#[derive(Debug)]
enum Message {
    Select(usize),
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

                        adw::StatusPage {
                            #[watch]
                            set_title: &model.status_title(),
                            #[watch]
                            set_description: model.status_description().as_deref(),
                            set_icon_name: Some("camera-web-symbolic"),
                            set_vexpand: true,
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
        let model = App {
            cameras,
            selected,
            error,
        };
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

    fn update(&mut self, message: Self::Input, _sender: ComponentSender<Self>) {
        match message {
            Message::Select(index) => {
                if index < self.cameras.len() {
                    self.selected = Some(index);
                }
            }
        }
    }
}

impl App {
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
        let camera = self.selected_camera()?;
        Some(format!(
            "{}, firmware {}. The preview and controls will go here.",
            camera.usb.id,
            camera.usb.firmware_version()
        ))
    }
}
