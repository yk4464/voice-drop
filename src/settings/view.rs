use super::{Form, canvas::*};
use crate::model::{AudioFormat, CodexMode, TalkMode};

pub(super) const DAYS: [u32; 7] = [1, 3, 7, 14, 30, 90, 0];
pub(super) const TOP: f32 = 82.;
const LEFT: f32 = 208.;
const FOOT: f32 = 76.;
const SIDEBAR: u32 = 0x131315;
const BG: u32 = 0x242426;
const EDGE: u32 = 0x343436;
const WELL: u32 = 0x171719;
const INK: u32 = 0xf5f5f5;
const SUB: u32 = 0xb0b0b4;
const ACCENT: u32 = 0xff8067;
const WARN: u32 = 0xffce8c;

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub(super) enum Page {
    #[default]
    Record,
    Delivery,
    History,
}

impl Page {
    fn title(self) -> &'static str {
        match self {
            Self::Record => "录音设置",
            Self::Delivery => "发送与存储",
            Self::History => "最近录音",
        }
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(super) enum Control {
    Nav(Page),
    Close,
    Cancel,
    Minimize,
    Startup,
    Bind,
    Mode(TalkMode),
    Refresh,
    Device,
    Format(AudioFormat),
    Codex(CodexMode),
    Restricted(bool),
    Edit(usize),
    Browse,
    Days,
    Play(usize),
    Seek(usize),
    More(usize),
    Copy(usize),
    OpenFolder,
    Save,
    Scroll,
}
use Control::*;

impl Control {
    pub fn is_row(self) -> bool {
        matches!(self, Play(_) | Seek(_) | More(_) | Copy(_))
    }
}

fn clock(seconds: u64) -> String {
    if seconds >= 3600 {
        format!(
            "{}:{:02}:{:02}",
            seconds / 3600,
            seconds / 60 % 60,
            seconds % 60
        )
    } else {
        format!("{}:{:02}", seconds / 60, seconds % 60)
    }
}

fn file_size(bytes: u64) -> String {
    if bytes < 1_000_000 {
        format!("{} KB", bytes.div_ceil(1_000))
    } else {
        format!("{:.1} MB", bytes as f64 / 1_000_000.)
    }
}

pub(super) struct Hit {
    pub control: Control,
    pub area: Rect,
    pub hint: String,
}

pub(super) fn day_label(days: u32) -> String {
    if days == 0 {
        "不自动清理".to_owned()
    } else {
        format!("{days} 天")
    }
}

#[derive(Clone, Copy)]
pub(super) struct Layout {
    pub width: f32,
    pub height: f32,
    pub page: Rect,
    pub limit: f32,
    pub offset: f32,
    pub editors: [Option<Rect>; 2],
}

impl Layout {
    fn switch_rect(self) -> Rect {
        rect(116., self.height - 50., 42., 24.)
    }

    fn segment_rect(self, center: f32) -> Rect {
        rect(self.width - 291., center - 20., 242., 40.)
    }

    pub fn motion_area(self, control: Control) -> Option<(Rect, u32)> {
        match control {
            Nav(_) => Some((rect(13., TOP, 154., 138.).inset(-2.), SIDEBAR)),
            Startup => Some((self.switch_rect().inset(-2.), SIDEBAR)),
            Codex(_) if self.offset <= 4. => {
                // 局部 DC 的原点按 4 个逻辑像素对齐，使 125%～175% 下的文字基线与整页一致。
                // 滚动超过预留边距时改用整页裁剪。
                let r = self.segment_rect(TOP + 31.).inset(-5.);
                Some((r, BG))
            }
            _ => None,
        }
    }

    pub fn new(width: f32, height: f32, f: &Form) -> Self {
        let page = rect(LEFT, TOP, width - LEFT - 28., (height - TOP - FOOT).max(1.));
        let extra = if f.settings.restricted { 52. } else { 0. };
        let content = match f.page {
            Page::Record => 364.,
            Page::Delivery => 308. + extra,
            Page::History => f.history.len() as f32 * 74.,
        };
        let limit = (content - page.h).max(0.);
        let offset = f.scroll.clamp(0., limit);
        let mut editors = [None, None];
        if f.page == Page::Delivery {
            if f.settings.restricted {
                editors[0] = Some(rect(229., TOP + 126. - offset, page.w - 42., 38.));
            }
            editors[1] = Some(rect(229., TOP + 184. + extra - offset, page.w - 109., 38.));
        }
        Self {
            width,
            height,
            page,
            limit,
            offset,
            editors,
        }
    }

