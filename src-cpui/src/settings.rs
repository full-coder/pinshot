//! Settings window, laid out like `src/SettingsView.tsx`: light page, white cards, rows of
//! label + hint on the left and the control on the right.

use std::path::PathBuf;
use std::time::{Duration, Instant};

use cpui::{Color, Key, KeyCode, Shortcut, Ui};

use crate::locale::tr;
use crate::platform;
use crate::theme;
use pinshot_core::Config;

pub struct SettingsState {
    pub config: Config,
    pub save_dir: String,
    pub status: Option<&'static str>,
    pub warning: Option<String>,
    saved_at: Option<Instant>,
    recording: Option<HotkeyWhich>,
    note: Option<&'static str>,
}

#[derive(Clone, Copy, PartialEq, Eq)]
enum HotkeyWhich {
    Snip,
    Paste,
}

impl SettingsState {
    pub fn new() -> Self {
        let (config, warning) = Config::load();
        Self {
            save_dir: config.export.save_dir.display().to_string(),
            config,
            status: None,
            warning,
            saved_at: None,
            recording: None,
            note: None,
        }
    }

    pub fn ui(&mut self, ui: &mut Ui<'_>) {
        if self.recording.is_some() && self.record(ui) {
            return;
        }
        let mut changed = false;
        let copy = self.config.clone();

        ui.scroll().w_fill().h_fill().children(|ui| {
            ui.column()
                .w_fill()
                .p(16)
                .px(20)
                .gap(12)
                .children(|ui| {
                    ui.row().w_fill().items_center().children(|ui| {
                        ui.text(tr("设置", "Settings"))
                            .text_size(17)
                            .font_semibold()
                            .text_color(theme::dark_text());
                        ui.spacer();
                        let fresh = self
                            .saved_at
                            .is_some_and(|at| at.elapsed() < Duration::from_millis(1800));
                        if fresh {
                            ui.text(tr("已保存", "Saved")).text_sm().muted();
                            ui.request_repaint_after(Duration::from_millis(200));
                        }
                    });

                    if let Some(warning) = &self.warning {
                        ui.text(warning).text_sm().text_color(Color::hex(0x8c2f20));
                    }

                    // 语言
                    card(ui, tr("语言", "Language"), |ui| {
                        row(
                            ui,
                            tr("语言", "Language"),
                            Some(tr(
                                "立即生效，托盘菜单同步切换",
                                "Applies immediately, tray menu follows",
                            )),
                            |ui| {
                                let mut language = self.config.general.language.clone();
                                let options = ["auto", "zh", "en"];
                                let labels = [tr("跟随系统", "Follow system"), "简体中文", "English"];
                                let choices: Vec<(String, &str)> = options
                                    .iter()
                                    .zip(labels)
                                    .map(|(value, label)| (value.to_string(), label))
                                    .collect();
                                if ui.select(&mut language, &choices).w(150.0).changed() {
                                    self.config.general.language = language;
                                    crate::locale::set(&self.config.general.language);
                                    changed = true;
                                }
                            },
                        );
                    });

                    // 截图
                    card(ui, tr("截图", "Capture"), |ui| {
                        row(
                            ui,
                            tr("选区外遮罩", "Outside dim"),
                            Some(tr("0 表示不遮罩，1 表示全黑", "0 = none, 1 = black")),
                            |ui| {
                                let mut dim = self.config.capture.dim as f64;
                                ui.row().gap(8.0).items_center().children(|ui| {
                                    if ui.slider(&mut dim, 0.0..=1.0).w(160.0).changed() {
                                        self.config.capture.dim = dim as f32;
                                        changed = true;
                                    }
                                    ui.text(format!("{}%", (dim * 100.0).round()))
                                        .text_sm()
                                        .text_color(theme::mid_text());
                                });
                            },
                        );
                        row(
                            ui,
                            tr("放大镜倍率", "Magnifier"),
                            Some("2–16"),
                            |ui| {
                                let mut zoom = self.config.capture.magnifier_zoom as i64;
                                if ui.number_input(&mut zoom, 2..=16).w(80.0).changed() {
                                    self.config.capture.magnifier_zoom = zoom as u32;
                                    changed = true;
                                }
                            },
                        );
                        row(
                            ui,
                            tr("滚动截屏", "Scrolling capture"),
                            Some(tr(
                                "在选区里点「滚动截屏」后，画面会暂时隐藏，正常滚动页面即可，按 Enter 生成完整长图。",
                                "Pick “Scrolling capture”, scroll the page, then press Enter to stitch the long image.",
                            )),
                            |ui| {
                                ui.text(tr("已就绪", "Ready")).text_sm().muted();
                            },
                        );
                        row(
                            ui,
                            tr("保留预热窗口", "Keep warm windows"),
                            Some(tr(
                                "开启后截图框常驻内存，隔多久第一次截图都快；关闭时每次截图后 60 秒释放。",
                                "Keeps the overlay in memory so every capture is fast; off releases it 60s after a capture.",
                            )),
                            |ui| {
                                let mut warm = self.config.general.keep_warm;
                                if ui.switch(&mut warm, "").changed() {
                                    self.config.general.keep_warm = warm;
                                    changed = true;
                                }
                            },
                        );
                    });

                    // 保存
                    card(ui, tr("保存", "Saving"), |ui| {
                        row(ui, tr("保存目录", "Save folder"), None, |ui| {
                            ui.row().gap(8.0).items_center().children(|ui| {
                                if ui.text_input(&mut self.save_dir).w(300.0).changed() {
                                    self.config.export.save_dir = PathBuf::from(&self.save_dir);
                                    changed = true;
                                }
                                if crate::hand_cursor(ui, |ui| ui.button(tr("选择…", "Choose…")).small().response()) {
                                    if let Some(path) = platform::choose_directory() {
                                        self.save_dir = path.display().to_string();
                                        self.config.export.save_dir = path;
                                        changed = true;
                                    }
                                }
                            });
                        });
                    });

                    // 历史记录
                    card(ui, tr("历史记录", "History"), |ui| {
                        row(
                            ui,
                            tr("保留天数", "Keep days"),
                            Some(tr("超过天数的截图会被清理", "Older captures are removed")),
                            |ui| {
                                let mut days = self.config.history.keep_days as i64;
                                if ui.number_input(&mut days, 1..=365).w(80.0).changed() {
                                    self.config.history.keep_days = days as u32;
                                    changed = true;
                                }
                            },
                        );
                        row(
                            ui,
                            tr("最多保留", "Keep at most"),
                            Some(tr("条数上限", "Capture count limit")),
                            |ui| {
                                let mut items = self.config.history.keep_items as i64;
                                if ui
                                    .number_input(&mut items, 10..=100000)
                                    .w(100.0)
                                    .changed()
                                {
                                    self.config.history.keep_items = items as u32;
                                    changed = true;
                                }
                            },
                        );
                    });

                    // 快捷键
                    card(ui, tr("快捷键", "Shortcuts"), |ui| {
                        row(
                            ui,
                            tr("截图快捷键", "Capture shortcut"),
                            Some(tr("点一下再按键", "Click, then press a key")),
                            |ui| {
                                ui.row().gap(8.0).items_center().children(|ui| {
                                    if self.shortcut_button(ui, HotkeyWhich::Snip, &copy.general.hotkey_snip) {
                                        self.start_recording(HotkeyWhich::Snip);
                                    }
                                    if self.recording == Some(HotkeyWhich::Snip) {
                                        if let Some(note) = self.note {
                                            ui.text(note).text_size(11).text_color(theme::muted_text());
                                        }
                                    }
                                });
                            },
                        );
                        row(
                            ui,
                            tr("贴图快捷键", "Pin shortcut"),
                            Some(tr("贴出最近一次截图", "Pins the last capture")),
                            |ui| {
                                ui.row().gap(8.0).items_center().children(|ui| {
                                    if self.shortcut_button(ui, HotkeyWhich::Paste, &copy.general.hotkey_paste) {
                                        self.start_recording(HotkeyWhich::Paste);
                                    }
                                    if self.recording == Some(HotkeyWhich::Paste) {
                                        if let Some(note) = self.note {
                                            ui.text(note).text_size(11).text_color(theme::muted_text());
                                        }
                                    }
                                });
                            },
                        );
                        row(ui, tr("登录时启动", "Launch at login"), None, |ui| {
                            let mut launch = self.config.general.launch_at_login;
                            if ui.switch(&mut launch, "").changed() {
                                self.config.general.launch_at_login = launch;
                                platform::set_launch_at_login(launch);
                                changed = true;
                            }
                        });
                    });
                });
        });

        if changed {
            self.status = Some(tr("已保存", "Saved"));
            self.saved_at = Some(Instant::now());
            if let Err(error) = self.config.save() {
                self.warning = Some(error.to_string());
            }
        }
    }

