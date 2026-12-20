mod canvas;
mod native;
#[cfg(test)]
mod tests;
mod view;

use std::{
    cell::{Cell, RefCell},
    path::PathBuf,
    ptr::{null, null_mut},
    time::Instant,
};

use anyhow::Result;
use windows_sys::Win32::{
    Foundation::*,
    Graphics::Gdi::*,
    UI::{Input::KeyboardAndMouse::*, WindowsAndMessaging::*},
};

use crate::{
    audio::Device,
    frame::{FRAME, FrameClock},
    input::Shortcut,
    storage::Settings,
};
use canvas::{Canvas, Rect};
use view::{Control, DAYS, Hit, Layout, Page, View, day_label};

pub struct HistoryRow {
    pub id: String,
    pub label: String,
    pub path: PathBuf,
    pub pending: bool,
}

pub enum Action {
    Save(Settings, bool),
    Binding(bool),
    Editing(bool),
    Refresh,
    Copy(String),
    OpenFolder,
}

struct Motion {
    target: Control,
    from: f32,
    start: Instant,
}

#[derive(Default)]
struct Form {
    settings: Settings,
    startup: bool,
    history: Vec<HistoryRow>,
    devices: Vec<Device>,
    loading: bool,
    page: Page,
    scroll: f32,
    binding: bool,
    motion: Option<Motion>,
    message: String,
    warning: bool,
}

impl Form {
    fn value(&self, control: Control) -> f32 {
        let end = match control {
            Control::Startup => self.startup as u8 as f32,
            Control::AutoSend => self.settings.auto_send as u8 as f32,
            _ => self.page as u8 as f32,
        };
        if let Some(m) = &self.motion
            && (m.target == control
                || matches!((m.target, control), (Control::Nav(_), Control::Nav(_))))
        {
            let t = (m.start.elapsed().as_secs_f32() / 0.16).min(1.);
            return end + (m.from - end) * (1. - t).powi(3);
        }
        end
    }

    fn default_device(&self) -> String {
        self.devices.iter().find(|d| d.is_default).map_or_else(
            || "跟随系统默认".to_string(),
            |d| format!("系统默认 · {}", d.name),
        )
    }

    fn device_label(&self) -> String {
        if self.loading {
            return "正在读取输入设备…".to_string();
        }
        match &self.settings.device_id {
            None => self.default_device(),
            Some(id) => self
                .devices
                .iter()
                .find(|d| &d.id == id)
                .map_or_else(|| "原输入设备未连接".to_string(), |d| d.name.clone()),
        }
    }
}

// 窗口过程只通过共享引用访问。SetFocus、ShowWindow 和系统对话框会同步重入窗口过程。
struct Ui {
    hwnd: HWND,
    frames: FrameClock,
    editors: [HWND; 2],
    font: Cell<HFONT>,
    icon: Cell<HICON>,
    scale: Cell<f32>,
    callback: Box<dyn Fn(Action)>,
    canvas: RefCell<Option<Canvas>>,
    form: RefCell<Form>,
    hits: RefCell<Vec<Hit>>,
    hover: Cell<Option<Control>>,
    pressed: Cell<Option<Control>>,
    focus: Cell<Option<Control>>,
    drag: Cell<f32>,
}

pub struct SettingsWindow {
    ui: Box<Ui>,
}

impl SettingsWindow {
    pub fn new(callback: impl Fn(Action) + 'static) -> Result<Self> {
        native::create(Box::new(callback))
    }

    pub fn is_visible(&self) -> bool {
        unsafe { IsWindowVisible(self.ui.hwnd) != 0 }
    }

    pub fn show(&mut self, settings: &Settings, startup: bool, history: Vec<HistoryRow>) {
        if !self.is_visible() {
            self.ui.populate(settings, startup, history);
            (self.ui.callback)(Action::Refresh);
        }
        unsafe {
            ShowWindow(
                self.ui.hwnd,
                if IsIconic(self.ui.hwnd) != 0 {
                    SW_RESTORE
                } else {
                    SW_SHOW
                },
            );
            SetForegroundWindow(self.ui.hwnd);
        }
    }

    pub fn hide(&mut self) {
        self.ui.hide();
    }

    pub fn notice(&mut self, text: &str) {
        self.ui.notice(text, true);
    }

    pub fn set_history(&mut self, rows: Vec<HistoryRow>) {
        self.ui.form.borrow_mut().history = rows;
        self.ui.update();
    }

    pub fn set_devices(&mut self, devices: Vec<Device>) {
        let empty = devices.is_empty();
        {
            let mut f = self.ui.form.borrow_mut();
            f.devices = devices;
            f.loading = false;
        }
        if empty {
            self.notice("未检测到可用的输入设备，请连接麦克风后刷新。");
        } else {
            self.ui.invalidate();
        }
    }

