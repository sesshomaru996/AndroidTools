use std::collections::{BTreeMap, HashMap, HashSet};
use std::sync::{
    atomic::{AtomicBool, Ordering},
    mpsc, Arc,
};

use eframe::egui::{
    self, pos2, vec2, Color32, ComboBox, Key, Label, Pos2, Rect, Response, RichText, ScrollArea,
    Sense, Slider, TextureHandle, TextureOptions, Ui,
};
use serde::{Deserialize, Serialize};

use crate::{adb::Device, control, macros, preview, theme};

#[derive(Serialize, Deserialize)]
#[serde(default)]
pub struct Preferences {
    order: Vec<String>,
    identities: HashMap<String, String>,
    groups: BTreeMap<String, HashSet<String>>,
    card_width: f32,
    absolute: bool,
    smart_groups: BTreeMap<String, Filter>,
    paused: HashSet<String>,
    master: Option<String>,
    profile_index: usize,
    same_quality: bool,
}

impl Default for Preferences {
    fn default() -> Self {
        Self {
            order: Vec::new(),
            identities: HashMap::new(),
            groups: BTreeMap::new(),
            card_width: 232.,
            absolute: false,
            smart_groups: BTreeMap::new(),
            paused: HashSet::new(),
            master: None,
            profile_index: 2,
            same_quality: false,
        }
    }
}

impl Preferences {
    fn identity<'a>(&'a self, device: &'a Device) -> &'a str {
        if !device.identity.is_empty() {
            &device.identity
        } else {
            self.identities
                .get(&device.serial)
                .map(String::as_str)
                .unwrap_or(&device.serial)
        }
    }

    fn observe(&mut self, devices: &[Device]) {
        for device in devices {
            if !device.identity.is_empty()
                && device.identity != device.serial
                && self.identities.get(&device.serial) != Some(&device.identity)
            {
                self.identities
                    .insert(device.serial.clone(), device.identity.clone());
                for id in &mut self.order {
                    if *id == device.serial {
                        id.clone_from(&device.identity);
                    }
                }
                if self.master.as_deref() == Some(&device.serial) {
                    self.master = Some(device.identity.clone());
                }
                if self.paused.remove(&device.serial) {
                    self.paused.insert(device.identity.clone());
                }
                for members in self.groups.values_mut() {
                    if members.remove(&device.serial) {
                        members.insert(device.identity.clone());
                    }
                }
            }
            let id = self.identity(device);
            if !self.order.iter().any(|existing| existing == id) {
                self.order.push(id.to_owned());
            }
        }
        let mut known = HashSet::new();
        self.order.retain(|id| known.insert(id.clone()));
    }

    fn move_before(&mut self, from: &str, to: &str, after: bool) {
        if from == to {
            return;
        }
        let Some(source) = self.order.iter().position(|id| id == from) else {
            return;
        };
        if !self.order.iter().any(|id| id == to) {
            return;
        }
        let source = self.order.remove(source);
        let target = self.order.iter().position(|id| id == to).unwrap();
        self.order.insert(target + usize::from(after), source);
    }
}

#[derive(Clone, Default, Serialize, Deserialize)]
#[serde(default)]
struct Filter {
    group: String,
    state: String,
    brand: String,
    model: String,
    android: String,
    network: String,
    smart: String,
}

fn online(device: &Device) -> bool {
    device.state == "device"
}

pub(crate) fn wireless(device: &Device) -> bool {
    device.serial.contains(':') || device.serial.ends_with("._adb-tls-connect._tcp")
}

impl Filter {
    fn matches(&self, device: &Device, prefs: &Preferences) -> bool {
        self.matches_properties(device, prefs)
            && (self.smart.is_empty()
                || prefs
                    .smart_groups
                    .get(&self.smart)
                    .is_some_and(|rule| rule.matches_properties(device, prefs)))
    }

    fn matches_properties(&self, device: &Device, prefs: &Preferences) -> bool {
        let group_ok = self.group.is_empty()
            || prefs
                .groups
                .get(&self.group)
                .is_some_and(|members| members.contains(prefs.identity(device)));
        let field = |wanted: &str, actual: &str| wanted.is_empty() || wanted == actual;
        group_ok
            && field(
                &self.state,
                if online(device) { "Online" } else { "Offline" },
            )
            && field(&self.brand, &device.brand)
            && field(&self.model, &device.model)
            && field(&self.android, &device.android)
            && field(
                &self.network,
                if wireless(device) { "Wi-Fi" } else { "USB" },
            )
    }

    fn ui(&mut self, ui: &mut Ui, devices: &[Device], prefs: &Preferences) {
        ui.vertical(|ui| {
            filter_box(
                ui,
                "Group",
                &mut self.group,
                prefs.groups.keys().map(String::as_str),
            );
            filter_box(
                ui,
                "Smart group",
                &mut self.smart,
                prefs.smart_groups.keys().map(String::as_str),
            );
            filter_box(ui, "Status", &mut self.state, ["Online", "Offline"]);
            filter_box(
                ui,
                "Brand",
                &mut self.brand,
                devices.iter().map(|d| d.brand.as_str()),
            );
            filter_box(
                ui,
                "Model",
                &mut self.model,
                devices.iter().map(|d| d.model.as_str()),
            );
            filter_box(
                ui,
                "Android",
                &mut self.android,
                devices.iter().map(|d| d.android.as_str()),
            );
            filter_box(ui, "Network", &mut self.network, ["Wi-Fi", "USB"]);
        });
    }
}

fn filter_box<'a>(
    ui: &mut Ui,
    label: &str,
    value: &mut String,
    entries: impl IntoIterator<Item = &'a str>,
) {
    let mut entries: Vec<_> = entries.into_iter().filter(|s| !s.is_empty()).collect();
    entries.sort_unstable();
    entries.dedup();
    let text = if value.is_empty() {
        label.to_owned()
    } else {
        format!("{label}: {value}")
    };
    ComboBox::from_id_salt(label)
        .selected_text(text)
        .show_ui(ui, |ui| {
            ui.selectable_value(value, String::new(), "Any");
            for entry in entries {
                ui.selectable_value(value, entry.to_owned(), entry);
            }
        });
}

