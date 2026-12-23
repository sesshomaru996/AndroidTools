use crate::{
    pairing,
    theme::{self, icon, Tone},
};
use eframe::egui::*;
use std::sync::{
    atomic::{AtomicBool, Ordering},
    mpsc, Arc,
};

type Outcome = Result<String, String>;

/// Card-style frame for modal dialogs.
pub(crate) fn modal_frame(ctx: &Context) -> Frame {
    let p = theme::pal_ctx(ctx);
    Frame::new()
        .fill(p.surface)
        .corner_radius(theme::CARD_RADIUS)
        .inner_margin(20)
        .stroke(Stroke::new(1_f32, p.border))
}

fn step(ui: &mut Ui, number: &str, text: &str) {
    ui.horizontal_top(|ui| {
        theme::pill(ui, Tone::Good, number);
        ui.add(Label::new(text).wrap());
    });
}

#[derive(Default)]
pub struct Pairing {
    pub open: bool,
    address: String,
    code: String,
    qr: bool,
    texture: Option<TextureHandle>,
    pending: Option<mpsc::Receiver<Outcome>>,
    cancel: Arc<AtomicBool>,
    result: Option<Outcome>,
}

impl Pairing {
    pub fn close(&mut self) {
        self.cancel.store(true, Ordering::Relaxed);
        *self = Self::default();
    }

    fn start(&mut self, ctx: Context, task: impl FnOnce(&AtomicBool) -> Outcome + Send + 'static) {
        self.result = None;
        let (tx, rx) = mpsc::channel();
        self.pending = Some(rx);
        let cancel = self.cancel.clone();
        std::thread::spawn(move || {
            let _ = tx.send(task(&cancel));
            ctx.request_repaint();
        });
    }

    fn new_qr(&mut self, ctx: &Context) {
        match pairing::Qr::new() {
            Ok(qr) => {
                self.texture = Some(ctx.load_texture(
                    "Wireless debugging",
                    qr.image.clone(),
                    TextureOptions::NEAREST,
                ));
                self.start(ctx.clone(), move |cancel| qr.wait(cancel));
            }
            Err(error) => self.result = Some(Err(error)),
        }
    }

    fn manual(&mut self, ui: &mut Ui) {
        step(ui, "3", "Choose “Pair device with pairing code” on your phone.");
        theme::muted(
            ui,
            "Use the port in that dialog, not the connection port.",
        );
        ui.add_enabled_ui(self.pending.is_none(), |ui| {
            ui.horizontal(|ui| {
                ui.vertical(|ui| {
                    ui.label(theme::strong("Pairing IP:port", 13.));
                    ui.add(theme::input(&mut self.address, "IP:port", 220.));
                });
                ui.vertical(|ui| {
                    ui.label(theme::strong("Pairing code", 13.));
                    ui.add(theme::input(&mut self.code, "6 digits", 120.).password(true));
                });
            });
            if theme::primary(ui, icon::LINK, "Pair and connect").clicked() {
                let address = self.address.clone();
                let code = std::mem::take(&mut self.code);
                self.start(ui.ctx().clone(), move |_| pairing::pair(&address, &code));
            }
        });
    }

    pub fn show(&mut self, ctx: &Context) {
        if !self.open {
            return;
        }
        if let Some(rx) = &self.pending {
            self.result = match rx.try_recv() {
                Ok(result) => Some(result),
                Err(mpsc::TryRecvError::Disconnected) => {
                    Some(Err("Pairing stopped unexpectedly.".into()))
                }
                Err(mpsc::TryRecvError::Empty) => None,
            };
            if self.result.is_some() {
                self.pending = None;
                self.texture = None;
            }
        }
        let frame = modal_frame(ctx);
        let modal = Modal::new(Id::new("pair-device"))
            .frame(frame)
            .show(ctx, |ui| {
                ui.set_width(410.);
                let p = theme::pal(ui);
                ui.horizontal(|ui| {
                    ui.label(
                        RichText::new(icon::DEVICE_MOBILE)
                            .size(24.)
                            .color(p.accent),
                    );
                    ui.heading("Pair a device");
                    ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
                        if theme::icon_button(ui, icon::X, "Close").clicked() {
                            self.open = false;
                        }
                    });
                });
                let mut qr = self.qr;
                if theme::segmented(
                    ui,
                    &mut qr,
                    &[
                        (false, icon::PASSWORD, "Pairing code"),
                        (true, icon::QR_CODE, "QR code"),
                    ],
                ) {
                    self.close();
                    self.open = true;
                    self.qr = qr;
                    if qr {
                        self.new_qr(ctx);
                    }
                }
                step(
                    ui,
                    "1",
                    "On Android 11 or newer, join the same Wi-Fi network as this computer.",
                );
                step(ui, "2", "Open Developer options > Wireless debugging.");
                if self.qr {
                    step(ui, "3", "Choose “Pair device with QR code” and scan below.");
                    if let Some(texture) = &self.texture {
                        ui.vertical_centered(|ui| {
                            // Phone cameras need a light quiet zone, also in dark mode.
                            Frame::new()
                                .fill(Color32::WHITE)
                                .corner_radius(theme::RADIUS)
                                .inner_margin(12)
                                .show(ui, |ui| {
                                    ui.image(texture);
                                });
                        });
                    } else if theme::primary(
                        ui,
                        icon::ARROWS_CLOCKWISE,
                        "Generate new QR code",
                    )
                    .clicked()
                    {
                        self.new_qr(ctx);
                    }
                } else {
                    self.manual(ui);
                }
                if self.pending.is_some() {
                    ui.horizontal(|ui| {
                        ui.spinner();
                        ui.label(if self.qr {
                            "Waiting for device…"
                        } else {
                            "Pairing…"
                        });
                    });
                }
                if let Some(result) = &self.result {
                    match result {
                        Ok(msg) => theme::banner(ui, Tone::Good, msg),
                        Err(msg) => theme::banner(ui, Tone::Bad, msg),
                    }
                }
            });
        if !self.open || modal.should_close() {
            self.close();
        }
    }
}

#[test]
fn escape_clears_pairing_code_and_signals_cancellation() {
    let ctx = Context::default();
    theme::install(&ctx);
    let mut dialog = Pairing {
        open: true,
        code: "012345".into(),
        ..Default::default()
    };
    let cancel = dialog.cancel.clone();
    let _ = ctx.run(RawInput::default(), |ctx| dialog.show(ctx));
    assert!(dialog.open);
    let mut input = RawInput::default();
    input.events.push(Event::Key {
        key: Key::Escape,
        physical_key: None,
        pressed: true,
        repeat: false,
        modifiers: Modifiers::NONE,
    });
    let _ = ctx.run(input, |ctx| dialog.show(ctx));
    assert!(!dialog.open && dialog.code.is_empty());
    assert!(cancel.load(Ordering::Relaxed));
}