    pub fn bound(&mut self, key: Option<Shortcut>) {
        if !self.ui.form.borrow().binding {
            return;
        }
        self.ui.bind(false);
        if let Some(key) = key {
            self.ui.form.borrow_mut().settings.hotkey = key;
            self.ui.notice(
                &format!("识别到 {}，保存后生效。", key.display_name()),
                false,
            );
        }
    }
}

impl Drop for SettingsWindow {
    fn drop(&mut self) {
        self.ui.frames.stop();
        unsafe {
            DestroyWindow(self.ui.hwnd);
            if !self.ui.font.get().is_null() {
                DeleteObject(self.ui.font.get());
            }
        }
    }
}

const BIND_TIMER: usize = 1;

impl Ui {
    fn populate(&self, settings: &Settings, startup: bool, history: Vec<HistoryRow>) {
        *self.form.borrow_mut() = Form {
            settings: settings.clone(),
            startup,
            history,
            loading: true,
            ..Form::default()
        };
        self.focus.set(None);
        self.hover.set(None);
        self.pressed.set(None);
        native::set_text(self.editors[0], &settings.allowed_apps.join(", "));
        native::set_text(self.editors[1], &settings.folder.to_string_lossy());
        self.update();
    }

    fn notice(&self, text: &str, warning: bool) {
        {
            let mut f = self.form.borrow_mut();
            f.message = text.into();
            f.warning = warning;
        }
        self.invalidate();
    }

    fn hide(&self) {
        self.bind(false);
        (self.callback)(Action::Editing(false));
        self.finish_motion();
        unsafe {
            ShowWindow(self.hwnd, SW_HIDE);
        }
        self.canvas.borrow_mut().take();
    }

    fn finish_motion(&self) {
        self.frames.stop();
        self.form.borrow_mut().motion = None;
    }

    fn bind(&self, enabled: bool) {
        if self.form.borrow().binding == enabled {
            return;
        }
        self.form.borrow_mut().binding = enabled;
        unsafe {
            if enabled {
                self.notice("", false);
                if SetTimer(self.hwnd, BIND_TIMER, 6000, None) == 0 {
                    self.form.borrow_mut().binding = false;
                    self.notice("无法启动按键录入计时器。", true);
                    return;
                }
            } else {
                KillTimer(self.hwnd, BIND_TIMER);
            }
        }
        (self.callback)(Action::Binding(enabled));
        self.invalidate();
    }

    fn save(&self) {
        let f = self.form.borrow();
        if f.loading {
            drop(f);
            self.notice("正在读取输入设备，请稍候。", true);
            return;
        }
        if let Some(id) = &f.settings.device_id
            && !f.devices.iter().any(|device| &device.id == id)
        {
            drop(f);
            self.notice("所选设备未连接，请重新选择。", true);
            return;
        }
        let mut settings = f.settings.clone();
        let startup = f.startup;
        drop(f);
        settings.folder = native::text(self.editors[1]).trim().into();
        settings.allowed_apps = Settings::parse_apps(&native::text(self.editors[0]));
        (self.callback)(Action::Save(settings, startup));
    }

    fn popup(&self, control: Control) -> Result<()> {
        let anchor = self
            .hits
            .borrow()
            .iter()
            .find(|h| h.control == control)
            .map(|h| h.area);
        let Some(anchor) = anchor else {
            return Ok(());
        };
        let (items, selected) = {
            let f = self.form.borrow();
            if control == Control::Device {
                if f.loading {
                    return Ok(());
                }
                let items: Vec<_> = std::iter::once(f.default_device())
                    .chain(f.devices.iter().map(|d| d.name.clone()))
                    .collect();
                let selected = f.settings.device_id.as_ref().map_or(Some(0), |id| {
                    f.devices.iter().position(|d| &d.id == id).map(|i| i + 1)
                });
                (items, selected)
            } else {
                (
                    DAYS.map(day_label).to_vec(),
                    DAYS.iter().position(|n| *n == f.settings.keep_days),
                )
            }
        };
        (self.callback)(Action::Editing(true));
        let result = native::menu(self, anchor, &items, selected);
        (self.callback)(Action::Editing(false));
        if let Some(index) = result? {
            let mut f = self.form.borrow_mut();
            if control == Control::Device {
                f.settings.device_id = index
                    .checked_sub(1)
                    .and_then(|i| f.devices.get(i))
                    .map(|d| d.id.clone());
            } else if let Some(days) = DAYS.get(index) {
                f.settings.keep_days = *days;
            }
        }
        Ok(())
    }