#[derive(Default, Clone, Copy, PartialEq, Eq)]
enum Scope {
    #[default]
    Selected,
    All,
}

fn follower_targets(
    visible: &[&Device],
    master: Option<&Device>,
    selected: &HashSet<String>,
    scope: Scope,
    prefs: &Preferences,
) -> Vec<String> {
    let mut followers: Vec<_> = visible
        .iter()
        .filter(|d| online(d) && master.is_none_or(|m| m.serial != d.serial))
        .filter(|d| !prefs.paused.contains(prefs.identity(d)))
        .filter(|d| scope == Scope::All || selected.contains(&d.serial))
        .map(|d| d.serial.clone())
        .collect();
    followers.sort_unstable();
    followers
}

struct Stream {
    preview: preview::Preview,
    texture: Option<TextureHandle>,
}

struct Route {
    followers: Vec<String>,
    synchronized: bool,
    controller: control::Controller,
}

#[derive(Default)]
pub struct Wall {
    pub(super) open_page: Option<crate::Tab>,
    streams: HashMap<String, Stream>,
    filter: Filter,
    route: Option<Route>,
    scope: Scope,
    input: control::MirrorInput,
    anchor: Option<String>,
    group_name: String,
    renaming: Option<(String, String)>,
    smart_status: String,
    smart_cancel: Option<Arc<AtomicBool>>,
    smart_down: Option<[f32; 2]>,
    smart_drag: bool,
    pending_tap: Option<([f32; 2], std::time::Instant)>,
    paused_previews: bool,
    enlarged: bool,
    result: Option<mpsc::Receiver<WallResult>>,
}

impl Wall {
    pub fn suspend(&mut self) {
        self.stop();
        self.enlarged = false;
        self.streams.clear();
    }

    fn stop(&mut self) {
        self.route = None;
        if let Some(cancel) = self.smart_cancel.take() {
            cancel.store(true, Ordering::Release);
            self.smart_status = "Smart tap cancelled".into();
        }
        self.result = None;
        self.smart_down = None;
        self.smart_drag = false;
        self.pending_tap = None;
        self.input = control::MirrorInput::default();
    }

    fn visible<'a>(&self, devices: &'a [Device], prefs: &Preferences) -> Vec<&'a Device> {
        let mut by_id = BTreeMap::new();
        for device in devices {
            if !self.filter.matches(device, prefs) {
                continue;
            }
            let entry = by_id.entry(prefs.identity(device)).or_insert(device);
            // A USB and a wireless connection to the same physical device make one card.
            if (!online(device), wireless(device), &device.serial)
                < (!online(entry), wireless(entry), &entry.serial)
            {
                *entry = device;
            }
        }
        let mut visible = Vec::new();
        for id in &prefs.order {
            if let Some(device) = by_id.remove(id.as_str()) {
                visible.push(device);
            }
        }
        visible.extend(by_id.into_values());
        visible
    }

    pub fn visible_serials(&self, devices: &[Device], prefs: &Preferences) -> Vec<String> {
        let mut visible = self.visible(devices, prefs);
        if let Some(index) = visible
            .iter()
            .position(|d| online(d) && Some(prefs.identity(d)) == prefs.master.as_deref())
        {
            visible[..=index].rotate_right(1);
        }
        visible
            .into_iter()
            .map(|device| device.serial.clone())
            .collect()
    }

    fn select(
        &mut self,
        modifiers: egui::Modifiers,
        serial: &str,
        visible: &[String],
        selected: &mut HashSet<String>,
    ) {
        if modifiers.shift {
            if let Some((from, to)) = self
                .anchor
                .as_ref()
                .and_then(|anchor| visible.iter().position(|id| id == anchor))
                .zip(visible.iter().position(|id| id == serial))
            {
                if !modifiers.command && !modifiers.ctrl {
                    selected.clear();
                }
                selected.extend(visible[from.min(to)..=from.max(to)].iter().cloned());
                return;
            }
        }
        if modifiers.command || modifiers.ctrl {
            if !selected.remove(serial) {
                selected.insert(serial.to_owned());
            }
        } else {
            selected.clear();
            selected.insert(serial.to_owned());
        }
        self.anchor = Some(serial.to_owned());
    }

    fn groups_ui(
        &mut self,
        ui: &mut Ui,
        devices: &[Device],
        selected: &HashSet<String>,
        prefs: &mut Preferences,
    ) {
        ui.menu_button("Manage groups", |ui| {
            ui.add(egui::TextEdit::singleline(&mut self.group_name).hint_text("Group name"));
            let input_name = self.group_name.clone();
            let name = input_name.trim();
            if ui
                .add_enabled(
                    !name.is_empty() && !selected.is_empty(),
                    egui::Button::new("Add selected to group"),
                )
                .clicked()
            {
                let ids: Vec<_> = devices
                    .iter()
                    .filter(|device| selected.contains(&device.serial))
                    .map(|device| prefs.identity(device).to_owned())
                    .collect();
                prefs.groups.entry(name.to_owned()).or_default().extend(ids);
                self.filter.group = name.to_owned();
                self.group_name.clear();
            }
            if ui
                .add_enabled(
                    !name.is_empty(),
                    egui::Button::new("Save current rules as smart group"),
                )
                .clicked()
            {
                let name = name.to_owned();
                let mut rule = self.filter.clone();
                rule.smart.clear();
                prefs.smart_groups.insert(name.clone(), rule);
                self.filter = Filter {
                    smart: name,
                    ..Filter::default()
                };
                self.group_name.clear();
            }
            if !self.filter.smart.is_empty() && ui.button("Delete this smart group").clicked() {
                prefs.smart_groups.remove(&self.filter.smart);
                self.filter.smart.clear();
            }
            if !self.filter.group.is_empty() {
                if ui.button("Remove selected from this group").clicked() {
                    let ids: Vec<_> = devices
                        .iter()
                        .filter(|device| selected.contains(&device.serial))
                        .map(|device| prefs.identity(device).to_owned())
                        .collect();
                    if let Some(group) = prefs.groups.get_mut(&self.filter.group) {
                        group.retain(|id| !ids.contains(id));
                    }
                }
                if ui.button("Delete this group").clicked() {
                    prefs.groups.remove(&self.filter.group);
                    self.filter.group.clear();
                }
            }
        });
    }

    fn start(&mut self, ui: &Ui, serial: &str, followers: Vec<String>, synchronized: bool) {
        self.stop();
        if demo_mode() {
            return;
        }
        let controller =
            control::Controller::start(serial.to_owned(), followers.clone(), ui.ctx().clone());
        self.route = Some(Route {
            followers,
            synchronized,
            controller,
        });
    }
}

