//! StatusNotifierItem for GNOME AppIndicator and other Linux trays.
//! GTK owns the session. Only menu state and commands cross the thread boundary.
use iris::controls::SoftwareControl;
use ksni::TrayMethods;
use ksni::menu::{CheckmarkItem, MenuItem, RadioGroup, RadioItem, StandardItem};

use super::{APP_ID, App, Message};

#[derive(Debug, Clone, PartialEq, Eq)]
pub(super) struct State {
    shell_panel: bool,
    cameras: Vec<String>,
    selected: Option<usize>,
    live: bool,
    virtual_camera: bool,
    mirror: bool,
    blur: bool,
}

impl State {
    pub fn read(app: &App) -> Self {
        let settings = app
            .session
            .as_ref()
            .map(|s| *s.software.lock().unwrap())
            .unwrap_or_default();
        Self {
            shell_panel: app.shell_panel,
            cameras: app
                .cameras
                .iter()
                .map(|c| c.name().replace('_', "__"))
                .collect(),
            selected: app.selected,
            live: app.session.as_ref().is_some_and(|s| s.preview.is_some()),
            virtual_camera: app.virtual_camera.is_active(),
            mirror: settings.mirror,
            blur: settings.background_blur > 0.0,
        }
    }
}

struct Indicator {
    input: relm4::Sender<Message>,
    state: State,
}

pub(super) fn start(input: relm4::Sender<Message>) -> relm4::Sender<State> {
    let (tx, rx) = relm4::channel();
    relm4::spawn(async move {
        let Some(state) = rx.recv().await else { return };
        let indicator = Indicator {
            input: input.clone(),
            state,
        };
        let handle = match indicator.spawn().await {
            Ok(handle) => handle,
            Err(error) => {
                eprintln!("iris: tray unavailable: {error}");
                return;
            }
        };
        input.emit(Message::TrayAvailable(true));
        while let Some(state) = rx.recv().await {
            if handle.update(|tray| tray.state = state).await.is_none() {
                input.emit(Message::TrayAvailable(false));
                break;
            }
        }
    });
    tx
}

impl ksni::Tray for Indicator {
    fn id(&self) -> String {
        APP_ID.into()
    }
    fn title(&self) -> String {
        "Iris".into()
    }
    fn status(&self) -> ksni::Status {
        if self.state.shell_panel {
            ksni::Status::Passive
        } else {
            ksni::Status::Active
        }
    }
    fn icon_name(&self) -> String {
        let path = relm4::gtk::glib::user_data_dir()
            .join(format!("icons/hicolor/scalable/apps/{APP_ID}.svg"));
        if path.is_file() {
            path.to_string_lossy().into_owned()
        } else {
            APP_ID.into()
        }
    }

    fn tray_unavailable(&self, _: ksni::Error) -> bool {
        self.input.emit(Message::TrayAvailable(false));
        true
    }
    fn tray_available(&self) {
        self.input.emit(Message::TrayAvailable(true));
    }

    fn activate(&mut self, _: i32, _: i32, token: Option<String>) {
        self.input.emit(Message::Show(token));
    }

    fn menu(&self) -> Vec<MenuItem<Self>> {
        let state = &self.state;
        let mut items = vec![
            StandardItem {
                label: "Quick controls".into(),
                activate: Box::new(|tray: &mut Self, _| tray.input.emit(Message::Compact)),
                ..Default::default()
            }
            .into(),
            StandardItem {
                label: "Open Iris".into(),
                activate: Box::new(|tray: &mut Self, token| tray.input.emit(Message::Show(token))),
                ..Default::default()
            }
            .into(),
            MenuItem::Separator,
        ];
        if state.cameras.is_empty() {
            items.push(
                StandardItem {
                    label: "No cameras connected".into(),
                    enabled: false,
                    ..Default::default()
                }
                .into(),
            );
        } else {
            items.push(
                RadioGroup {
                    options: state
                        .cameras
                        .iter()
                        .map(|name| RadioItem {
                            label: name.clone(),
                            ..Default::default()
                        })
                        .collect(),
                    selected: state.selected.unwrap_or(usize::MAX),
                    select: Box::new(|tray: &mut Self, index, _| {
                        if tray.state.selected != Some(index) || !tray.state.live {
                            tray.input.emit(Message::Select(index));
                        }
                    }),
                }
                .into(),
            );
        }
        items.push(MenuItem::Separator);
        items.push(
            CheckmarkItem {
                label: "Virtual camera".into(),
                enabled: state.live || state.virtual_camera,
                checked: state.virtual_camera,
                activate: Box::new(|tray: &mut Self, _| tray.input.emit(Message::ToggleVirtual)),
                ..Default::default()
            }
            .into(),
        );
        for (label, effect, checked) in [
            ("Mirror", SoftwareControl::Mirror, state.mirror),
            (
                "Background blur",
                SoftwareControl::BackgroundBlur,
                state.blur,
            ),
        ] {
            items.push(
                CheckmarkItem {
                    label: label.into(),
                    enabled: state.live,
                    checked,
                    activate: Box::new(move |tray: &mut Self, _| {
                        tray.input.emit(Message::ToggleEffect(effect))
                    }),
                    ..Default::default()
                }
                .into(),
            );
        }
        items.push(MenuItem::Separator);
        items.push(
            StandardItem {
                label: "Quit Iris".into(),
                activate: Box::new(|tray: &mut Self, _| tray.input.emit(Message::Quit)),
                ..Default::default()
            }
            .into(),
        );
        items
    }
}