    fn shortcut_button(&self, ui: &mut Ui<'_>, which: HotkeyWhich, value: &str) -> bool {
        let label = if self.recording == Some(which) {
            tr("按下快捷键…", "Press shortcut…").to_string()
        } else {
            let formatted = crate::format_shortcut(value);
            if formatted.is_empty() {
                tr("未设置", "Not set").to_string()
            } else {
                formatted
            }
        };
        crate::hand_cursor(ui, |ui| ui.button(label).small().response())
    }

    fn start_recording(&mut self, which: HotkeyWhich) {
        self.recording = Some(which);
        self.note = None;
        platform::suspend_hotkeys();
    }

    /// Handles the keys while recording; true when the frame's keys were consumed.
    fn record(&mut self, ui: &mut Ui<'_>) -> bool {
        let input = ui.input();
        if input.keys.contains(&Key::Escape) {
            self.stop_recording();
            return true;
        }
        if input
            .keys
            .iter()
            .any(|key| *key == Key::Backspace || *key == Key::Delete)
        {
            match self.recording {
                Some(HotkeyWhich::Snip) => self.config.general.hotkey_snip.clear(),
                Some(HotkeyWhich::Paste) => self.config.general.hotkey_paste.clear(),
                None => {}
            }
            self.finish_recording();
            return true;
        }
        let Some(shortcut) = input.shortcuts.first().copied() else {
            return true;
        };
        let Some(value) = shortcut_string(shortcut) else {
            self.note = Some(tr(
                "全局快捷键需要修饰键（F 键除外）",
                "A global shortcut needs a modifier (function keys excepted)",
            ));
            return true;
        };
        match self.recording {
            Some(HotkeyWhich::Snip) => self.config.general.hotkey_snip = value,
            Some(HotkeyWhich::Paste) => self.config.general.hotkey_paste = value,
            None => {}
        }
        self.finish_recording();
        true
    }

