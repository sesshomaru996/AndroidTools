//! Debug builds only. With `ANDROIDTOOLS_DEMO=<folder>` the app shows sample devices, never
//! contacts ADB, saves one PNG of every page in both themes, then exits.
use crate::{adb::Device, state, theme::Mode, App, Tab};
use eframe::egui::*;
use std::{cell::Cell, path::PathBuf};

thread_local!(static FRAME: Cell<usize> = const { Cell::new(0) });
/// Frames each page gets to settle its layout and animations.
const SETTLE: usize = 25;
const TABS: [Tab; 5] = [
    Tab::Devices,
    Tab::Tools,
    Tab::Build,
    Tab::Automation,
    Tab::Preferences,
];

fn folder() -> Option<PathBuf> {
    std::env::var_os("ANDROIDTOOLS_DEMO").map(PathBuf::from)
}
pub fn enabled() -> bool {
    folder().is_some()
}

/// `ANDROIDTOOLS_DEMO_SMALL=1` checks the minimum window size.
pub fn size() -> [f32; 2] {
    if enabled() && std::env::var_os("ANDROIDTOOLS_DEMO_SMALL").is_some() {
        [780., 550.]
    } else {
        [1160., 780.]
    }
}

/// Keeps real settings, build history and sessions out of the pictures.
pub fn isolate() {
    if let Some(folder) = folder() {
        std::env::set_var("LOCALAPPDATA", folder.join("data"));
        let dir = state::dir("R5CT10ABCDE");
        std::fs::create_dir_all(&dir).expect("demo folder");
        let now = std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .unwrap()
            .as_secs();
        let mut events = String::new();
        for (age, ok, tool, bytes, summary) in [
            (5400, true, "device", 412, "2 devices online"),
            (640, true, "snapshot", 1840, "42 nodes, com.example.shop"),
            (
                95,
                false,
                "wait",
                230,
                "Timed out waiting for text \"Order placed\"",
            ),
            (
                12,
                true,
                "action",
                310,
                "Tapped com.example.shop:id/checkout",
            ),
        ] {
            events += &serde_json::json!({"ts":now-age,"ok":ok,"tool":tool,"session":"claude","bytes":bytes,"raw_bytes":bytes*9,"summary":summary}).to_string();
            events.push('\n');
        }
        std::fs::write(dir.join("events.jsonl"), events).expect("demo events");
        let lease = serde_json::json!({"session":"claude","expires":now+280});
        std::fs::write(dir.join("lease.json"), lease.to_string()).expect("demo lease");
    }
}

fn sample(app: &mut App) {
    let device =
        |serial: &str, state: &str, model: &str, android: &str, ip: &str, battery: &str| Device {
            serial: serial.into(),
            state: state.into(),
            model: model.into(),
            identity: serial.into(),
            brand: model.split_whitespace().next().unwrap_or_default().into(),
            android: android.into(),
            ip: ip.into(),
            battery: battery.into(),
        };
    app.devices = vec![
        device(
            "R5CT10ABCDE",
            "device",
            "Galaxy S23",
            "15",
            "192.168.1.24",
            "87%",
        ),
        device(
            "192.168.1.31:5555",
            "device",
            "Pixel 8 Pro",
            "16",
            "192.168.1.31",
            "46%",
        ),
        device(
            "emulator-5554",
            "device",
            "sdk_gphone64_x86_64",
            "16",
            "",
            "100%",
        ),
        device("9A271FFAZ00", "unauthorized", "", "", "", ""),
    ];
    app.selected = ["R5CT10ABCDE", "192.168.1.31:5555"]
        .map(String::from)
        .into();
    app.settings
        .aliases
        .insert("192.168.1.31:5555".into(), "Máy kiểm thử QA".into());
    app.settings
        .groups
        .insert("192.168.1.31:5555".into(), "QA lab".into());
    app.notice = "ADB connected. Listening for device changes.".into();
}

pub fn step(app: &mut App, ctx: &Context) {
    let Some(folder) = folder() else { return };
    ctx.request_repaint();
    let shot = ctx.input(|i| {
        i.events.iter().find_map(|e| match e {
            Event::Screenshot {
                image, user_data, ..
            } => Some((
                image.clone(),
                user_data.data.as_ref()?.downcast_ref::<String>()?.clone(),
            )),
            _ => None,
        })
    });
    if let Some((image, name)) = shot {
        image::save_buffer(
            folder.join(name),
            image.as_raw(),
            image.width() as u32,
            image.height() as u32,
            image::ColorType::Rgba8,
        )
        .expect("save demo picture");
    }
    let frame = FRAME.with(|f| f.replace(f.get() + 1));
    if frame == 0 {
        sample(app);
    }
    let (page, tick) = (frame / SETTLE, frame % SETTLE);
    let (tab, mode, name) = match page {
        0..10 => (
            TABS[page % 5],
            if page < 5 { Mode::Light } else { Mode::Dark },
            "",
        ),
        10 => (Tab::Devices, Mode::Light, "pairing-"),
        11 => (Tab::Tools, Mode::Light, "files-"),
        12 => (Tab::Tools, Mode::Light, "apps-"),
        13 => (Tab::Tools, Mode::Dark, "controls-"),
        14 => (Tab::Tools, Mode::Dark, "shell-"),
        15 => (Tab::Build, Mode::Light, "jobs-"),
        16 => (Tab::Devices, Mode::Light, "wall-"),
        17 => (Tab::Devices, Mode::Dark, "input-"),
        18 => (Tab::Devices, Mode::Light, "macros-"),
        19 => (Tab::Devices, Mode::Light, "bulk-"),
        20 => (Tab::Network, Mode::Light, ""),
        21 => (Tab::Components, Mode::Dark, ""),
        22 => (Tab::Network, Mode::Dark, ""),
        _ => return ctx.send_viewport_cmd(ViewportCommand::Close),
    };
    if tick == 0 {
        app.settings.theme = mode;
        app.settings.on_close = crate::tray::OnClose::Exit;
        mode.apply(ctx);
        app.tab = tab;
        app.pairing.open = page == 10;
        app.grid = (16..20).contains(&page);
        app.bulk.page = match page {
            17 => Some(crate::bulk::Page::Text),
            18 => Some(crate::bulk::Page::Macros),
            19 => Some(crate::bulk::Page::Actions),
            _ => None,
        };
    }
    // After the first frame, which resets the page for a newly chosen device.
    if tick == 3 && (11..15).contains(&page) {
        app.actions.demo(page - 11);
    }
    // Every frame, because polling the empty history clears it.
    if page == 15 {
        app.build.demo();
    }
    if tick == SETTLE - 5 {
        let name = format!("{name}{tab:?}-{mode:?}.png").to_lowercase();
        ctx.send_viewport_cmd(ViewportCommand::Screenshot(UserData::new(name)));
    }
}
