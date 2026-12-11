//! History window, laid out like `src/HistoryView.tsx`: a light page with a header and a
//! grid of cards, each with a thumbnail and a caption.

use chrono::{Local, TimeZone};
use cpui::{Bitmap, Color, Sizing, Ui};
use pinshot_store::{CaptureRow, Store};

use crate::locale::tr;
use crate::platform;
use crate::theme;

pub struct HistoryState {
    pub items: Vec<CaptureRow>,
    pub thumbs: Vec<Option<Bitmap>>,
    pub status: Option<String>,
    pub confirming: bool,
    confirming_at: Option<std::time::Instant>,
}

impl HistoryState {
    pub fn new() -> Self {
        let mut state = Self {
            items: Vec::new(),
            thumbs: Vec::new(),
            status: None,
            confirming: false,
            confirming_at: None,
        };
        state.reload();
        state
    }

    pub fn reload(&mut self) {
        self.items = open_store()
            .and_then(|store| store.recent(200).map_err(|error| error.to_string()))
            .unwrap_or_default();
        self.thumbs = self
            .items
            .iter()
            .map(|item| thumbnail(item).and_then(|png| Bitmap::from_png(&png).ok()))
            .collect();
    }

    pub fn ui(&mut self, ui: &mut Ui<'_>) {
        if let Some(at) = self.confirming_at {
            if at.elapsed() > std::time::Duration::from_secs(4) {
                self.confirming = false;
                self.confirming_at = None;
            } else {
                ui.request_repaint_after(std::time::Duration::from_millis(200));
            }
        }
        let count = self.items.len();
        ui.scroll().w_fill().h_fill().children(|ui| {
            ui.column().w_fill().p(16).px(20).gap(12).children(|ui| {
                ui.row().w_fill().items_center().children(|ui| {
                    ui.text(tr("历史记录", "History"))
                        .text_size(17)
                        .font_semibold()
                        .text_color(theme::dark_text());
                    ui.spacer();
                    let count_label = if crate::locale::en() {
                        format!("{count} captures")
                    } else {
                        format!("共 {count} 张")
                    };
                    ui.text(count_label)
                        .text_sm()
                        .text_color(theme::muted_text());
                    if crate::hand_cursor(ui, |ui| {
                        ui.button(tr("刷新", "Refresh")).small().response()
                    }) {
                        self.reload();
                    }
                    if crate::hand_cursor(ui, |ui| {
                        ui.button(tr("清理", "Prune")).small().response()
                    }) {
                        self.prune();
                    }
                    if crate::hand_cursor(ui, |ui| {
                        ui.button(if self.confirming {
                            tr("确认清空？", "Clear all?")
                        } else {
                            tr("全部清空", "Clear all")
                        })
                        .small()
                        .response()
                    }) {
                        if self.confirming {
                            self.clear_all();
                        } else {
                            self.confirming = true;
                            self.confirming_at = Some(std::time::Instant::now());
                        }
                    }
                });

                if let Some(status) = &self.status {
                    ui.text(status).text_sm().text_color(theme::mid_text());
                }

                if self.items.is_empty() {
                    ui.text(tr("还没有截图", "No captures yet"))
                        .text_size(14)
                        .font_semibold()
                        .text_color(theme::muted_text());
                    ui.text(tr(
                        "按快捷键截图后，截图会自动出现在这里。",
                        "Press the capture shortcut and the shot shows up here.",
                    ))
                    .text_sm()
                    .muted();
                } else {
                    ui.grid(180.0).w_fill().gap(14.0).children(|ui| {
                        for index in 0..self.items.len() {
                            let item = &self.items[index];
                            let thumb = self.thumbs.get(index).and_then(|thumb| thumb.as_ref());
                            let mut action = None;
                            ui.column()
                                .w_fill()
                                .rounded(10)
                                .bg(theme::card())
                                .border(
                                    1.0,
                                    if item.favorite {
                                        Color::hex(0xf0c36d)
                                    } else {
                                        theme::card_border()
                                    },
                                )
                                .overflow_hidden()
                                .children(|ui| {
                                    if let Some(thumb) = thumb {
                                        if crate::hand_cursor(ui, |ui| {
                                            ui.image(thumb).w(Sizing::FILL).h(118.0).response()
                                        }) {
                                            action = Some(CardAction::Copy);
                                        }
                                    } else {
                                        ui.column().w_fill().h(118.0).bg(theme::muted());
                                    }
                                    ui.row().w_fill().px(8.0).py(6.0).items_center().children(
                                        |ui| {
                                            ui.text(format_time(item.created_at))
                                                .text_size(11)
                                                .text_color(theme::mid_text());
                                            ui.text(format!("{}×{}", item.width, item.height))
                                                .text_size(11)
                                                .muted();
                                            ui.spacer();
                                            if crate::hand_cursor(ui, |ui| {
                                                ui.button(tr("文", "T")).small().ghost().response()
                                            }) {
                                                action = Some(CardAction::Ocr);
                                            }
                                            if crate::hand_cursor(ui, |ui| {
                                                ui.button(if item.favorite { "★" } else { "☆" })
                                                    .small()
                                                    .ghost()
                                                    .response()
                                            }) {
                                                action = Some(CardAction::Favorite);
                                            }
                                            if crate::hand_cursor(ui, |ui| {
                                                ui.button("×").small().ghost().response()
                                            }) {
                                                action = Some(CardAction::Delete);
                                            }
                                        },
                                    );
                                });
                            if let Some(action) = action {
                                self.act(index, action);
                            }
                        }
                    });
                }
            });
        });
    }