    fn finish_recording(&mut self) {
        let _ = self.config.save();
        platform::reload_hotkeys();
        self.recording = None;
        self.saved_at = Some(Instant::now());
    }

    fn stop_recording(&mut self) {
        self.recording = None;
        self.note = None;
        platform::reload_hotkeys();
    }
}

/// The config string `global-hotkey` expects, or `None` for a bare non-function key.
pub(crate) fn shortcut_string(shortcut: Shortcut) -> Option<String> {
    let mut parts: Vec<&str> = Vec::new();
    if shortcut.mods.cmd {
        parts.push("CommandOrControl");
    }
    if shortcut.mods.ctrl {
        parts.push("Control");
    }
    if shortcut.mods.alt {
        parts.push("Alt");
    }
    if shortcut.mods.shift {
        parts.push("Shift");
    }
    let key = match shortcut.key {
        KeyCode::Char(character) => {
            let upper = character.to_ascii_uppercase();
            if upper.is_ascii_alphabetic() {
                format!("Key{upper}")
            } else if character.is_ascii_digit() {
                format!("Digit{character}")
            } else {
                match character {
                    '-' => "Minus".to_string(),
                    '=' => "Equal".to_string(),
                    ',' => "Comma".to_string(),
                    '.' => "Period".to_string(),
                    '/' => "Slash".to_string(),
                    ';' => "Semicolon".to_string(),
                    '\'' => "Quote".to_string(),
                    '[' => "BracketLeft".to_string(),
                    ']' => "BracketRight".to_string(),
                    '\\' => "Backslash".to_string(),
                    '`' => "Backquote".to_string(),
                    _ => return None,
                }
            }
        }
        KeyCode::Named(key) => match key {
            Key::Enter => "Enter".to_string(),
            Key::Escape => "Escape".to_string(),
            Key::Space => "Space".to_string(),
            Key::Tab => "Tab".to_string(),
            Key::Backspace => "Backspace".to_string(),
            Key::Delete => "Delete".to_string(),
            Key::Left => "ArrowLeft".to_string(),
            Key::Right => "ArrowRight".to_string(),
            Key::Up => "ArrowUp".to_string(),
            Key::Down => "ArrowDown".to_string(),
            Key::Home => "Home".to_string(),
            Key::End => "End".to_string(),
            Key::PageUp => "PageUp".to_string(),
            Key::PageDown => "PageDown".to_string(),
            Key::F1 => "F1".to_string(),
            Key::F2 => "F2".to_string(),
            Key::F3 => "F3".to_string(),
            Key::F4 => "F4".to_string(),
            Key::F5 => "F5".to_string(),
            Key::F6 => "F6".to_string(),
            Key::F7 => "F7".to_string(),
            Key::F8 => "F8".to_string(),
            Key::F9 => "F9".to_string(),
            Key::F10 => "F10".to_string(),
            Key::F11 => "F11".to_string(),
            Key::F12 => "F12".to_string(),
            _ => return None,
        },
    };
    let function = key.len() > 1
        && key.starts_with('F')
        && key[1..].parse::<u32>().map(|n| n <= 12).unwrap_or(false);
    if parts.is_empty() && !function {
        return None;
    }
    let mut value = parts.join("+");
    if !value.is_empty() {
        value.push('+');
    }
    value.push_str(&key);
    Some(value)
}

