use crate::{
    adb::Device,
    control::{self, Input},
    jobs::{Jobs, Step},
    macros::Macros,
};
use eframe::egui::{self, TextEdit, Ui};
use std::{collections::HashMap, sync::Mutex};

#[derive(Default, PartialEq, Clone, Copy)]
enum Mode {
    #[default]
    Same,
    Lines,
    Custom,
    Template,
}

#[derive(Default)]
pub(super) struct Text {
    mode: Mode,
    source: String,
    values: HashMap<String, String>,
    clear: bool,
    enter: bool,
    mask: bool,
    error: String,
}

fn parse_csv(bytes: &[u8]) -> Result<HashMap<String, String>, String> {
    let mut reader = csv::Reader::from_reader(bytes);
    if !reader
        .headers()
        .map_err(|e| e.to_string())?
        .iter()
        .eq(["serial", "text"])
    {
        return Err("Expected CSV header: serial,text".into());
    }
    let mut values = HashMap::new();
    for record in reader.records() {
        let record = record.map_err(|e| e.to_string())?;
        let id = record[0].trim();
        if id.is_empty() || values.insert(id.to_owned(), record[1].to_owned()).is_some() {
            return Err("Empty or duplicate serial in CSV".into());
        }
    }
    Ok(values)
}

impl Text {
    fn mapped(
        &self,
        targets: &[String],
        devices: &[Device],
    ) -> Result<HashMap<String, String>, String> {
        let lines: Vec<_> = self.source.lines().collect();
        if self.mode == Mode::Lines && lines.len() != targets.len() {
            return Err(format!(
                "{} lines for {} targets. Provide one line per device.",
                lines.len(),
                targets.len()
            ));
        }
        targets
            .iter()
            .enumerate()
            .map(|(i, id)| {
                let text = match self.mode {
                    Mode::Same => self.source.clone(),
                    Mode::Lines => lines[i].to_owned(),
                    Mode::Custom => self.values.get(id).cloned().unwrap_or_default(),
                    Mode::Template => {
                        let model = devices
                            .iter()
                            .find(|d| &d.serial == id)
                            .map(|d| d.model.as_str())
                            .filter(|s| !s.is_empty())
                            .unwrap_or(id);
                        self.source
                            .replace("{index}", &format!("{:02}", i + 1))
                            .replace("{device_name}", model)
                            .replace("{serial}", id)
                    }
                };
                if text.is_empty() {
                    return Err(format!("Missing text for {id}"));
                }
                if text.len() > (1 << 18) - 14 {
                    return Err(format!("Text for {id} exceeds the clipboard limit"));
                }
                Ok((id.clone(), text))
            })
            .collect()
    }
    pub(super) fn ui(
        &mut self,
        ui: &mut Ui,
        targets: &[String],
        devices: &[Device],
        jobs: &mut Jobs,
        macros: &mut Macros,
    ) -> bool {
        ui.horizontal_wrapped(|ui| {
            for (mode, label) in [
                (Mode::Same, "Same text"),
                (Mode::Lines, "One line each"),
                (Mode::Custom, "Per device"),
                (Mode::Template, "Template"),
            ] {
                ui.selectable_value(&mut self.mode, mode, label);
            }
            if ui
                .button("Import CSV")
                .on_hover_text("UTF-8, header: serial,text")
                .clicked()
            {
                if let Some(path) = rfd::FileDialog::new()
                    .add_filter("CSV", &["csv"])
                    .pick_file()
                {
                    match std::fs::read(path)
                        .map_err(|e| e.to_string())
                        .and_then(|s| parse_csv(&s))
                    {
                        Ok(values) => {
                            self.mode = Mode::Custom;
                            self.values = values;
                            self.error.clear()
                        }
                        Err(e) => self.error = e,
                    }
                }
            }
        });
        if !self.error.is_empty() {
            ui.colored_label(ui.visuals().error_fg_color, &self.error);
        }
        ui.horizontal_wrapped(|ui| {
            ui.checkbox(&mut self.clear, "Select all & delete first");
            ui.checkbox(&mut self.enter, "Press Enter");
            ui.checkbox(&mut self.mask, "Sensitive (mask, no macro or retry)");
            if ui.button("Reset text").clicked() {
                self.source.clear();
                self.values.clear();
                self.error.clear();
            }
        });
        ui.small("Focus a text field on each phone. Paste replaces the Android clipboard; some apps block paste.");
        if self.mode == Mode::Template {
            ui.label("Variables: {index}, {device_name}, {serial}");
        }
        if self.mode != Mode::Custom {
            ui.add(
                TextEdit::multiline(&mut self.source)
                    .password(self.mask)
                    .desired_rows(4)
                    .desired_width(f32::INFINITY),
            );
        }
        egui::ScrollArea::vertical()
            .id_salt("text-order")
            .max_height(240.)
            .show(ui, |ui| {
                for (i, id) in targets.iter().enumerate() {
                    ui.push_id(id, |ui| {
                        ui.horizontal_wrapped(|ui| {
                            ui.label(format!("{:02}  {id}", i + 1));
                            if self.mode == Mode::Custom {
                                ui.add(
                                    TextEdit::multiline(self.values.entry(id.clone()).or_default())
                                        .desired_rows(1)
                                        .password(self.mask),
                                );
                            }
                        })
                    });
                }
            });
        let values = match self.mapped(targets, devices) {
            Ok(v) => v,
            Err(e) => {
                ui.small(e);
                return false;
            }
        };
        if !ui
            .add_enabled(!values.is_empty(), egui::Button::new("Send text"))
            .clicked()
        {
            return false;
        }
        let (clear, enter, mask) = (self.clear, self.enter, self.mask);
        if !mask && self.mode == Mode::Same {
            for input in inputs(self.source.clone(), clear, enter) {
                macros.record_input(&input);
            }
        }
        if mask {
            self.source.clear();
            self.values.clear();
        }
        let values = Mutex::new(values);
        jobs.enqueue(
            "Input text",
            targets.to_vec(),
            vec![Step::new("Paste", move |id| {
                let text = {
                    let mut values = values.lock().map_err(|_| "Text unavailable")?;
                    if mask {
                        values.remove(id)
                    } else {
                        values.get(id).cloned()
                    }
                }
                .ok_or("Re-enter sensitive text to retry")?;
                control::send_batch(id, inputs(text, clear, enter))
                    .map_err(|_| "Could not send input")?;
                Ok("Sent; verify the focused field".into())
            })],
            false,
        )
    }
}