    fn act(&mut self, index: usize, action: CardAction) {
        let Some(item) = self.items.get(index).cloned() else {
            return;
        };
        match action {
            CardAction::Copy => match platform::read_capture_png(&item) {
                Some(bytes) => {
                    if let Ok(image) = pinshot_app::decode_png(&bytes) {
                        if pinshot_app::copy_to_clipboard(&image).is_ok() {
                            self.status = Some(tr("已复制", "Copied").to_string());
                        }
                    }
                }
                None => {
                    self.status = Some(tr("读不到这张截图", "Cannot read the capture").to_string())
                }
            },
            CardAction::Ocr => match platform::read_capture_png(&item) {
                Some(bytes) => {
                    if let Ok(image) = pinshot_app::decode_png(&bytes) {
                        match pinshot_ocr::recognize(&image) {
                            Ok(lines) => {
                                let text = pinshot_ocr::plain_text(&lines);
                                if text.trim().is_empty() {
                                    self.status =
                                        Some(tr("没有识别到文字", "No text found").to_string());
                                } else if let Err(error) = pinshot_app::copy_text(&text) {
                                    self.status = Some(error.to_string());
                                } else {
                                    self.status = Some(tr("已复制文字", "Text copied").to_string());
                                }
                            }
                            Err(error) => self.status = Some(error.to_string()),
                        }
                    }
                }
                None => {
                    self.status = Some(tr("读不到这张截图", "Cannot read the capture").to_string())
                }
            },
            CardAction::Favorite => {
                if let Ok(mut store) = open_store() {
                    let _ = store.set_favorite(&item.id, !item.favorite);
                }
                self.reload();
            }
            CardAction::Delete => {
                if let Ok(mut store) = open_store() {
                    let _ = store.delete_capture(&item.id);
                }
                self.status = Some(tr("已删除", "Deleted").to_string());
                self.reload();
            }
        }
    }

    fn prune(&mut self) {
        let (config, _) = pinshot_core::Config::load();
        let policy = pinshot_store::RetainPolicy {
            keep_items: config.history.keep_items,
            keep_days: config.history.keep_days,
        };
        let now = std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .map(|elapsed| elapsed.as_secs() as i64)
            .unwrap_or(0);
        let removed = open_store()
            .and_then(|mut store| store.prune(policy, now).map_err(|error| error.to_string()))
            .unwrap_or(0);
        self.status = Some(if removed > 0 {
            if crate::locale::en() {
                format!("Removed {removed}")
            } else {
                format!("已清理 {removed} 张")
            }
        } else {
            tr("没有可清理的截图", "Nothing to prune").to_string()
        });
        self.reload();
    }

    fn clear_all(&mut self) {
        self.confirming = false;
        self.confirming_at = None;
        let removed = open_store()
            .and_then(|mut store| store.clear_all().map_err(|error| error.to_string()))
            .unwrap_or(0);
        self.status = Some(if removed > 0 {
            if crate::locale::en() {
                format!("Cleared {removed}")
            } else {
                format!("已清空 {removed} 张")
            }
        } else {
            tr("历史记录已经是空的", "History was already empty").to_string()
        });
        self.reload();
    }
}

#[derive(Clone, Copy)]
enum CardAction {
    Copy,
    Ocr,
    Favorite,
    Delete,
}

fn format_time(seconds: i64) -> String {
    let Some(date) = Local.timestamp_opt(seconds, 0).single() else {
        return String::new();
    };
    let fmt = if crate::locale::en() {
        "%m/%d %H:%M"
    } else {
        "%m-%d %H:%M"
    };
    date.format(fmt).to_string()
}

fn open_store() -> Result<Store, String> {
    let directory = pinshot_core::config::data_dir().join("history");
    Store::open(&directory).map_err(|error| error.to_string())
}

fn thumbnail(item: &CaptureRow) -> Option<Vec<u8>> {
    let cache = pinshot_core::config::data_dir()
        .join("history")
        .join("thumbs")
        .join(format!("{}.png", item.id));
    if let Ok(bytes) = std::fs::read(&cache) {
        return Some(bytes);
    }
    let store = open_store().ok()?;
    let hash = item.blob_hash.as_ref()?;
    let png = store.read_blob(hash).ok()?;
    let thumb = pinshot_app::thumbnail(&png, 320).ok()?;
    if let Some(parent) = cache.parent() {
        let _ = std::fs::create_dir_all(parent);
    }
    let _ = std::fs::write(&cache, &thumb);
    Some(thumb)
}