impl Wall {
    #[allow(clippy::too_many_arguments)]
    pub fn ui(
        &mut self,
        ui: &mut Ui,
        devices: &[Device],
        selected: &mut HashSet<String>,
        prefs: &mut Preferences,
        aliases: &mut HashMap<String, String>,
        gpu: bool,
        macros: &mut macros::Macros,
        network: &crate::network::Network,
    ) {
        prefs.observe(devices);
        for device in devices {
            let identity = prefs.identity(device);
            if identity != device.serial && !aliases.contains_key(identity) {
                if let Some(old_name) = aliases.get(&device.serial).cloned() {
                    aliases.insert(identity.to_owned(), old_name);
                }
            }
        }
        if ui.input(|i| !i.focused || i.key_pressed(Key::Escape)) {
            self.stop();
        }
        if let Some(receiver) = &self.result {
            match receiver.try_recv() {
                Ok(WallResult::Smart(result)) => {
                    if let Some(step) = result.recorded {
                        macros.record(step);
                    }
                    let fallback = result.fallback;
                    self.smart_status = result
                        .results
                        .into_iter()
                        .map(|(serial, result)| match result {
                            Ok(()) if fallback.contains(&serial) => {
                                format!("{serial}: coordinate fallback")
                            }
                            Ok(()) => format!("{serial}: tapped"),
                            Err(error) => format!("{serial}: {error}"),
                        })
                        .collect::<Vec<_>>()
                        .join(" · ");
                    self.result = None;
                    self.smart_cancel = None;
                }
                Ok(WallResult::Action {
                    serial,
                    action,
                    result,
                }) => {
                    self.smart_status = match result {
                        Ok(()) => format!("{action} sent to {serial}"),
                        Err(error) => format!("{action} on {serial}: {error}"),
                    };
                    self.result = None;
                }
                Err(mpsc::TryRecvError::Disconnected) => {
                    self.smart_status = "Device action ended without a result".into();
                    self.result = None;
                    self.smart_cancel = None;
                }
                Err(mpsc::TryRecvError::Empty) => {}
            }
        }
        let matches = self.visible(devices, prefs);
        let p = theme::pal(ui);
        ui.horizontal_wrapped(|ui| {
            if ui
                .add_enabled(
                    matches.iter().any(|d| online(d)),
                    egui::Button::new("Select visible"),
                )
                .clicked()
                || (!ui.ctx().wants_keyboard_input()
                    && ui.input_mut(|input| input.consume_key(egui::Modifiers::COMMAND, Key::A)))
            {
                *selected = matches
                    .iter()
                    .filter(|d| online(d))
                    .map(|d| d.serial.clone())
                    .collect();
            }
            if ui
                .add_enabled(!selected.is_empty(), egui::Button::new("Clear selection"))
                .clicked()
            {
                selected.clear();
                self.anchor = None;
            }
            ui.menu_button(
                format!("Filters ({}/{})", matches.len(), devices.len()),
                |ui| {
                    ui.set_width(300.);
                    self.filter.ui(ui, devices, prefs);
                    if ui.button("Clear filters").clicked() {
                        self.filter = Filter::default();
                    }
                },
            );
            self.groups_ui(ui, devices, selected, prefs);
            ui.menu_button("Layout", |ui| {
                ui.add(Slider::new(&mut prefs.card_width, 176. ..=380.).text("Card width"));
                ComboBox::from_id_salt("wall preview profile")
                    .selected_text(profile(prefs).label())
                    .show_ui(ui, |ui| {
                        for (index, profile) in preview::Profile::TILES.into_iter().enumerate() {
                            ui.selectable_value(&mut prefs.profile_index, index, profile.label());
                        }
                    });
                ui.checkbox(&mut prefs.same_quality, "Same quality for master");
                if ui
                    .checkbox(&mut self.paused_previews, "Pause previews")
                    .changed()
                    && self.paused_previews
                {
                    self.suspend();
                }
            });
        });
        let visible = self.visible(devices, prefs);
        let mut serials: Vec<_> = visible
            .iter()
            .filter(|d| online(d))
            .map(|d| d.serial.clone())
            .collect();
        let master = prefs.master.as_deref().and_then(|id| {
            visible
                .iter()
                .find(|d| prefs.identity(d) == id && online(d))
                .copied()
        });
        if let Some(master) = master {
            serials.retain(|serial| serial != &master.serial);
            serials.insert(0, master.serial.clone());
        }
        if self.route.as_ref().is_some_and(|route| {
            !visible
                .iter()
                .any(|d| online(d) && d.serial == route.controller.master())
                || route.synchronized
                    && (master.is_none_or(|m| m.serial != route.controller.master())
                        || follower_targets(&visible, master, selected, self.scope, prefs)
                            != route.followers)
        }) {
            self.stop();
        }
        ui.horizontal_wrapped(|ui| {
            let syncing = self.route.as_ref().is_some_and(|r| r.synchronized);
            let previous = self.scope;
            ui.selectable_value(&mut self.scope, Scope::Selected, "Selected only");
            ui.selectable_value(&mut self.scope, Scope::All, "All visible");
            if syncing && previous != self.scope {
                self.stop();
            }
            if self.route.as_ref().is_some_and(|r| r.synchronized) {
                if ui.button("Stop sync (Esc)").clicked() {
                    self.stop();
                }
            } else {
                let followers = follower_targets(&visible, master, selected, self.scope, prefs);
                if ui.add_enabled(
                    master.is_some() && !followers.is_empty() && !self.paused_previews && !demo_mode(),
                    egui::Button::new("Start sync"),
                ).clicked() {
                    if let Some(master) = master {
                        self.start(ui, &master.serial, followers, true);
                    }
                }
            }
            if ui.checkbox(&mut prefs.absolute, "Pixels")
                .on_hover_text("Send master-device pixel coordinates to followers, clamped to each display. Off: map relative to each display.")
                .changed() && syncing
            {
                self.stop();
            }
            ui.menu_button(if macros.smart.enabled {"Smart sync: on"}else{"Smart sync"}, |ui| macros.smart_ui(ui));
            if let Some(route) = &self.route {
                if !route.controller.is_running() {
                    ui.label(RichText::new("Control stopped · see device status").color(p.danger));
                } else if !route.controller.is_ready() {
                    theme::muted(ui, "Connecting control…");
                } else if route.synchronized {
                    ui.label(RichText::new(format!("Sync active · {} follower(s)", route.followers.len())).color(p.accent));
                } else {
                    ui.label("Individual control");
                }
            }
        });
        if let Some(route) = &self.route {
            if let Some([w, h]) = route.controller.display_size(route.controller.master()) {
                if route.followers.iter().any(|id| {
                    route
                        .controller
                        .display_size(id)
                        .is_some_and(|[x, y]| (x > y) != (w > h))
                }) {
                    ui.colored_label(
                        ui.visuals().warn_fg_color,
                        "Mixed screen orientations. Verify targets before tapping.",
                    );
                }
            }
        }
        if !self.smart_status.is_empty() {
            ui.add(Label::new(&self.smart_status).truncate())
                .on_hover_text(&self.smart_status);
        }
        ui.separator();
        if visible.is_empty() {
            theme::muted(ui, "No devices match these filters.");
        }

        let mut started = HashSet::new();
        let mut reorder = None;
        ScrollArea::vertical()
            .id_salt("device_wall")
            .drag_to_scroll(false)
            .show(ui, |ui| {
                let width = prefs.card_width.clamp(176., 380.);
                let gap = ui.spacing().item_spacing.x;
                let columns = ((ui.available_width() + gap) / (width + gap))
                    .floor()
                    .max(1.) as usize;
                let width = ((ui.available_width() - gap * (columns - 1) as f32) / columns as f32)
                    .min(width * 1.3);
                let tiles: Vec<_> = master
                    .into_iter()
                    .chain(
                        visible
                            .iter()
                            .copied()
                            .filter(|d| master.is_none_or(|m| m.serial != d.serial)),
                    )
                    .collect();
                for row in tiles.chunks(columns) {
                    ui.horizontal_top(|ui| {
                        for device in row {
                            ui.vertical(|ui| {
                                ui.set_width(width);
                                self.card(
                                    ui,
                                    device,
                                    &serials,
                                    selected,
                                    prefs,
                                    aliases,
                                    gpu,
                                    macros,
                                    master.is_some_and(|m| m.serial == device.serial),
                                    width,
                                    &mut started,
                                    &mut reorder,
                                    network,
                                );
                            });
                        }
                    });
                }
            });
        if self.enlarged {
            if let Some(device) = master {
                let mut open = true;
                egui::Window::new(format!("Master mirror · {}", device.model))
                    .id(egui::Id::new("wall-large-mirror"))
                    .open(&mut open)
                    .collapsible(false)
                    .resizable(true)
                    .default_size(vec2(360., 620.))
                    .max_height((ui.ctx().screen_rect().height() - 80.).max(220.))
                    .show(ui.ctx(), |ui| {
                        if let Some(r) = &self.route {
                            if r.synchronized
                                && ui
                                    .button(format!(
                                        "Stop sync · {} devices (Esc)",
                                        1 + r.followers.len()
                                    ))
                                    .clicked()
                            {
                                self.stop();
                            }
                        }
                        let size = vec2(
                            ui.available_width().max(180.),
                            (ui.available_height() - 26.).max(160.),
                        );
                        self.viewport(
                            ui,
                            device,
                            true,
                            gpu,
                            macros,
                            prefs,
                            size,
                            &mut started,
                            &serials,
                            selected,
                        );
                    });
                if !open {
                    self.enlarged = false;
                    self.stop();
                }
            } else {
                self.enlarged = false;
            }
        }
        self.streams.retain(|serial, _| started.contains(serial));
        if let Some((from, to, after)) = reorder {
            prefs.move_before(&from, &to, after);
        }
        // A route always describes the exact explicitly armed set. Never silently replace
        // followers mid-gesture when the selection changes.
        if self.route.as_ref().is_some_and(|r| {
            r.synchronized
                && follower_targets(&visible, master, selected, self.scope, prefs) != r.followers
        }) {
            self.stop();
        }
    }