fn inputs(text: String, clear: bool, enter: bool) -> Vec<Input> {
    let mut events = Vec::new();
    if clear {
        for pressed in [true, false] {
            events.push(Input::Key {
                code: 29,
                pressed,
                repeat: 0,
                meta: 0x1000,
            });
        }
        events.push(Input::KeyPress(67));
    }
    events.push(Input::Text(text));
    if enter {
        events.push(Input::KeyPress(66));
    }
    events
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn csv_uses_serial_not_row_position() {
        let data = parse_csv("serial,text\r\nb,\"Đúng, rồi\"\r\na,\"hello\nworld\"\r\n".as_bytes())
            .unwrap();
        assert_eq!(data["a"], "hello\nworld");
        assert_eq!(data["b"], "Đúng, rồi");
        assert!(parse_csv(b"serial,text\na,1\na,2").is_err());
    }
    #[test]
    fn mapping_rejects_missing_and_respects_wall_order() {
        let mut t = Text {
            mode: Mode::Lines,
            source: "one".into(),
            ..Default::default()
        };
        let ids = ["b".into(), "a".into()];
        assert!(t.mapped(&ids, &[]).is_err());
        t.source = "one\r\ntwo".into();
        assert_eq!(t.mapped(&ids, &[]).unwrap()["a"], "two");
        t.mode = Mode::Template;
        t.source = "{index}-{serial}".into();
        assert_eq!(t.mapped(&ids, &[]).unwrap()["b"], "01-b");
    }
}
