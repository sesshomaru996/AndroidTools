use crate::theme::{self, icon};
use eframe::egui::{Context, Modal, RichText, Ui, ViewportCommand};
use raw_window_handle::{HasWindowHandle, RawWindowHandle};
use serde::{Deserialize, Serialize};
use std::sync::{mpsc, Arc};
use tray_icon::{
    menu::{Menu, MenuEvent, MenuItem},
    Icon, MouseButton, MouseButtonState, TrayIcon, TrayIconBuilder, TrayIconEvent,
};
use windows::Win32::{
    Foundation::HWND,
    UI::WindowsAndMessaging::{ShowWindowAsync, SW_SHOW, SW_SHOWNOACTIVATE},
};

#[derive(Clone, Copy, PartialEq, Serialize, Deserialize)]
pub enum OnClose {
    Ask,
    Tray,
    Exit,
}

impl OnClose {
    pub fn ui(&mut self, ui: &mut Ui) {
        ui.vertical(|ui| {
            ui.label("When closing the manager");
            theme::segmented(
                ui,
                self,
                &[
                    (Self::Ask, icon::QUESTION, "Ask each time"),
                    (Self::Tray, icon::TRAY, "Minimize to tray"),
                    (Self::Exit, icon::SIGN_OUT, "Exit"),
                ],
            );
        });
    }
}

enum Action {
    Restore,
    Exit,
}

pub struct Tray {
    icon: Option<TrayIcon>,
    actions: mpsc::Receiver<Action>,
    asking: bool,
    exiting: bool,
}

impl Tray {
    pub fn new(cc: &eframe::CreationContext<'_>) -> Self {
        let RawWindowHandle::Win32(window) =
            cc.window_handle().expect("native manager window").as_raw()
        else {
            unreachable!("Windows only");
        };
        let hwnd = window.hwnd;
        let (tx, actions) = mpsc::channel();
        let context = cc.egui_ctx.clone();
        let send = move |action| {
            let show = if matches!(action, Action::Exit) {
                SW_SHOWNOACTIVATE
            } else {
                SW_SHOW
            };
            if tx.send(action).is_ok() {
                // Hidden Win32 windows don't receive the paint needed for egui's next update.
                unsafe {
                    let _ = ShowWindowAsync(HWND(hwnd.get() as _), show);
                }
                context.request_repaint();
            }
        };
        let click = send.clone();
        TrayIconEvent::set_event_handler(Some(move |event| {
            if matches!(
                event,
                TrayIconEvent::Click {
                    button: MouseButton::Left,
                    button_state: MouseButtonState::Up,
                    ..
                }
            ) {
                click(Action::Restore);
            }
        }));
        MenuEvent::set_event_handler(Some(Arc::new(move |event| match event.id.0.as_str() {
            "restore" => send(Action::Restore),
            "exit" => send(Action::Exit),
            _ => (),
        })));
        Self {
            icon: None,
            actions,
            asking: false,
            exiting: false,
        }
    }

    fn icon() -> Result<TrayIcon, Box<dyn std::error::Error>> {
        let menu = Menu::with_items(&[
            &MenuItem::with_id("restore", "Open AndroidTools", true, None),
            &MenuItem::with_id("exit", "Exit", true, None),
        ])?;
        let image = image::load_from_memory(include_bytes!("../assets/tray.png"))?.into_rgba8();
        let (width, height) = image.dimensions();
        Ok(TrayIconBuilder::new()
            .with_icon(Icon::from_rgba(image.into_raw(), width, height)?)
            .with_tooltip("AndroidTools")
            .with_menu(Box::new(menu))
            .with_menu_on_left_click(false)
            .build()?)
    }

    pub fn hidden(&mut self, ctx: &Context, mode: OnClose, notice: &mut String) -> bool {
        if let Ok(action) = self.actions.try_recv() {
            self.icon = None;
            match action {
                Action::Restore => {
                    ctx.send_viewport_cmd(ViewportCommand::Visible(true));
                    ctx.send_viewport_cmd(ViewportCommand::Minimized(false));
                    ctx.send_viewport_cmd(ViewportCommand::Focus);
                }
                Action::Exit => self.exiting = true,
            }
        }
        if self.exiting {
            ctx.send_viewport_cmd(ViewportCommand::Close);
            return true;
        }
        let mut hide = false;
        if ctx.input(|i| i.viewport().close_requested()) {
            if mode == OnClose::Exit {
                return true;
            }
            ctx.send_viewport_cmd(ViewportCommand::CancelClose);
            self.asking = mode == OnClose::Ask;
            hide = !self.asking;
        }
        if self.asking {
            let frame = crate::pairing_ui::modal_frame(ctx);
            let dialog = Modal::new("close-manager".into())
                .frame(frame)
                .show(ctx, |ui| {
                    ui.set_width(360.);
                    let accent = theme::pal(ui).accent;
                    ui.horizontal(|ui| {
                        ui.label(RichText::new(icon::SIGN_OUT).size(24.).color(accent));
                        ui.heading("Close AndroidTools?");
                    });
                    theme::muted(ui, "Independent mirror windows will stay open.");
                    ui.add_space(8.);
                    ui.horizontal_wrapped(|ui| {
                        hide = theme::primary(ui, icon::TRAY, "Minimize to tray").clicked();
                        if theme::danger(ui, icon::SIGN_OUT, "Exit").clicked() {
                            self.exiting = true;
                            ctx.send_viewport_cmd(ViewportCommand::Close);
                        }
                        if theme::button(ui, "", "Cancel").clicked() {
                            self.asking = false;
                        }
                    });
                });
            if dialog.should_close() {
                self.asking = false;
            }
        }
        if hide {
            self.asking = false;
            match Self::icon() {
                Ok(icon) => {
                    self.icon = Some(icon);
                    ctx.send_viewport_cmd(ViewportCommand::Visible(false));
                }
                Err(err) => {
                    *notice = format!("Could not minimize to tray: {err}");
                    self.asking = true;
                }
            }
        }
        self.icon.is_some()
    }
}

#[test]
fn tray_exit_bypasses_close_prompt() {
    use eframe::egui::{RawInput, ViewportEvent, ViewportId};

    let ctx = Context::default();
    theme::install(&ctx);
    let (tx, actions) = mpsc::channel();
    let mut tray = Tray {
        icon: None,
        actions,
        asking: false,
        exiting: false,
    };
    let mut input = RawInput::default();
    input
        .viewports
        .get_mut(&ViewportId::ROOT)
        .unwrap()
        .events
        .push(ViewportEvent::Close);
    let mut close = || {
        let output = ctx.run(input.clone(), |ctx| {
            tray.hidden(ctx, OnClose::Ask, &mut String::new());
        });
        output.viewport_output[&ViewportId::ROOT].commands.clone()
    };
    assert!(close().contains(&ViewportCommand::CancelClose));
    tx.send(Action::Exit).unwrap();
    let commands = close();
    assert!(commands.contains(&ViewportCommand::Close));
    assert!(!commands.contains(&ViewportCommand::CancelClose));
}