    #[allow(clippy::too_many_arguments)]
    fn card(
        &mut self,
        ui: &mut Ui,
        device: &Device,
        visible: &[String],
        selected: &mut HashSet<String>,
        prefs: &mut Preferences,
        aliases: &mut HashMap<String, String>,
        gpu: bool,
        macros: &mut macros::Macros,
        master: bool,
        width: f32,
        started: &mut HashSet<String>,
        reorder: &mut Option<(String, String, bool)>,
        network: &crate::network::Network,
    ) {
        let stable = prefs.identity(device).to_owned();
        let stable = stable.as_str();
        let serial = device.serial.as_str();
        let number = prefs.order.iter().position(|id| id == stable).unwrap_or(0) + 1;
        let title = aliases
            .get(stable)
            .or_else(|| aliases.get(serial))
            .map(String::as_str)
            .filter(|s| !s.is_empty())
            .unwrap_or_else(|| {
                if device.model.is_empty() {
                    serial
                } else {
                    &device.model
                }
            })
            .to_owned();
        let tone = theme::pal(ui);
        let syncing = self.route.as_ref().is_some_and(|r| r.synchronized);
        let follower = self
            .route
            .as_ref()
            .is_some_and(|r| r.followers.iter().any(|id| id == serial));
        let accent = selected.contains(serial) || master || follower;
        let mut frame = theme::card(ui).inner_margin(10);
        if accent {
            frame = frame.stroke(egui::Stroke::new(1.0_f32, tone.accent));
        }
        let card = ui
            .push_id(serial, |ui| {
                frame
                    .show(ui, |ui| {
                        let inner_width = (width - 22.).max(90.);
                        ui.set_width(inner_width);
                        ui.horizontal(|ui| {
                            let mut checked=selected.contains(serial);
                            if ui.add_enabled(online(device),egui::Checkbox::without_text(&mut checked)).changed(){
                                if checked {selected.insert(serial.to_owned());} else {selected.remove(serial);}
                                self.anchor=Some(serial.to_owned());
                            }
                            let grip = ui.add(
                                Label::new(
                                    RichText::new(format!(":: {number:02}")).color(tone.muted),
                                )
                                .sense(Sense::drag()),
                            );
                            grip.dnd_set_drag_payload(WallDrag(stable.to_owned()));
                            grip.on_hover_text("Drag to reorder this device");
                            let title_button = egui::Button::new(theme::strong(title.clone(), 13.))
                                .selected(selected.contains(serial))
                                .truncate();
                            let title_response = ui
                                .add_sized([ui.available_width(), 24.], title_button)
                                .on_hover_text(format!(
                                    "{title}
{serial}
Click to select; Ctrl to toggle; Shift for range\nDouble-click to enlarge; right-click for device actions"
                                ));
                            if title_response.clicked() && online(device) && !(syncing && master) {
                                self.select(
                                    ui.input(|input| input.modifiers),
                                    serial,
                                    visible,
                                    selected,
                                );
                            }
                            if title_response.double_clicked()
                                && online(device)
                                && !ui.input(|input| input.modifiers.any())
                            {
                                if !master || !syncing {self.start(ui, serial, Vec::new(), false);}
                                prefs.master = Some(stable.to_owned());
                                self.enlarged = true;
                            }
                            title_response.context_menu(|ui| {
                                if online(device) {
                                    for page in [crate::Tab::Network, crate::Tab::Components] {
                                        if ui.button(page.info().1).clicked() {
                                            *selected = HashSet::from([serial.to_owned()]);
                                            self.open_page = Some(page);
                                            ui.close_menu();
                                        }
                                    }
                                }
                                if master && ui.button("Enlarge").clicked() {
                                    self.enlarged=true;
                                }
                                if ui.button("Rename").clicked() {
                                    self.renaming = Some((stable.to_owned(), title.clone()));
                                    ui.close_menu();
                                }
                                for (label, key) in
                                    [("Back", 4), ("Home", 3), ("App switch", 187), ("Power", 26), ("Wake",224)]
                                {
                                    if ui
                                        .add_enabled(
                                            online(device) && !demo_mode(),
                                            egui::Button::new(label),
                                        )
                                        .clicked()
                                    {
                                        let serial = serial.to_owned();
                                        self.stop();
                                        let ctx = ui.ctx().clone();
                                        let (tx, rx) = mpsc::channel();
                                        self.result = Some(rx);
                                        self.smart_status = format!("{label} · {serial}…");
                                        std::thread::spawn(move || {
                                            let result = control::send(
                                                &serial,
                                                control::Input::KeyPress(key),
                                            );
                                            let _ = tx.send(WallResult::Action {
                                                serial,
                                                action: label,
                                                result,
                                            });
                                            ctx.request_repaint();
                                        });
                                        ui.close_menu();
                                    }
                                }
                            });
                        });
                        ui.horizontal_wrapped(|ui| {
                            theme::pill(
                                ui,
                                if online(device) {
                                    theme::Tone::Good
                                } else {
                                    theme::Tone::Bad
                                },
                                if online(device) {
                                    "Online"
                                } else {
                                    &device.state
                                },
                            );
                            if follower {
                                theme::pill(ui, theme::Tone::Good, "Follower");
                            }
                            if master {
                                theme::pill(ui, theme::Tone::Good, "Master");
                            }
                            if !device.battery.is_empty() {
                                theme::muted(ui, &device.battery);
                            }
                            theme::muted(ui, if wireless(device) { "Wi-Fi" } else { "USB" });
                        });
                        let facts = [&device.brand, &device.model, &device.android, &device.ip]
                            .into_iter()
                            .filter(|value| !value.is_empty())
                            .map(String::as_str)
                            .collect::<Vec<_>>()
                            .join(" · ");
                        ui.add(
                            Label::new(RichText::new(facts).small().color(tone.muted)).truncate(),
                        );
                        if let Some(status) = network.badge(device) {
                            ui.add(Label::new(RichText::new(&status).small()).truncate()).on_hover_text(status);
                        }
                        if master && self.enlarged {
                            ui.label("Open in Master mirror");
                        } else {
                            let max_height = if ui.ctx().screen_rect().height() < 650. { 230. } else { 320. };
                            let height = (inner_width * 1.42).clamp(185., max_height);
                            self.viewport(
                                ui, device, master, gpu, macros, prefs,
                                vec2(inner_width, height), started, visible, selected,
                            );
                        }
                        let route_is_here = self.route.as_ref().is_some_and(|r| r.controller.master() == serial);
                        ui.horizontal_wrapped(|ui| {
                            if ui
                                .add_enabled(
                                    online(device),
                                    egui::Button::new(if master {
                                        "Clear master"
                                    } else {
                                        "Make master"
                                    }),
                                )
                                .clicked()
                            {
                                self.stop();
                                prefs.master = (!master).then(|| stable.to_owned());
                            }
                            if ui
                                .add_enabled(
                                    online(device)
                                        && !syncing
                                        && !self.paused_previews
                                        && !demo_mode(),
                                    egui::Button::new(if route_is_here {
                                        "Stop control"
                                    } else {
                                        "Control"
                                    }),
                                )
                                .clicked()
                            {
                                if route_is_here {
                                    self.stop();
                                } else {
                                    self.start(ui, serial, Vec::new(), false);
                                }
                            }
                            if master && ui.button("Enlarge").clicked() {self.enlarged=true;}
                            if ui.button("Rename").clicked() {
                                self.renaming = Some((stable.to_owned(), title.clone()));
                            }
                        });
                        if self.renaming.as_ref().is_some_and(|(id, _)| id == stable) {
                            let mut save = false;
                            let mut cancel = false;
                            ui.horizontal_wrapped(|ui| {
                                let (_, value) = self.renaming.as_mut().unwrap();
                                let edit =
                                    ui.add(egui::TextEdit::singleline(value).desired_width(110.));
                                save = edit.lost_focus()
                                    && ui.input(|input| input.key_pressed(Key::Enter));
                                save |= ui.button("Save").clicked();
                                cancel = ui.button("Cancel").clicked();
                            });
                            if save {
                                let (_, value) = self.renaming.take().unwrap();
                                let value = value.trim();
                                aliases.remove(serial);
                                if value.is_empty() {
                                    aliases.remove(stable);
                                    for (transport, identity) in &prefs.identities {
                                        if identity == stable {
                                            aliases.remove(transport);
                                        }
                                    }
                                } else {
                                    aliases.insert(stable.to_owned(), value.to_owned());
                                }
                            } else if cancel {
                                self.renaming = None;
                            }
                        }
                        if !master {
                            let mut excluded = prefs.paused.contains(stable);
                            if ui.checkbox(&mut excluded, "Exclude from sync").changed() {
                                if excluded {
                                    prefs.paused.insert(stable.to_owned());
                                } else {
                                    prefs.paused.remove(stable);
                                }
                                if syncing {
                                    self.stop();
                                }
                            }
                        }
                    })
                    .response
            })
            .inner;
        if let Some(payload) = card.dnd_release_payload::<WallDrag>() {
            let after = ui.input(|input| {
                input
                    .pointer
                    .hover_pos()
                    .is_some_and(|p| p.x > card.rect.center().x)
            });
            *reorder = Some((payload.0.clone(), stable.to_owned(), after));
        }
    }
}