    pub fn thumb(self) -> Rect {
        let h = self.page.h;
        let len = (h * h / (self.limit + h)).max(24.);
        let top = TOP + (h - len) * self.offset / self.limit.max(1.);
        rect(self.width - 13., top, 6., len)
    }
}

pub(super) struct View<'a> {
    pub c: &'a Canvas,
    pub form: &'a Form,
    pub layout: Layout,
    pub hover: Option<Control>,
    pub pressed: Option<Control>,
    pub focus: Option<Control>,
    pub hits: Vec<Hit>,
}

impl View<'_> {
    fn item(&mut self, control: Control, mut area: Rect, hint: impl Into<String>) {
        if !matches!(
            control,
            Nav(_) | Minimize | Close | Cancel | Save | Startup | OpenFolder
        ) {
            let bottom = (area.y + area.h).min(self.layout.height - FOOT);
            area.y = area.y.max(TOP);
            area.h = bottom - area.y;
        }
        if area.h > 0. {
            self.hits.push(Hit {
                control,
                area,
                hint: hint.into(),
            });
        }
    }

    fn line(&self, y: f32) {
        self.c
            .fill(rect(229., y, self.layout.page.w - 42., 1.), 0., EDGE);
    }

    fn label(&self, y: f32, icon: &str, title: &str) {
        match icon {
            "wave" => {
                for (i, h) in [4., 9., 15., 8., 4.].into_iter().enumerate() {
                    self.c
                        .fill(rect(229.5 + i as f32 * 4., y - h / 2., 1.4, h), 0.7, SUB);
                }
            }
            "folder" => {
                self.c.fill(rect(230., y - 6.5, 8., 7.), 2., SUB);
                self.c.panel(rect(230., y - 4., 16.5, 11.), 2., BG, SUB);
                self.c.fill(rect(231., y - 5.5, 6., 5.), 1., BG);
            }
            _ => self
                .c
                .text(rect(228., y - 14., 20., 28.), icon, Font::Icon, SUB),
        }
        self.c.text(
            rect(258., y - 14., self.layout.width - 319., 28.),
            title,
            Font::Body,
            INK,
        );
    }

    fn border(&self, id: Control) -> u32 {
        if self.focus == Some(id) {
            ACCENT
        } else if self.hover == Some(id) {
            0xb6b5bb
        } else {
            0x46464b
        }
    }

    fn button(&mut self, id: Control, r: Rect, label: &str, hint: impl Into<String>, warn: bool) {
        self.item(id, r, hint);
        let (bg, fg, font) = if id == Save {
            (
                if self.pressed == Some(id) {
                    0xe36b55
                } else {
                    ACCENT
                },
                0x291611,
                Font::Primary,
            )
        } else {
            (
                if self.pressed == Some(id) {
                    0x29292d
                } else {
                    0x353539
                },
                if warn { WARN } else { INK },
                Font::Button,
            )
        };
        let edge = if id == Save && self.focus != Some(id) && self.hover != Some(id) {
            bg
        } else if id == Save {
            INK
        } else {
            self.border(id)
        };
        self.c.panel(r, 9., bg, edge);
        self.c.text(r, label, font, fg);
    }

    fn tool(&mut self, id: Control, r: Rect, glyph: &str, hint: &str) {
        self.item(id, r, hint);
        let selected = self.hover == Some(id) || self.focus == Some(id);
        if selected {
            self.c.fill(r, 8., 0x343437);
        }
        self.c
            .text(r, glyph, Font::Tool, if selected { INK } else { SUB });
    }

    fn startup(&mut self) {
        let r = self.layout.switch_rect();
        let value = self.form.value(Startup);
        self.item(Startup, r, "登录 Windows 时在后台启动");
        let channel = |shift: u32| {
            let start = ((0x54545bu32 >> shift) & 255) as f32;
            let end = ((ACCENT >> shift) & 255) as f32;
            ((start + (end - start) * value).round() as u32) << shift
        };
        let bg = channel(16) | channel(8) | channel(0);
        if self.focus == Some(Startup) || self.hover == Some(Startup) {
            self.c.fill(r.inset(-1.), 13., SUB);
        }
        self.c.fill(r, 12., bg);
        self.c.fill(
            rect(r.x + 3. + 18. * value, r.y + 3., 18., 18.),
            9.,
            0xffffff,
        );
    }

    fn segment(&mut self, center: f32, selected: Control, options: &[(Control, &str, &str)]) {
        let panel = self.layout.segment_rect(center);
        self.c.fill(panel, 11., WELL);
        let w = (panel.w - 6.) / options.len() as f32;
        let area = |i: f32| rect(panel.x + 3. + w * i, center - 17., w, 34.);
        for (i, &(id, _, _)) in options.iter().enumerate() {
            let r = area(i as f32);
            let bg = if self.hover == Some(id) {
                0x303034
            } else {
                WELL
            };
            if self.focus == Some(id) {
                self.c.panel(r.inset(-1.), 8., bg, ACCENT);
            } else if self.hover == Some(id) {
                self.c.fill(r, 7., bg);
            }
        }
        let position = match selected {
            Codex(_) => self.form.value(selected),
            _ => options.iter().position(|o| o.0 == selected).unwrap_or(0) as f32,
        };
        self.c.fill(area(position), 7., 0x3f3f44);
        for (i, &(id, label, hint)) in options.iter().enumerate() {
            let r = area(i as f32);
            self.item(id, r, hint);
            let (fg, font) = if selected == id {
                (INK, Font::Primary)
            } else if self.hover == Some(id) {
                (INK, Font::Button)
            } else {
                (SUB, Font::Button)
            };
            self.c.text(r, label, font, fg);
        }
    }

    fn codex(&mut self) {
        self.segment(
            TOP - self.layout.offset + 31.,
            Codex(self.form.settings.codex_mode()),
            &[
                (
                    Codex(CodexMode::CopyOnly),
                    "仅复制",
                    "只复制录音文件，按 Ctrl + V 手动附加。",
                ),
                (
                    Codex(CodexMode::Attach),
                    "仅附加",
                    "将录音附加到原输入框，由你确认发送。",
                ),
                (
                    Codex(CodexMode::Send),
                    "自动发送",
                    "仅在原草稿为空且没有其他附件时尝试发送。",
                ),
            ],
        );
    }

    fn picker(&mut self, id: Control, r: Rect, label: &str, hint: &str) {
        self.item(id, r, hint);
        self.c.panel(r, 9., WELL, self.border(id));
        self.c.text(
            rect(r.x + 12., r.y, r.w - 47., r.h),
            label,
            Font::Small,
            INK,
        );
        self.c.text(
            rect(r.x + r.w - 31., r.y, 22., r.h),
            "\u{e70d}",
            Font::Tool,
            SUB,
        );
    }

    fn record(&mut self) {
        let f = self.form;
        let s = &f.settings;
        let y = TOP - self.layout.offset;
        let w = self.layout.page.w;
        self.c.panel(rect(LEFT, y, w, 153.), 15., BG, EDGE);
        let hint = if f.binding {
            "支持组合键和鼠标侧键，按 Esc 取消。"
        } else if s.hotkey.affects_typing() {
            "此键会影响输入，建议限定生效范围。"
        } else {
            ""
        };
        self.label(
            y + if hint.is_empty() { 39. } else { 27. },
            "\u{e765}",
            "录音快捷键",
        );
        self.c.text(
            rect(229., y + 40., w - 150., 24.),
            hint,
            Font::Status,
            if f.binding { ACCENT } else { WARN },
        );
        let name = if f.binding {
            "请按键…".to_owned()
        } else {
            s.hotkey.display_name()
        };
        let cap_width = (name
            .chars()
            .map(|c| if c.is_ascii() { 8. } else { 15. })
            .sum::<f32>()
            + 56.)
            .clamp(104., 202.);
        let cap = rect(LEFT + w - 21. - cap_width, y + 19., cap_width, 39.);
        self.item(
            Bind,
            cap,
            format!("{name} · 点击后按下新的快捷键，按 Esc 取消"),
        );
        self.c
            .fill(rect(cap.x, cap.y + 3., cap.w, cap.h), 10., 0x161619);
        self.c.panel(
            cap,
            9.,
            if self.hover == Some(Bind) {
                0x45454a
            } else {
                0x37373b
            },
            if f.binding { ACCENT } else { self.border(Bind) },
        );
        self.c.text(
            rect(cap.x + 8., cap.y, cap.w - 43., cap.h),
            &name,
            Font::Primary,
            INK,
        );
        self.c.text(
            rect(cap.x + cap.w - 36., cap.y, 24., cap.h),
            "\u{e70f}",
            Font::Tool,
            SUB,
        );
        self.line(y + 77.);
        self.label(y + 115., "wave", "录音方式");
        self.segment(
            y + 115.,
            Mode(s.mode),
            &[
                (
                    Mode(TalkMode::Hold),
                    "按住说话",
                    "松开快捷键结束，按 Esc 取消。鼠标靠近录音条可取消或完成。",
                ),
                (
                    Mode(TalkMode::Toggle),
                    "单击切换",
                    "再按一次结束，按 Esc 取消。鼠标靠近录音条可取消或完成。",
                ),
            ],
        );
        self.c.panel(rect(LEFT, y + 170., w, 184.), 15., BG, EDGE);
        self.label(y + 199., "\u{e720}", "麦克风");
        self.tool(
            Refresh,
            rect(LEFT + w - 51., y + 185., 30., 28.),
            "\u{e72c}",
            "刷新输入设备",
        );
        let label = f.device_label();
        self.picker(Device, rect(229., y + 221., w - 42., 40.), &label, &label);
        self.line(y + 279.);
        self.label(y + 317., "\u{e8d6}", "音频格式");
        self.segment(
            y + 317.,
            Format(s.format),
            &[
                (
                    Format(AudioFormat::M4a),
                    "M4A",
                    "AAC，48 kHz，96 kbps，约 720 KB / 分钟",
                ),
                (
                    Format(AudioFormat::Ogg),
                    "Opus",
                    "Ogg Opus（.ogg），单声道语音，24 kbps 可变码率，约 180 KB / 分钟",
                ),
                (
                    Format(AudioFormat::Mp3),
                    "MP3",
                    "48 kHz，128 kbps，约 960 KB / 分钟",
                ),
                (
                    Format(AudioFormat::Wav),
                    "WAV",
                    "无损 PCM，48 kHz，16 位，约 5.8 MB / 分钟",
                ),
            ],
        );
    }

    fn delivery(&mut self) {
        let f = self.form;
        let s = &f.settings;
        let y = TOP - self.layout.offset;
        let w = self.layout.page.w;
        let right = LEFT + w - 21.;
        let extra = if s.restricted { 52. } else { 0. };
        self.c.panel(rect(LEFT, y, w, 127. + extra), 15., BG, EDGE);
        self.label(y + 31., "\u{e724}", "在 Codex 中");
        self.codex();
        self.line(y + 61.);
        self.label(y + 94., "\u{e81d}", "快捷键范围");
        self.segment(
            y + 94.,
            Restricted(s.restricted),
            &[
                (
                    Restricted(false),
                    "全局",
                    "在所有应用中启用录音快捷键，其他应用只复制录音文件。",
                ),
                (
                    Restricted(true),
                    "指定应用",
                    "多个程序名用逗号分隔，例如 Codex, notepad.exe",
                ),
            ],
        );
        let y = y + extra;
        self.c.panel(rect(LEFT, y + 143., w, 165.), 15., BG, EDGE);
        self.label(y + 166., "folder", "录音文件夹");
        for (index, field) in self.layout.editors.iter().enumerate() {
            if let Some(r) = *field {
                self.c.panel(r, 8., WELL, self.border(Edit(index)));
            }
        }
        if let Some(r) = self.layout.editors[0] {
            self.item(Edit(0), r, "多个程序名用逗号分隔，例如 Codex, notepad.exe");
        }
        if let Some(r) = self.layout.editors[1] {
            self.item(Edit(1), r, "录音文件夹");
        }
        self.button(
            Browse,
            rect(right - 59., y + 184., 59., 38.),
            "浏览",
            "选择录音保存位置",
            false,
        );
        self.line(y + 236.);
        self.label(y + 271., "\u{e823}", "保留时间");
        self.picker(
            Days,
            rect(right - 148., y + 252., 148., 38.),
            &day_label(s.keep_days),
            "待重试或剪贴板仍在使用的录音会保留",
        );
    }

    fn history(&mut self) {
        let page = self.layout.page;
        if self.form.history.is_empty() {
            let center = page.y + page.h.min(294.) / 2.;
            for (i, h) in [10., 22., 30., 18., 36., 25., 12.].iter().enumerate() {
                self.c.fill(
                    rect(
                        LEFT + page.w / 2. - 19. + i as f32 * 6.,
                        center - 17. - h / 2.,
                        3.,
                        *h,
                    ),
                    1.5,
                    ACCENT,
                );
            }
            self.c.text(
                rect(LEFT, center + 10., page.w, 24.),
                if self.form.history_loading {
                    "正在读取录音…"
                } else if self.form.unavailable {
                    "暂时没有可用录音"
                } else {
                    "还没有录音"
                },
                Font::Button,
                SUB,
            );
            return;
        }
        for (i, row) in self.form.history.iter().enumerate() {
            let y = TOP + i as f32 * 74. - self.layout.offset;
            if y + 66. <= TOP || y >= TOP + page.h {
                continue;
            }
            let active = self.form.progress(i);
            let playing = active.is_some_and(|p| !p.paused);
            let edge = if active.is_some() { 0x815046 } else { EDGE };
            self.c.panel(rect(LEFT, y, page.w, 66.), 14., BG, edge);
            let play = rect(LEFT + 15., y + 14., 38., 38.);
            let hint = if playing {
                "暂停试听"
            } else if active.is_some() {
                "继续试听"
            } else {
                "试听录音"
            };
            self.item(Play(i), play, hint);
            let hot = self.hover == Some(Play(i));
            let color = if active.is_some() {
                if hot { 0xff9a82 } else { ACCENT }
            } else if hot {
                0x48484d
            } else {
                0x36363b
            };
            let circle = if self.pressed == Some(Play(i)) {
                play.inset(1.5)
            } else {
                play
            };
            if self.focus == Some(Play(i)) {
                self.c.fill(circle.inset(-2.), 21., ACCENT);
                self.c.fill(circle.inset(-1.), 20., BG);
            }
            self.c.fill(circle, 19., color);
            self.c.text(
                rect(
                    play.x + if playing { 0. } else { 1. },
                    play.y,
                    play.w,
                    play.h,
                ),
                if playing { "\u{e769}" } else { "\u{e768}" },
                Font::Icon,
                if active.is_some() { 0x291611 } else { INK },
            );
            let x = LEFT + 67.;
            let right = LEFT + page.w;
            let w = right - 159. - x;
            let mut length = String::new();
            let mut detail = None;
            let mut seek = None;
            if let Some(progress) = active {
                if progress.duration.is_zero() {
                    detail = Some("正在打开录音…".to_owned());
                } else {
                    let total = progress.duration.as_secs_f32();
                    let fraction = self
                        .form
                        .seeking
                        .unwrap_or(progress.position.as_secs_f32() / total)
                        .clamp(0., 1.);
                    let seconds = (fraction * total) as u64;
                    length = format!(
                        "{} / {}",
                        clock(seconds),
                        clock((total.round() as u64).max(1))
                    );
                    seek = Some(fraction);
                }
            } else {
                let ext = row
                    .path
                    .extension()
                    .unwrap_or_default()
                    .to_string_lossy()
                    .to_ascii_uppercase();
                let format = if row.original {
                    "原始 WAV"
                } else if ext == "OGG" {
                    "Opus"
                } else {
                    &ext
                };
                detail = Some(format!("{format}  ·  {}", file_size(row.bytes)));
                match &row.duration {
                    Some(Ok(time)) => length = clock((time.as_secs_f64().round() as u64).max(1)),
                    Some(Err(_)) => length = "时长未知".to_owned(),
                    None => {}
                }
            }
            let space = (length.len() as f32 * 8. + 6.).max(45.);
            let label = if w - space < 113. {
                row.label.split_whitespace().next_back().unwrap_or_default()
            } else {
                &row.label
            };
            self.c
                .text(rect(x, y + 10., w - space, 23.), label, Font::Small, INK);
            self.c.text(
                rect(x + w - space, y + 10., space, 23.),
                &length,
                Font::Time,
                if active.is_some() { ACCENT } else { SUB },
            );
            if let Some(fraction) = seek {
                let track = rect(x, y + 34., w, 24.);
                self.item(Seek(i), track, "拖动调整进度，方向键前后跳转 5 秒");
                self.c.fill(rect(x, y + 44., w, 4.), 2., 0x515156);
                self.c.fill(rect(x, y + 44., w * fraction, 4.), 2., ACCENT);
                let r = if self.hover == Some(Seek(i)) || self.pressed == Some(Seek(i)) {
                    6.
                } else {
                    4.5
                };
                self.c.fill(
                    rect(x + w * fraction - r, y + 46. - r, r * 2., r * 2.),
                    r,
                    ACCENT,
                );
            } else if let Some(detail) = detail {
                self.c
                    .text(rect(x, y + 34., w, 22.), &detail, Font::Detail, SUB);
            }
            self.button(
                Copy(i),
                rect(right - 142., y + 15., 88., 36.),
                if row.pending {
                    "重试复制"
                } else {
                    "复制文件"
                },
                if row.pending {
                    "重试后只复制文件，不自动发送"
                } else {
                    "复制后按 Ctrl + V 粘贴文件"
                },
                row.pending,
            );
            self.tool(
                More(i),
                rect(right - 46., y + 16., 34., 34.),
                "\u{e712}",
                "在文件夹中显示或另存一份",
            );
        }
    }

    pub fn draw_motion(&mut self, target: Control) {
        if target == Startup {
            self.startup();
            return;
        }
        if matches!(target, Codex(_)) {
            self.codex();
            return;
        }
        let f = self.form;
        let c = self.c;
        c.fill(
            rect(13., TOP + 48. * f.value(Nav(f.page)), 154., 42.),
            10.,
            0x402a27,
        );
        for (index, (id, glyph)) in [
            (Page::Record, "\u{e720}"),
            (Page::Delivery, "\u{e724}"),
            (Page::History, "\u{e81c}"),
        ]
        .iter()
        .enumerate()
        {
            let r = rect(13., TOP + 48. * index as f32, 154., 42.);
            self.item(Nav(*id), r, "");
            let active = f.page == *id;
            if !active && self.hover == Some(Nav(*id)) {
                c.fill(r, 10., BG);
            }
            if self.focus == Some(Nav(*id)) {
                c.fill(rect(19., r.y + 13., 2., 16.), 1., ACCENT);
            }
            let color = if active { 0xff9a82 } else { 0xb6b6ba };
            c.text(rect(25., r.y, 19., r.h), glyph, Font::Icon, color);
            c.text(
                rect(56., r.y, 109., r.h),
                id.title(),
                if active { Font::Selected } else { Font::Body },
                color,
            );
        }
    }

    pub fn draw(mut self) -> Vec<Hit> {
        let f = self.form;
        let w = self.layout.width;
        let h = self.layout.height;
        let c = self.c;
        c.fill(rect(0., 0., 180., h), 0., SIDEBAR);
        c.fill(rect(179., 0., 1., h), 0., 0x28282a);
        c.text(rect(62., 0., 116., 78.), "VoiceDrop", Font::Brand, INK);
        self.draw_motion(Nav(f.page));
        c.text(
            rect(22., h - FOOT, 90., FOOT),
            "开机自启",
            Font::Small,
            0xd5d4d8,
        );
        self.startup();
        c.text(
            rect(LEFT, 0., w - LEFT - 100., TOP),
            f.page.title(),
            Font::Heading,
            INK,
        );
        self.tool(Minimize, rect(w - 81., 12., 35., 35.), "\u{e921}", "最小化");
        self.tool(
            Close,
            rect(w - 46., 12., 35., 35.),
            "\u{e8bb}",
            "关闭设置，保留托盘运行",
        );
        c.clip(self.layout.page);
        match f.page {
            Page::Record => self.record(),
            Page::Delivery => self.delivery(),
            Page::History => self.history(),
        }
        c.unclip();
        if self.layout.limit > 0. {
            let r = self.layout.thumb();
            self.item(Scroll, r.inset(-4.), "");
            c.fill(
                r,
                3.,
                if self.hover == Some(Scroll) {
                    SUB
                } else {
                    0x515156
                },
            );
        }
        c.fill(rect(LEFT, h - FOOT, self.layout.page.w, 1.), 0., EDGE);
        if f.page == Page::History {
            self.button(
                OpenFolder,
                rect(LEFT, h - 57., 102., 38.),
                "打开文件夹",
                "打开录音文件夹",
                false,
            );
        }
        self.button(
            Cancel,
            rect(w - 207., h - 57., 70., 38.),
            "取消",
            "不保存，关闭设置",
            false,
        );
        self.button(
            Save,
            rect(w - 127., h - 57., 99., 38.),
            "保存设置",
            "",
            false,
        );
        let status_x = if f.page == Page::History { 322. } else { LEFT };
        let (text, color) = if !f.message.is_empty() {
            (f.message.as_str(), if f.warning { WARN } else { ACCENT })
        } else {
            (
                self.hits
                    .iter()
                    .find(|hit| Some(hit.control) == self.hover)
                    .map_or("", |h| &h.hint),
                SUB,
            )
        };
        let text = if text.is_empty() && f.page == Page::History && f.unavailable {
            "部分文件已改动或无法读取，记录已保留。"
        } else {
            text
        };
        c.text(
            rect(status_x, h - 68., w - 219. - status_x, 60.),
            text,
            Font::Status,
            color,
        );
        self.hits
    }
}