    fn click(&self, control: Control) {
        use Control::*;
        let binding = self.form.borrow().binding;
        self.bind(false);
        self.notice("", false);
        let changed = match control {
            Nav(page) => page != self.form.borrow().page,
            Startup | AutoSend => true,
            _ => false,
        };
        if changed && native::animations_enabled() {
            let from = self.form.borrow().value(control);
            match self.frames.start(self.hwnd) {
                Ok(()) => {
                    self.form.borrow_mut().motion = Some(Motion {
                        target: control,
                        from,
                        start: Instant::now(),
                    })
                }
                Err(e) => self.notice(&format!("无法启动设置动画。{e}"), true),
            }
        }
        match control {
            Nav(page) => {
                let mut f = self.form.borrow_mut();
                f.page = page;
                f.scroll = 0.;
            }
            Minimize => unsafe {
                ShowWindow(self.hwnd, SW_MINIMIZE);
            },
            Close | Cancel => return self.hide(),
            Save => self.save(),
            Startup => {
                let mut f = self.form.borrow_mut();
                f.startup = !f.startup;
            }
            Bind => self.bind(!binding),
            Mode(m) => self.form.borrow_mut().settings.mode = m,
            Format(format) => self.form.borrow_mut().settings.format = format,
            AutoSend => {
                let mut f = self.form.borrow_mut();
                f.settings.auto_send = !f.settings.auto_send;
            }
            Restricted(yes) => self.form.borrow_mut().settings.restricted = yes,
            Refresh => {
                let mut f = self.form.borrow_mut();
                if !f.loading {
                    f.loading = true;
                    (self.callback)(Action::Refresh);
                }
            }
            Device | Days => {
                if let Err(err) = self.popup(control) {
                    self.notice(&err.to_string(), true);
                }
            }
            Browse => {
                let current = native::text(self.editors[1]);
                (self.callback)(Action::Editing(true));
                let result = native::choose_folder(self.hwnd, &current);
                (self.callback)(Action::Editing(false));
                match result {
                    Ok(Some(path)) => native::set_text(self.editors[1], &path),
                    Ok(None) => {}
                    Err(err) => self.notice(&format!("选择文件夹失败。{err}"), true),
                }
            }
            Edit(index) => unsafe {
                SetFocus(self.editors[index]);
            },
            OpenFolder => (self.callback)(Action::OpenFolder),
            Copy(index) => {
                if let Some(row) = self.form.borrow().history.get(index) {
                    (self.callback)(Action::Copy(row.id.clone()));
                }
            }
            Scroll => {}
        }
        self.update();
    }

    fn invalidate(&self) {
        unsafe {
            InvalidateRect(self.hwnd, null(), 0);
        }
    }

    fn layout(&self) -> Layout {
        let mut r = RECT::default();
        unsafe {
            GetClientRect(self.hwnd, &mut r);
        }
        let scale = self.scale.get();
        Layout::new(
            r.right as f32 / scale,
            r.bottom as f32 / scale,
            &self.form.borrow(),
        )
    }

    fn update(&self) {
        let layout = self.layout();
        self.form.borrow_mut().scroll = layout.offset;
        self.position_editors(layout);
        self.invalidate();
    }

    fn hit(&self, x: f32, y: f32) -> Option<Control> {
        self.hits
            .borrow()
            .iter()
            .find(|h| h.area.contains(x, y))
            .map(|h| h.control)
    }

    fn scroll(&self, offset: f32) {
        self.form.borrow_mut().scroll = offset;
        self.hover.set(None);
        self.update();
    }

    fn key(&self, vk: u16) {
        if self.form.borrow().binding {
            if vk == VK_ESCAPE {
                self.bind(false);
            }
            return;
        }
        let layout = self.layout();
        match vk {
            VK_ESCAPE => self.hide(),
            VK_TAB => {
                let order: Vec<_> = self
                    .hits
                    .borrow()
                    .iter()
                    .map(|h| h.control)
                    .filter(|id| !matches!(id, Control::Scroll | Control::Minimize))
                    .collect();
                if order.is_empty() {
                    return;
                }
                let back = unsafe { GetKeyState(VK_SHIFT as i32) } < 0;
                let next = match order.iter().position(|&c| self.focus.get() == Some(c)) {
                    Some(i) if back => (i + order.len() - 1) % order.len(),
                    Some(i) => (i + 1) % order.len(),
                    None if back => order.len() - 1,
                    None => 0,
                };
                let id = order[next];
                unsafe {
                    SetFocus(if let Control::Edit(index) = id {
                        self.editors[index]
                    } else {
                        self.hwnd
                    });
                }
                self.focus.set(Some(id));
                self.invalidate();
            }
            VK_SPACE | VK_RETURN => {
                if let Some(id) = self.focus.get() {
                    self.click(id);
                }
            }
            VK_UP | VK_DOWN | VK_PRIOR | VK_NEXT | VK_HOME | VK_END => {
                self.scroll(match vk {
                    VK_UP => layout.offset - 38.,
                    VK_DOWN => layout.offset + 38.,
                    VK_PRIOR => layout.offset - layout.page.h,
                    VK_NEXT => layout.offset + layout.page.h,
                    VK_HOME => 0.,
                    _ => layout.limit,
                });
            }
            _ => {}
        }
    }
}