#[derive(Clone)]
struct WallDrag(String);

enum WallResult {
    Smart(macros::SmartTap),
    Action {
        serial: String,
        action: &'static str,
        result: Result<(), String>,
    },
}

impl Wall {
    #[allow(clippy::too_many_arguments)]
    fn viewport(
        &mut self,
        ui: &mut Ui,
        device: &Device,
        master: bool,
        gpu: bool,
        macros: &mut macros::Macros,
        prefs: &Preferences,
        size: egui::Vec2,
        started: &mut HashSet<String>,
        visible: &[String],
        selected: &mut HashSet<String>,
    ) {
        let (area, area_response) = ui.allocate_exact_size(size, Sense::hover());
        let serial = &device.serial;
        if !ui.is_rect_visible(area) || ui.ctx().input(|i| i.viewport().minimized == Some(true)) {
            if self
                .route
                .as_ref()
                .is_some_and(|r| r.controller.master() == serial.as_str())
            {
                self.stop();
            }
            return;
        }
        let palette = theme::pal(ui);
        ui.painter()
            .rect_filled(area, theme::RADIUS, palette.console);
        if !online(device) {
            ui.painter().text(
                area.center(),
                egui::Align2::CENTER_CENTER,
                "No live video",
                egui::FontId::proportional(13.),
                palette.muted,
            );
            return;
        }

        if self.paused_previews || demo_mode() {
            ui.painter().text(
                area.center(),
                egui::Align2::CENTER_CENTER,
                if demo_mode() {
                    "Demo preview"
                } else {
                    "Preview paused"
                },
                egui::FontId::proportional(13.),
                palette.muted,
            );
            return;
        }
        let profile = profile(prefs).for_tile(master, !prefs.same_quality);
        started.insert(serial.clone());
        if self
            .streams
            .get(serial)
            .is_some_and(|s| s.preview.profile() != profile)
        {
            self.streams.remove(serial);
        }
        let stream = self
            .streams
            .entry(serial.clone())
            .or_insert_with(|| Stream {
                preview: preview::Preview::with_profile(
                    serial.clone(),
                    ui.ctx().clone(),
                    gpu,
                    profile,
                ),
                texture: None,
            });
        if let Some(frame) = stream.preview.frame() {
            if let Some(texture) = &mut stream.texture {
                texture.set(frame, TextureOptions::LINEAR);
            } else {
                stream.texture = Some(ui.ctx().load_texture(
                    format!("wall/{serial}"),
                    frame,
                    TextureOptions::LINEAR,
                ));
            }
        }
        if !stream.preview.status().starts_with("Live") {
            stream.texture = None;
        }
        if let Some(texture) = &stream.texture {
            let image_size = texture.size_vec2();
            let scale = (area.width() / image_size.x).min(area.height() / image_size.y);
            let image_area = Rect::from_center_size(area.center(), image_size * scale);
            ui.painter().image(
                texture.id(),
                image_area,
                Rect::from_min_max(Pos2::ZERO, pos2(1., 1.)),
                Color32::WHITE,
            );
            // Interact only with the pixels in the image, not the surrounding letterbox.
            let response = ui.interact(
                image_area,
                area_response.id.with("input"),
                Sense::click_and_drag(),
            );
            let modifiers = ui.input(|input| input.modifiers);
            let selecting = modifiers.ctrl || modifiers.command || modifiers.shift;
            if selecting && response.clicked() {
                self.select(modifiers, serial, visible, selected);
            }
            let current = self
                .route
                .as_ref()
                .is_some_and(|r| r.controller.master() == serial.as_str());
            let sync_active = self.route.as_ref().is_some_and(|r| r.synchronized);
            if response.clicked() && !current && !sync_active && !selecting {
                self.start(ui, serial, Vec::new(), false);
                response.request_focus();
                self.pending_tap = response
                    .interact_pointer_pos()
                    .map(|point| (normalized(point, image_area), std::time::Instant::now()));
            }
            if self
                .route
                .as_ref()
                .is_some_and(|r| r.controller.master() == serial.as_str())
            {
                let enabled = self.smart_cancel.is_none()
                    && self.route.as_ref().is_some_and(|r| r.controller.is_ready());
                let selecting_pointer = selecting
                    && ui.input(|input| {
                        input.pointer.primary_down() || input.pointer.any_released()
                    });
                let mut inputs = self
                    .input
                    .feed(ui, &response, enabled && !selecting_pointer);
                if response.lost_focus() {
                    self.pending_tap = None;
                }
                if enabled && response.contains_pointer() && !selecting_pointer {
                    // The host wall should not scroll away while wheel input is routed to Android.
                    ui.input_mut(|input| input.smooth_scroll_delta = egui::Vec2::ZERO);
                }
                if enabled {
                    if let Some((point, at)) = self.pending_tap.take() {
                        if at.elapsed() <= std::time::Duration::from_millis(1500) {
                            inputs.insert(0, control::Input::Tap { point });
                        } else {
                            self.smart_status =
                                "First tap expired while connecting; tap again.".into();
                        }
                    }
                }
                if !selecting_pointer {
                    self.forward_inputs(ui, response, inputs, prefs.absolute, macros);
                } else if let Some(route) = &self.route {
                    for input in inputs {
                        let _ = route.controller.dispatch(input);
                    }
                }
            }
        } else {
            ui.painter().text(
                area.center(),
                egui::Align2::CENTER_CENTER,
                stream.preview.status(),
                egui::FontId::proportional(13.),
                palette.muted,
            );
        }
        if let Some(route) = self.route.as_ref() {
            let state = route
                .controller
                .status()
                .into_iter()
                .find_map(|(target, status)| (target == *serial).then_some(status));
            if let Some(state) = state {
                ui.add(Label::new(RichText::new(state).small().color(palette.muted)).truncate());
            }
        }
    }

