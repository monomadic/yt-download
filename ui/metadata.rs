//! The metadata inspector uses the same document as the embedded MKV tag.
use super::view::{CONTROL, PRIMARY, REGULAR, SECONDARY};
use figleaf::{Canvas, Clip, Rect, Shape, Text, hex, text::Backend};
use serde_json::Value;

#[derive(Default)]
pub struct Inspector {
    pub id: Option<u64>,
    pub log: bool,
    json: String,
    rows: Vec<(String, String)>,
    width: f32,
    layout: Vec<(Text, Text)>,
    height: f32,
    scroll: f32,
    limit: f32,
}

fn fields(key: &str, v: &Value, out: &mut Vec<(String, String)>) {
    match v {
        Value::Object(map) => {
            for (k, v) in map {
                fields(&format!("{key} · {k}"), v, out)
            }
        }
        Value::Array(items) if items.iter().any(|v| v.is_array() || v.is_object()) => {
            for (n, v) in items.iter().enumerate() {
                fields(&format!("{key} {}", n + 1), v, out)
            }
        }
        _ => {
            let value = match v {
                Value::String(s) => s.clone(),
                Value::Array(a) => a
                    .iter()
                    .map(|v| {
                        v.as_str()
                            .map(str::to_owned)
                            .unwrap_or_else(|| v.to_string())
                    })
                    .collect::<Vec<_>>()
                    .join(", "),
                _ => v.to_string(),
            };
            let value = if matches!(key, "upload_date" | "release_date") {
                crate::clock::published(&value).unwrap_or(value)
            } else {
                value
            };
            let mut label = key.replace('_', " ");
            if let Some(initial) = label.get_mut(..1) {
                initial.make_ascii_uppercase()
            }
            out.push((label, value));
        }
    }
}

impl Inspector {
    pub fn load(&mut self, id: u64, data: Option<Value>) {
        if self.id == Some(id) && data.is_some() {
            // Keep position on a refresh of the same document.
            if data
                .as_ref()
                .and_then(|d| serde_json::to_string_pretty(d).ok())
                .as_ref()
                == Some(&self.json)
            {
                return;
            }
        }
        *self = Self::default();
        let Some(data) = data else { return };
        let Some(map) = data.as_object() else { return };
        self.id = Some(id);
        self.json = serde_json::to_string_pretty(&data).unwrap_or_default();
        let first = [
            "channel",
            "uploader",
            "upload_date",
            "description",
            "tags",
            "categories",
            "view_count",
            "like_count",
            "title",
            "duration",
            "webpage_url",
            "chapters",
        ];
        let last = [
            "requested_formats",
            "formats",
            "thumbnails",
            "subtitles",
            "automatic_captions",
        ];
        for k in first
            .iter()
            .copied()
            .chain(
                map.keys()
                    .map(String::as_str)
                    .filter(|k| !first.contains(k) && !last.contains(k)),
            )
            .chain(last)
        {
            if let Some(v) = map.get(k) {
                fields(k, v, &mut self.rows)
            }
        }
    }
    pub fn copy(&self) -> String {
        self.json.clone()
    }
    pub fn scroll(&mut self, by: f32) {
        self.scroll = (self.scroll + by).clamp(0., self.limit)
    }
    pub fn draw(&mut self, c: &mut Canvas, area: Rect, backend: &mut dyn Backend) {
        if area.h <= 0. {
            return;
        }
        if self.width != area.w {
            self.width = area.w;
            self.height = 0.;
            self.layout.clear();
            let column = (area.w * 0.29).clamp(112., 172.).round();
            let measure =
                |s: &str, x: f32, y: f32, w: f32, color: u32, backend: &mut dyn Backend| {
                    let mut t = Text::new(s, Rect::new(x, y, w, 17.))
                        .font(REGULAR)
                        .color(hex(color))
                        .size(12., 17.)
                        .wrap();
                    t.rect.h = t.measure(backend, Some(w)).map_or(17., |m| m[1].max(17.));
                    t
                };
            for (k, v) in &self.rows {
                let key = measure(k, 0., self.height, column - 12., SECONDARY, backend);
                let val = measure(
                    v,
                    column,
                    self.height,
                    area.w - column - 12.,
                    PRIMARY,
                    backend,
                );
                self.height += key.rect.h.max(val.rect.h) + 7.;
                self.layout.push((key, val));
            }
        }
        self.limit = (self.height - area.h).max(0.);
        self.scroll = self.scroll.min(self.limit);
        let mut list = Canvas::new();
        let start = self
            .layout
            .partition_point(|(k, v)| k.rect.y + k.rect.h.max(v.rect.h) < self.scroll);
        for (k, v) in &self.layout[start..] {
            if k.rect.y > self.scroll + area.h {
                break;
            }
            for mut t in [k.clone(), v.clone()] {
                t.rect.x += area.x;
                t.rect.y += area.y - self.scroll;
                list.text(t);
            }
        }
        if self.limit > 0. {
            let len = (area.h * area.h / self.height).max(18.).min(area.h);
            let y = area.y + (area.h - len) * self.scroll / self.limit;
            list.shape(
                Shape::rect(Rect::new(area.x + area.w - 3., y, 3., len))
                    .radius(1.5)
                    .fill(hex(CONTROL)),
            );
        }
        list.intersect_clip(Clip::rounded_rect(area, [0.; 4]));
        c.append_at(list, [0., 0.]);
    }
}