fn card(ui: &mut Ui<'_>, heading: &str, children: impl FnOnce(&mut Ui<'_>)) {
    ui.column()
        .w_fill()
        .p(14)
        .px(16)
        .gap(10)
        .rounded(10)
        .bg(theme::card())
        .border(1.0, theme::card_border())
        .children(|ui| {
            ui.text(heading)
                .text_size(13)
                .font_semibold()
                .text_color(theme::mid_text());
            children(ui);
        });
}

fn row(ui: &mut Ui<'_>, title: &str, hint: Option<&str>, control: impl FnOnce(&mut Ui<'_>)) {
    ui.row().w_fill().items_center().gap(12.0).children(|ui| {
        ui.column().gap(2.0).children(|ui| {
            ui.text(title).text_size(13).text_color(theme::dark_text());
            if let Some(hint) = hint {
                ui.text(hint).text_size(11).text_color(theme::muted_text());
            }
        });
        ui.spacer();
        control(ui);
    });
}

/// The light theme CPUI widgets use inside settings and history, matched to the web page.
pub fn light_theme() -> cpui::Theme {
    let mut theme = cpui::Theme::light()
        .with_accent(theme::accent())
        .with_radius(6);
    theme.background = theme::page();
    theme.surface = theme::card();
    theme.foreground = theme::dark_text();
    theme.muted = Color::hex(0xf0f2f4);
    theme.muted_foreground = theme::muted_text();
    theme.border = theme::card_border();
    theme.border_strong = Color::hex(0xc9ced5);
    theme.accent = theme::accent();
    theme.accent_hover = Color::hex(0xf0_5740);
    theme.accent_active = Color::hex(0xd6_3d27);
    theme.accent_foreground = Color::hex(0xffffff);
    theme
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn command_shift_r_maps_to_the_config_string() {
        let shortcut = Shortcut {
            mods: cpui::Mods {
                cmd: true,
                shift: true,
                ..cpui::Mods::default()
            },
            key: KeyCode::Char('r'),
        };
        assert_eq!(
            shortcut_string(shortcut).as_deref(),
            Some("CommandOrControl+Shift+KeyR")
        );
    }

    #[test]
    fn a_bare_letter_is_refused_but_a_function_key_is_not() {
        let letter = Shortcut {
            mods: cpui::Mods::default(),
            key: KeyCode::Char('a'),
        };
        assert_eq!(shortcut_string(letter), None);

        let function = Shortcut {
            mods: cpui::Mods::default(),
            key: KeyCode::Named(Key::F5),
        };
        assert_eq!(shortcut_string(function).as_deref(), Some("F5"));
    }
}