    fn forward_inputs(
        &mut self,
        ui: &Ui,
        response: Response,
        inputs: Vec<control::Input>,
        absolute: bool,
        macros: &mut macros::Macros,
    ) {
        let Some(route) = &self.route else { return };
        let smart = route.synchronized && macros.smart.enabled;
        let mut pending = Vec::new();
        for input in inputs {
            if smart {
                use control::{Input, Phase};
                match input {
                    Input::Touch {
                        phase: Phase::Down,
                        point,
                    } => {
                        self.smart_down = Some(point);
                        self.smart_drag = false;
                        continue;
                    }
                    Input::Touch {
                        phase: Phase::Move,
                        point,
                    } if !self.smart_drag => {
                        if !response.dragged() {
                            continue;
                        }
                        if let Some(start) = self.smart_down.take() {
                            pending.push(Input::Touch {
                                phase: Phase::Down,
                                point: start,
                            });
                            self.smart_drag = true;
                        } else {
                            continue;
                        }
                        pending.push(Input::Touch {
                            phase: Phase::Move,
                            point,
                        });
                        continue;
                    }
                    Input::Touch {
                        phase: Phase::Up, ..
                    } if !self.smart_drag => {
                        self.smart_down = None;
                        continue;
                    }
                    Input::Release
                    | Input::Touch {
                        phase: Phase::Cancel,
                        ..
                    } => {
                        self.smart_down = None;
                        self.smart_drag = false;
                    }
                    _ => {}
                }
            }
            pending.push(input);
        }
        if smart && response.clicked() && route.controller.is_ready() && self.result.is_none() {
            if let Some(pos) = response.interact_pointer_pos() {
                let point = normalized(pos, response.rect);
                let source = route.controller.master().to_owned();
                let followers = route.followers.clone();
                let settings = macros.smart;
                let ctx = ui.ctx().clone();
                let (tx, rx) = mpsc::channel();
                let cancel = Arc::new(AtomicBool::new(false));
                self.result = Some(rx);
                self.smart_cancel = Some(cancel.clone());
                self.smart_status = "Matching the tapped element...".into();
                std::thread::spawn(move || {
                    let _ = tx.send(WallResult::Smart(macros::smart_tap(
                        &source, followers, point, settings, &cancel,
                    )));
                    ctx.request_repaint();
                });
            }
        }
        let source_size = absolute
            .then(|| route.controller.display_size(route.controller.master()))
            .flatten();
        for input in pending {
            let sent = if let Some(size) = source_size {
                route.controller.dispatch_absolute(input.clone(), size)
            } else {
                route.controller.dispatch(input.clone())
            };
            if sent {
                macros.record_input(&input);
            }
        }
    }
}

fn normalized(point: Pos2, rect: Rect) -> [f32; 2] {
    [
        ((point.x - rect.min.x) / rect.width()).clamp(0., 1.),
        ((point.y - rect.min.y) / rect.height()).clamp(0., 1.),
    ]
}

fn profile(prefs: &Preferences) -> preview::Profile {
    preview::Profile::TILES
        .get(prefs.profile_index)
        .copied()
        .unwrap_or_default()
}

fn demo_mode() -> bool {
    #[cfg(debug_assertions)]
    return crate::demo::enabled();
    #[cfg(not(debug_assertions))]
    false
}

#[cfg(test)]
mod tests {
    use super::*;

    fn device(serial: &str, identity: &str, brand: &str) -> Device {
        Device {
            serial: serial.into(),
            identity: identity.into(),
            state: "device".into(),
            model: "Phone".into(),
            brand: brand.into(),
            android: "14".into(),
            ip: String::new(),
            battery: String::new(),
        }
    }

    #[test]
    fn ordering_and_custom_groups_follow_physical_identity() {
        let mut prefs = Preferences::default();
        let wifi = device("192.0.2.4:5555", "", "Brand");
        prefs.observe(std::slice::from_ref(&wifi));
        prefs
            .groups
            .insert("Tests".into(), HashSet::from([wifi.serial.clone()]));
        let known_wifi = device(&wifi.serial, "stable", "Brand");
        let usb = device("stable", "stable", "Brand");
        let other = device("other", "", "Other");
        let both = [known_wifi, usb, other];
        prefs.observe(&both);
        assert_eq!(prefs.groups["Tests"], HashSet::from(["stable".to_owned()]));
        assert_eq!(
            Wall::default().visible_serials(&both, &prefs),
            ["stable", "other"]
        );
        prefs.move_before("stable", "other", true);
        assert_eq!(
            Wall::default().visible_serials(&both, &prefs),
            ["other", "stable"]
        );
        let mut wall = Wall::default();
        wall.filter.group = "Tests".into();
        wall.filter.network = "Wi-Fi".into();
        assert_eq!(wall.visible_serials(&both, &prefs), [wifi.serial]);
    }

    #[test]
    fn smart_filters_intersect() {
        let mut wall = Wall::default();
        wall.filter.brand = "Brand".into();
        wall.filter.android = "14".into();
        wall.filter.state = "Online".into();
        let mut offline = device("offline", "", "Brand");
        offline.state = "offline".into();
        let devices = [
            device("usb", "", "Brand"),
            device("other", "", "Other"),
            offline,
        ];
        assert_eq!(
            wall.visible_serials(&devices, &Preferences::default()),
            ["usb"]
        );
    }

    #[test]
    fn selection_uses_visible_order_for_ranges_and_ctrl_toggles() {
        let mut wall = Wall::default();
        let mut selected = HashSet::from(["hidden".to_owned()]);
        let visible = ["first", "second", "third", "fourth"].map(str::to_owned);
        wall.select(egui::Modifiers::NONE, "third", &visible, &mut selected);
        assert_eq!(selected, HashSet::from(["third".to_owned()]));
        wall.select(egui::Modifiers::SHIFT, "first", &visible, &mut selected);
        assert_eq!(
            selected,
            ["first", "second", "third"].map(str::to_owned).into()
        );
        wall.select(egui::Modifiers::CTRL, "second", &visible, &mut selected);
        assert_eq!(selected, ["first", "third"].map(str::to_owned).into());
        wall.select(
            egui::Modifiers::CTRL | egui::Modifiers::SHIFT,
            "fourth",
            &visible,
            &mut selected,
        );
        assert_eq!(selected, visible.into_iter().collect());
    }

    #[test]
    fn followers_never_include_master_offline_or_excluded_devices() {
        let master = device("master", "", "Brand");
        let excluded = device("excluded-ip:5555", "excluded", "Brand");
        let selected = device("selected", "", "Brand");
        let other = device("other", "", "Brand");
        let mut offline = device("offline", "", "Brand");
        offline.state = "offline".into();
        let mut prefs = Preferences::default();
        prefs.paused.insert("excluded".into());
        let visible = [&master, &excluded, &selected, &other, &offline];
        let selections = visible
            .iter()
            .filter(|device| device.serial != "other")
            .map(|device| device.serial.clone())
            .collect();
        assert_eq!(
            follower_targets(
                &visible,
                Some(&master),
                &selections,
                Scope::Selected,
                &prefs
            ),
            ["selected"],
        );
        assert_eq!(
            follower_targets(&visible, Some(&master), &selections, Scope::All, &prefs),
            ["other", "selected"],
        );
    }

    #[test]
    fn layout_and_smart_group_rules_round_trip() {
        let mut prefs = Preferences {
            card_width: 287.,
            master: Some("master".into()),
            ..Default::default()
        };
        prefs.smart_groups.insert(
            "QA".into(),
            Filter {
                brand: "Brand".into(),
                state: "Online".into(),
                ..Filter::default()
            },
        );
        let json = serde_json::to_string(&prefs).unwrap();
        let restored: Preferences = serde_json::from_str(&json).unwrap();
        assert_eq!(restored.card_width, 287.);
        assert_eq!(restored.master.as_deref(), Some("master"));
        let mut wall = Wall::default();
        wall.filter.smart = "QA".into();
        let devices = [device("master", "", "Brand"), device("other", "", "Other")];
        assert_eq!(wall.visible_serials(&devices, &restored), ["master"]);
    }

    #[test]
    fn image_input_uses_pixel_rect_and_clamps_a_drag_past_the_edge() {
        let image = Rect::from_min_max(pos2(200., 100.), pos2(600., 900.));
        assert_eq!(normalized(pos2(400., 500.), image), [0.5, 0.5]);
        assert_eq!(normalized(pos2(650., 70.), image), [1., 0.]);
    }

    #[test]
    fn stop_cancels_pending_element_match_and_first_tap() {
        let mut wall = Wall::default();
        let working = Arc::new(AtomicBool::new(false));
        wall.smart_cancel = Some(working.clone());
        wall.pending_tap = Some(([0.2, 0.8], std::time::Instant::now()));
        wall.stop();
        assert!(working.load(Ordering::Acquire));
        assert!(wall.pending_tap.is_none());
        assert!(wall.route.is_none());
    }
}
