use std::{io, mem::size_of, path::Path, ptr::addr_of};
use windows::{
    Win32::{
        Foundation::HWND as WinHwnd,
        Graphics::Gdi::HDC as WinHdc,
        System::Com::{CLSCTX_INPROC_SERVER, CoCreateInstance, CoTaskMemFree},
        UI::Shell::{
            Common::COMDLG_FILTERSPEC, FOS_ALLOWMULTISELECT, FOS_DONTADDTORECENT,
            FOS_FILEMUSTEXIST, FOS_FORCEFILESYSTEM, FOS_OVERWRITEPROMPT, FOS_PICKFOLDERS,
            FOS_STRICTFILETYPES, FileOpenDialog, FileSaveDialog, IFileDialog, IFileOpenDialog,
            IFileSaveDialog, IShellItem, SHCreateItemFromParsingName, SIGDN_FILESYSPATH,
        },
    },
    core::{HRESULT, HSTRING, PCWSTR},
};
use windows_sys::{
    Win32::{
        Graphics::Dwm::*,
        System::LibraryLoader::GetModuleHandleW,
        UI::{
            Controls::{EM_SETSEL, WM_MOUSELEAVE},
            HiDpi::*,
            Shell::{
                DefSubclassProc, DragAcceptFiles, DragFinish, DragQueryFileW, HDROP,
                SetWindowSubclass,
            },
        },
    },
    core::w,
};

use super::theme::to_colorref;
use super::*;

const CLASS: *const u16 = w!("VoiceDrop.Settings");
const ICON_RESOURCE: *const u16 = std::ptr::without_provenance(1);

fn wide(s: &str) -> Vec<u16> {
    s.encode_utf16().chain([0]).collect()
}

pub(super) fn set_text(hwnd: HWND, s: &str) {
    unsafe {
        SetWindowTextW(hwnd, wide(s).as_ptr());
    }
}

pub(super) fn text(hwnd: HWND) -> String {
    unsafe {
        let mut buf = vec![0; GetWindowTextLengthW(hwnd) as usize + 1];
        let n = GetWindowTextW(hwnd, buf.as_mut_ptr(), buf.len() as i32);
        String::from_utf16_lossy(&buf[..n as usize])
    }
}

pub(super) fn animations_enabled() -> bool {
    let mut allowed = 0i32;
    unsafe {
        SystemParametersInfoW(
            SPI_GETCLIENTAREAANIMATION,
            0,
            (&mut allowed as *mut i32).cast(),
            0,
        );
    }
    allowed != 0
}

pub(super) fn choose_folder(owner: HWND, current: &str) -> Result<Option<String>> {
    unsafe {
        let dialog: IFileOpenDialog =
            CoCreateInstance(&FileOpenDialog, None, CLSCTX_INPROC_SERVER)?;
        dialog.SetOptions(dialog.GetOptions()? | FOS_PICKFOLDERS | FOS_FORCEFILESYSTEM)?;
        dialog.SetTitle(windows::core::w!("选择录音保存位置"))?;
        if Path::new(current).is_dir() {
            let folder: IShellItem = SHCreateItemFromParsingName(&HSTRING::from(current), None)?;
            dialog.SetFolder(&folder)?;
        }
        selected_path(owner, &dialog)
    }
}

pub(super) fn save_as(owner: HWND, source: &Path, export: bool) -> Result<Option<PathBuf>> {
    let ext = source.extension().unwrap_or_default().to_string_lossy();
    let stem = source.file_stem().unwrap_or_default().to_string_lossy();
    let label = wide(&format!("{} 音频", ext.to_uppercase()));
    let pattern = wide(&format!("*.{ext}"));
    unsafe {
        let dialog: IFileSaveDialog =
            CoCreateInstance(&FileSaveDialog, None, CLSCTX_INPROC_SERVER)?;
        dialog.SetOptions(
            (dialog.GetOptions()?
                | FOS_FORCEFILESYSTEM
                | FOS_STRICTFILETYPES
                | FOS_DONTADDTORECENT)
                & !FOS_OVERWRITEPROMPT,
        )?;
        dialog.SetTitle(if export {
            windows::core::w!("导出录音")
        } else {
            windows::core::w!("保存录音副本")
        })?;
        dialog.SetFileTypes(&[COMDLG_FILTERSPEC {
            pszName: PCWSTR(label.as_ptr()),
            pszSpec: PCWSTR(pattern.as_ptr()),
        }])?;
        dialog.SetDefaultExtension(&HSTRING::from(ext.as_ref()))?;
        let suffix = if export { "导出" } else { "副本" };
        dialog.SetFileName(&HSTRING::from(format!("{stem}-{suffix}.{ext}")))?;
        Ok(selected_path(owner, &dialog)?.map(PathBuf::from))
    }
}

unsafe fn shell_item_path(item: &IShellItem) -> Result<Option<PathBuf>> {
    unsafe {
        let name = item.GetDisplayName(SIGDN_FILESYSPATH)?;
        let path = name.to_string();
        CoTaskMemFree(Some(name.0.cast()));
        Ok(Some(PathBuf::from(path?)))
    }
}

pub(super) fn open_files(
    owner: HWND,
    title: &str,
    filter_label: &str,
    pattern: &str,
    multi: bool,
) -> Result<Vec<PathBuf>> {
    let title_w = HSTRING::from(title);
    let label_w = wide(filter_label);
    let pattern_w = wide(pattern);
    unsafe {
        let dialog: IFileOpenDialog =
            CoCreateInstance(&FileOpenDialog, None, CLSCTX_INPROC_SERVER)?;
        let mut options = dialog.GetOptions()? | FOS_FORCEFILESYSTEM | FOS_FILEMUSTEXIST;
        if multi {
            options |= FOS_ALLOWMULTISELECT;
        }
        dialog.SetOptions(options)?;
        dialog.SetTitle(&title_w)?;
        dialog.SetFileTypes(&[COMDLG_FILTERSPEC {
            pszName: PCWSTR(label_w.as_ptr()),
            pszSpec: PCWSTR(pattern_w.as_ptr()),
        }])?;
        if let Err(err) = dialog.Show(Some(WinHwnd(owner))) {
            if err.code() == HRESULT::from_win32(ERROR_CANCELLED) {
                return Ok(Vec::new());
            }
            return Err(err.into());
        }
        let mut out = Vec::new();
        if multi {
            let items = dialog.GetResults()?;
            let count = items.GetCount()?;
            for i in 0..count {
                let item = items.GetItemAt(i)?;
                if let Some(p) = shell_item_path(&item)? {
                    out.push(p);
                }
            }
        } else {
            let item = dialog.GetResult()?;
            if let Some(p) = shell_item_path(&item)? {
                out.push(p);
            }
        }
        Ok(out)
    }
}

pub(super) fn save_json(owner: HWND) -> Result<Option<PathBuf>> {
    let label = wide("VoiceDrop 配置文件 (*.json)");
    let pattern = wide("*.json");
    unsafe {
        let dialog: IFileSaveDialog =
            CoCreateInstance(&FileSaveDialog, None, CLSCTX_INPROC_SERVER)?;
        dialog.SetOptions(
            dialog.GetOptions()? | FOS_FORCEFILESYSTEM | FOS_STRICTFILETYPES | FOS_OVERWRITEPROMPT,
        )?;
        dialog.SetTitle(windows::core::w!("导出 VoiceDrop 配置"))?;
        dialog.SetFileTypes(&[COMDLG_FILTERSPEC {
            pszName: PCWSTR(label.as_ptr()),
            pszSpec: PCWSTR(pattern.as_ptr()),
        }])?;
        dialog.SetDefaultExtension(&HSTRING::from("json"))?;
        dialog.SetFileName(&HSTRING::from("VoiceDrop配置.json"))?;
        Ok(selected_path(owner, &dialog)?.map(PathBuf::from))
    }
}

fn selected_path(owner: HWND, dialog: &IFileDialog) -> Result<Option<String>> {
    unsafe {
        if let Err(err) = dialog.Show(Some(WinHwnd(owner))) {
            if err.code() == HRESULT::from_win32(ERROR_CANCELLED) {
                return Ok(None);
            }
            return Err(err.into());
        }
        let name = dialog.GetResult()?.GetDisplayName(SIGDN_FILESYSPATH)?;
        let path = name.to_string();
        CoTaskMemFree(Some(name.0.cast()));
        Ok(Some(path?))
    }
}

pub(super) fn menu(
    ui: &Ui,
    anchor: Rect,
    items: &[String],
    selected: Option<usize>,
) -> Result<Option<usize>> {
    unsafe {
        let menu = CreatePopupMenu();
        if menu.is_null() {
            return Err(io::Error::last_os_error().into());
        }
        for (i, label) in items.iter().enumerate() {
            let flags = if selected == Some(i) {
                MF_CHECKED
            } else {
                MF_STRING
            };
            if AppendMenuW(menu, flags, i + 1, wide(&label.replace('&', "&&")).as_ptr()) == 0 {
                let err = io::Error::last_os_error();
                DestroyMenu(menu);
                return Err(err.into());
            }
        }
        let mut p = POINT {
            x: ui.px(anchor.x),
            y: ui.px(anchor.y + anchor.h + 2.),
        };
        ClientToScreen(ui.hwnd, &mut p);
        let id = TrackPopupMenu(
            menu,
            TPM_RETURNCMD | TPM_NONOTIFY,
            p.x,
            p.y,
            0,
            ui.hwnd,
            null(),
        );
        DestroyMenu(menu);
        Ok((id as usize).checked_sub(1))
    }
}

pub(super) fn create(callback: Box<dyn Fn(Action)>) -> Result<SettingsWindow> {
    unsafe {
        let instance = GetModuleHandleW(null());
        let class = WNDCLASSW {
            style: CS_HREDRAW | CS_VREDRAW,
            hInstance: instance,
            lpszClassName: CLASS,
            lpfnWndProc: Some(wnd_proc),
            hCursor: LoadCursorW(null_mut(), IDC_ARROW),
            hIcon: LoadIconW(instance, ICON_RESOURCE),
            ..Default::default()
        };
        if RegisterClassW(&class) == 0 && GetLastError() != ERROR_CLASS_ALREADY_EXISTS {
            return Err(io::Error::last_os_error().into());
        }
        let scale = GetDpiForSystem() as f32 / 96.;
        let mut work = RECT::default();
        if SystemParametersInfoW(SPI_GETWORKAREA, 0, (&mut work as *mut RECT).cast(), 0) == 0 {
            return Err(io::Error::last_os_error().into());
        }
        let width = ((864. * scale).round() as i32).min(work.right - work.left - 16);
        let height = ((624. * scale).round() as i32).min(work.bottom - work.top - 16);
        let hwnd = CreateWindowExW(
            0,
            CLASS,
            w!("VoiceDrop"),
            WS_THICKFRAME | WS_SYSMENU | WS_MINIMIZEBOX | WS_CLIPCHILDREN,
            (work.left + work.right - width) / 2,
            (work.top + work.bottom - height) / 2,
            width,
            height,
            null_mut(),
            null_mut(),
            instance,
            null(),
        );
        if hwnd.is_null() {
            return Err(io::Error::last_os_error().into());
        }
        DragAcceptFiles(hwnd, 1);
        let mut editors = [null_mut(); EDITORS];
        for (index, edit) in editors.iter_mut().enumerate() {
            *edit = CreateWindowExW(
                0,
                w!("EDIT"),
                null(),
                WS_CHILD | WS_TABSTOP | ES_AUTOHSCROLL as u32,
                0,
                0,
                1,
                1,
                hwnd,
                (100 + index) as HMENU,
                instance,
                null(),
            );
            if edit.is_null() || SetWindowSubclass(*edit, Some(edit_proc), 1, hwnd as usize) == 0 {
                let err = io::Error::last_os_error();
                DestroyWindow(hwnd);
                return Err(err.into());
            }
            SendMessageW(
                *edit,
                windows_sys::Win32::UI::Controls::EM_SETLIMITTEXT,
                4096,
                0,
            );
            ShowWindow(*edit, SW_HIDE);
        }
        let ui = Box::new(Ui {
            hwnd,
            frames: FrameClock::default(),
            editors,
            callback,
            font: Cell::new(null_mut()),
            icon: Cell::new(class.hIcon),
            scale: Cell::new(scale),
            canvas: RefCell::new(None),
            form: RefCell::new(Form::default()),
            hits: RefCell::new(Vec::new()),
            hover: Cell::new(None),
            focus: Cell::new(None),
            pressed: Cell::new(None),
            drag: Cell::new(0.),
            file_press: Cell::new((0., 0.)),
            bound_fields: RefCell::new([None; EDITORS]),
            suppress_change: Cell::new(false),
            active_field: Cell::new(None),
            slider_undo_active: Cell::new(false),
            palette_prev_hwnd: Cell::new(null_mut()),
            palette_prev_focus: Cell::new(None),
            dwm_dark: Cell::new(true),
        });
        SetWindowLongPtrW(hwnd, GWLP_USERDATA, addr_of!(*ui) as isize);
        let attribute = DWMWA_WINDOW_CORNER_PREFERENCE;
        let value = DWMWCP_ROUND;
        DwmSetWindowAttribute(
            hwnd,
            attribute as u32,
            addr_of!(value).cast(),
            size_of::<i32>() as u32,
        );
        ui.dpi(GetDpiForWindow(hwnd));
        ui.apply_theme_to_window();
        SetWindowPos(
            hwnd,
            null_mut(),
            0,
            0,
            0,
            0,
            SWP_NOSIZE | SWP_NOMOVE | SWP_NOZORDER | SWP_FRAMECHANGED | SWP_NOACTIVATE,
        );
        Ok(SettingsWindow { ui })
    }
}

impl Ui {
    pub(super) fn px(&self, v: f32) -> i32 {
        (v * self.scale.get()).round() as i32
    }

    pub(super) fn apply_theme_to_window(&self) {
        let (dark, _, _) = {
            let f = self.form.borrow();
            let pal = ThemePalette::resolve(f.settings.theme, f.settings.accent);
            (pal.dark, pal.accent, pal.input_bg)
        };
        if self.dwm_dark.get() != dark || self.font.get().is_null() {
            unsafe {
                let value = if dark { 1i32 } else { 0i32 };
                DwmSetWindowAttribute(
                    self.hwnd,
                    DWMWA_USE_IMMERSIVE_DARK_MODE as u32,
                    addr_of!(value).cast(),
                    size_of::<i32>() as u32,
                );
            }
            self.dwm_dark.set(dark);
        }
    }

    pub(super) fn dpi(&self, dpi: u32) {
        self.scale.set(dpi as f32 / 96.);
        unsafe {
            let size = self.px(32.);
            let icon = LoadImageW(
                GetModuleHandleW(null()),
                ICON_RESOURCE,
                IMAGE_ICON,
                size,
                size,
                LR_SHARED,
            );
            if !icon.is_null() {
                self.icon.set(icon);
            }
            let font = CreateFontW(
                -self.px(13.),
                0,
                0,
                0,
                400,
                0,
                0,
                0,
                DEFAULT_CHARSET as u32,
                0,
                0,
                CLEARTYPE_QUALITY as u32,
                0,
                w!("Segoe UI"),
            );
            if !font.is_null() {
                for edit in self.editors {
                    SendMessageW(edit, WM_SETFONT, font as usize, 1);
                }
                let old = self.font.replace(font);
                if !old.is_null() {
                    DeleteObject(old);
                }
            }
        }
    }

    pub(super) fn position_editors(&self, layout: Layout) {
        let palette_open = self.is_palette_open();
        let meta_open = self.form.borrow().meta_modal.is_some();
        let onboarding_open = self.form.borrow().onboarding.is_some();
        let context = editor_context(&self.form.borrow());
        let mut fields = layout.editor_fields;
        for (i, slot) in fields.iter_mut().enumerate().take(6) {
            *slot = fixed_field(i);
        }
        fields[PALETTE_EDIT] = Some(FieldId::PaletteQuery);

        for i in 0..EDITORS {
            let edit = self.editors[i];
            let field = if palette_open {
                (i == PALETTE_EDIT).then_some(FieldId::PaletteQuery)
            } else if meta_open {
                match fields[i] {
                    Some(f @ (FieldId::RowTags | FieldId::RowNote)) => Some(f),
                    _ => None,
                }
            } else if onboarding_open {
                None
            } else {
                fields[i].or_else(|| {
                    // 池槽位若本页未用到则隐藏；固定槽位按原逻辑处理。
                    if i < 6 { fixed_field(i) } else { None }
                })
            };
            unsafe {
                if let Some(field) = field {
                    let previous = self.bound_fields.borrow()[i];
                    if previous != Some(field) {
                        self.bound_fields.borrow_mut()[i] = Some(field);
                        let value = {
                            let f = self.form.borrow();
                            crate::settings::actions_v2::field_default_text(&f, field)
                        };
                        self.set_native_text_guarded(edit, &value);
                        let cue = wide(field_cue(field));
                        SendMessageW(
                            edit,
                            windows_sys::Win32::UI::Controls::EM_SETCUEBANNER,
                            1,
                            cue.as_ptr() as isize,
                        );
                        SendMessageW(
                            edit,
                            windows_sys::Win32::UI::Controls::EM_SETLIMITTEXT,
                            field_limit(field) as usize,
                            0,
                        );
                    } else if !matches!(field, FieldId::Apps | FieldId::Folder | FieldId::Search)
                        && GetFocus() != edit
                    {
                        let value = {
                            let f = self.form.borrow();
                            crate::settings::actions_v2::field_default_text(&f, field)
                        };
                        if native::text(edit) != value {
                            self.set_native_text_guarded(edit, &value);
                        }
                    }
                    let bounds = if palette_open && i == PALETTE_EDIT {
                        Some(view::palette_input_rect(layout.width, layout.height))
                    } else {
                        layout.editors[i]
                    };
                    if field == FieldId::Search
                        && self.form.borrow().list.query.is_empty()
                        && self.focus.get() != Some(Control::Edit(SEARCH))
                        && GetFocus() != edit
                    {
                        ShowWindow(edit, SW_HIDE);
                        continue;
                    }
                    if let Some(r) = bounds {
                        let x = self.px(r.x + 10.);
                        let y = self.px(r.y + 10.);
                        let w = self.px(r.w - 20.).max(20);
                        let h = self.px(18.);
                        let clip_top = view::TOP;
                        let top = (self.px(clip_top) - y).max(0);
                        let bottom = (self.px(layout.page.y + layout.page.h) - y).min(h);
                        if top < bottom {
                            let clip = CreateRectRgn(0, top, w, bottom);
                            if SetWindowRgn(edit, clip, 0) == 0 {
                                DeleteObject(clip);
                            }
                            SetWindowPos(
                                edit,
                                null_mut(),
                                x,
                                y,
                                w,
                                h,
                                SWP_NOACTIVATE | SWP_NOZORDER | SWP_SHOWWINDOW,
                            );
                            continue;
                        }
                    }
                }
                ShowWindow(edit, SW_HIDE);
            }
        }
        let _ = context;
    }

    pub(super) fn motion_bounds(&self, layout: Layout) -> Option<(Control, RECT, u32)> {
        let target = self.form.borrow().motion.as_ref()?.target;
        self.bounds(layout, target)
    }

    fn bounds(&self, layout: Layout, target: Control) -> Option<(Control, RECT, u32)> {
        let (r, color) = layout.motion_area(target)?;
        Some((
            target,
            RECT {
                left: self.px(r.x),
                top: self.px(r.y),
                right: self.px(r.x + r.w),
                bottom: self.px(r.y + r.h),
            },
            color,
        ))
    }

    pub(super) fn invalidate_progress(&self) {
        if self.form.borrow().studio.is_some() {
            self.invalidate_part(Control::Wave);
            return;
        }
        let Some(index) = self.form.borrow().preview_index() else {
            return;
        };
        let layout = self.layout();
        if !layout.visible(index) {
            return;
        }
        if let Some((_, bounds, _)) = self.bounds(layout, Control::Seek(index)) {
            unsafe { InvalidateRect(self.hwnd, &bounds, 0) };
        } else {
            self.invalidate();
        }
    }

    pub(super) fn invalidate_meter(&self) {
        self.invalidate_part(Control::MeterArea);
    }

    fn invalidate_part(&self, control: Control) {
        if let Some((_, bounds, _)) = self.bounds(self.layout(), control) {
            unsafe { InvalidateRect(self.hwnd, &bounds, 0) };
        } else {
            self.invalidate();
        }
    }

    pub(super) fn paint(
        &self,
        dc: HDC,
        width: i32,
        height: i32,
        damage: RECT,
    ) -> windows::core::Result<()> {
        if width <= 0 || height <= 0 {
            return Ok(());
        }
        let scale = self.scale.get();
        let mut resources = self.canvas.borrow_mut();
        let f = self.form.borrow();
        let pal = ThemePalette::resolve(f.settings.theme, f.settings.accent);
        if resources.is_none() {
            *resources = Some(Canvas::new()?);
        }
        if let Some(c) = resources.as_mut() {
            c.set_backdrop(pal.dark, pal.accent)?;
        }
        let c = resources.as_ref().unwrap();
        let mut view = View {
            c,
            form: &f,
            layout: Layout::new(width as f32 / scale, height as f32 / scale, &f),
            hover: self.hover.get(),
            pressed: self.pressed.get(),
            focus: self.focus.get(),
            hits: Vec::new(),
            in_page: false,
            pal,
        };
        let region = self.motion_bounds(view.layout).or_else(|| {
            if f.palette.is_some()
                || f.onboarding.is_some()
                || f.queue.active > 0
                || f.queue.failed > 0
            {
                return None;
            }
            if f.page == Page::Record {
                return self.bounds(view.layout, Control::MeterArea);
            }
            if f.studio.is_some() {
                return self.bounds(view.layout, Control::Wave);
            }
            if f.page != Page::History {
                return None;
            }
            self.bounds(view.layout, Control::Seek(f.preview_index()?))
        });
        if let Some((control, bounds, color)) = region
            && bounds.left == damage.left
            && bounds.top == damage.top
            && bounds.right == damage.right
            && bounds.bottom == damage.bottom
        {
            c.begin(
                WinHdc(dc),
                windows::Win32::Foundation::RECT {
                    left: bounds.left,
                    top: bounds.top,
                    right: bounds.right,
                    bottom: bounds.bottom,
                },
                scale,
                color,
            )?;
            let result = view.draw_motion(control);
            c.end()?;
            return result;
        }
        c.begin(
            WinHdc(dc),
            windows::Win32::Foundation::RECT {
                right: width,
                bottom: height,
                ..Default::default()
            },
            scale,
            pal.root_bg,
        )?;
        let hits = view.draw();
        c.end()?;
        *self.hits.borrow_mut() = hits?;
        unsafe {
            DrawIconEx(
                dc,
                self.px(22.),
                self.px(23.),
                self.icon.get(),
                self.px(32.),
                self.px(32.),
                0,
                null_mut(),
                DI_NORMAL,
            );
        }
        Ok(())
    }

    fn non_client(&self, lp: LPARAM) -> isize {
        let mut p = POINT {
            x: lp as i16 as i32,
            y: (lp >> 16) as i16 as i32,
        };
        unsafe {
            ScreenToClient(self.hwnd, &mut p);
        }
        let x = p.x as f32 / self.scale.get();
        let y = p.y as f32 / self.scale.get();
        let lay = self.layout();
        let code = match (x < 5., x >= lay.width - 5., y < 5., y >= lay.height - 5.) {
            (true, _, true, _) => HTTOPLEFT,
            (false, true, true, _) => HTTOPRIGHT,
            (true, _, _, true) => HTBOTTOMLEFT,
            (false, true, _, true) => HTBOTTOMRIGHT,
            (true, _, _, _) => HTLEFT,
            (_, true, _, _) => HTRIGHT,
            (_, _, true, _) => HTTOP,
            (_, _, _, true) => HTBOTTOM,
            _ if y < 48. && self.hit(x, y).is_none() && !self.modal_blocks_base() => HTCAPTION,
            _ => HTCLIENT,
        };
        code as isize
    }

    fn mouse(&self, msg: u32, lp: LPARAM) {
        let x = lp as i16 as f32 / self.scale.get();
        let y = (lp >> 16) as i16 as f32 / self.scale.get();
        let hit = self.hit(x, y);
        let ctrl = unsafe { GetKeyState(VK_CONTROL as i32) } < 0;
        let shift = unsafe { GetKeyState(VK_SHIFT as i32) } < 0;
        unsafe {
            if self.is_palette_open() {
                match msg {
                    WM_MOUSEMOVE => {
                        if self.hover.replace(hit) != hit {
                            self.invalidate();
                        }
                    }
                    WM_LBUTTONDOWN => {
                        self.pressed.set(hit);
                    }
                    WM_LBUTTONUP => {
                        let pressed = self.pressed.take();
                        if let Some(Control::PaletteItem(i)) = hit {
                            if pressed == hit {
                                self.click(Control::PaletteItem(i));
                            }
                        } else if !view::palette_panel_rect(
                            self.layout().width,
                            self.layout().height,
                        )
                        .contains(x, y)
                        {
                            self.close_palette();
                        }
                    }
                    _ => {}
                }
                return;
            }
            match msg {
                WM_MOUSEMOVE => {
                    if let Some(Control::Slider(id)) = self.pressed.get() {
                        self.set_slider_from_x(id, x);
                        return;
                    }
                    if let Some(Control::Details(slot)) = self.pressed.get() {
                        if ctrl || shift {
                            return;
                        }
                        let (sx, sy) = self.file_press.get();
                        let dpi = GetDpiForWindow(self.hwnd);
                        if self.px((x - sx).abs()) >= GetSystemMetricsForDpi(SM_CXDRAG, dpi)
                            || self.px((y - sy).abs()) >= GetSystemMetricsForDpi(SM_CYDRAG, dpi)
                        {
                            let file = self
                                .form
                                .borrow()
                                .row(slot)
                                .map(|r| (r.id.clone(), r.original));
                            self.pressed.set(None);
                            ReleaseCapture();
                            match file {
                                Some((_, true)) => {
                                    self.notice("请先恢复原始 WAV 或另存一份，再拖出文件。", true)
                                }
                                Some((id, false)) => (self.callback)(Action::Drag(id)),
                                None => {}
                            }
                            return;
                        }
                    }
                    if let Some(target @ (Control::Handle(_) | Control::Wave | Control::Pan)) =
                        self.pressed.get()
                    {
                        self.drag_wave(target, x, false);
                        return;
                    }
                    if let Some(Control::Seek(index)) = self.pressed.get() {
                        self.seek(index, x, false);
                        return;
                    }
                    if self.pressed.get() == Some(Control::Scroll) {
                        let lay = self.layout();
                        let range = (lay.page.h - lay.thumb().h).max(1.);
                        self.scroll((y - self.drag.get() - lay.page.y) * lay.limit / range);
                        return;
                    }
                    if self.hover.replace(hit) != hit {
                        self.invalidate();
                        TrackMouseEvent(&mut TRACKMOUSEEVENT {
                            cbSize: size_of::<TRACKMOUSEEVENT>() as u32,
                            dwFlags: TME_LEAVE,
                            hwndTrack: self.hwnd,
                            dwHoverTime: 0,
                        });
                    }
                    SetCursor(LoadCursorW(
                        null_mut(),
                        match hit {
                            Some(Control::Handle(_) | Control::Pan) => IDC_SIZEWE,
                            Some(Control::Wave) => IDC_CROSS,
                            Some(Control::Edit(_) | Control::Field(_)) => IDC_IBEAM,
                            Some(_) => IDC_HAND,
                            _ => IDC_ARROW,
                        },
                    ));
                }
                WM_LBUTTONDOWN => {
                    SetFocus(self.hwnd);
                    self.focus.set(None);
                    if !matches!(hit, Some(Control::Bind | Control::BindHotkey(_))) {
                        self.bind(false);
                    }
                    if let Some(Control::Slider(id)) = hit {
                        self.slider_undo_active.set(false);
                        self.focus.set(hit);
                        self.pressed.set(hit);
                        SetCapture(self.hwnd);
                        self.set_slider_from_x(id, x);
                        self.invalidate();
                        return;
                    }
                    if hit == Some(Control::Scroll) {
                        self.drag.set(y - self.layout().thumb().y);
                    } else if matches!(hit, Some(Control::Details(_))) {
                        self.file_press.set((x, y));
                    } else if let Some(Control::Seek(index)) = hit {
                        self.seek(index, x, false);
                    } else if let Some(
                        target @ (Control::Handle(_) | Control::Wave | Control::Pan),
                    ) = hit
                    {
                        if let Control::Handle(boundary) = target {
                            self.begin_handle(boundary, x);
                            self.focus.set(hit);
                            (self.callback)(Action::Stop);
                        } else if target == Control::Wave && shift {
                            self.begin_selection(x);
                            (self.callback)(Action::Stop);
                        }
                        self.drag_wave(target, x, false);
                    }
                    if hit.is_some() {
                        self.pressed.set(hit);
                        SetCapture(self.hwnd);
                    }
                    self.invalidate();
                }
                WM_LBUTTONUP => {
                    let pressed = self.pressed.take();
                    if let Some(Control::Slider(_)) = pressed {
                        if GetCapture() == self.hwnd {
                            ReleaseCapture();
                        }
                        self.end_slider_drag();
                        self.invalidate();
                        return;
                    }
                    if let Some(Control::Seek(index)) = pressed {
                        self.seek(index, x, true);
                    } else if let Some(
                        target @ (Control::Handle(_) | Control::Wave | Control::Pan),
                    ) = pressed
                    {
                        self.drag_wave(target, x, true);
                    }
                    if pressed.is_some() && GetCapture() == self.hwnd {
                        ReleaseCapture();
                    }
                    if let Some(control) = hit
                        && pressed == hit
                        && !matches!(
                            control,
                            Control::Scroll
                                | Control::Seek(_)
                                | Control::Handle(_)
                                | Control::Wave
                                | Control::Pan
                        )
                    {
                        if let Control::Details(i) = control
                            && (ctrl || shift)
                        {
                            self.select_row(i, ctrl, shift);
                        } else {
                            self.click(control);
                        }
                    }
                    self.invalidate();
                }
                _ => {}
            }
        }
    }
}

unsafe extern "system" fn edit_proc(
    hwnd: HWND,
    msg: u32,
    wp: WPARAM,
    lp: LPARAM,
    _: usize,
    owner: usize,
) -> LRESULT {
    unsafe {
        let slot = (GetDlgCtrlID(hwnd) - 100).max(0) as usize;
        if msg == WM_KEYDOWN {
            let vk = wp as u16;
            let ctrl = GetKeyState(VK_CONTROL as i32) < 0;
            if vk == VK_K && ctrl {
                SendMessageW(owner as HWND, WM_KEYDOWN, wp, lp);
                return 0;
            }
            if slot == PALETTE_EDIT {
                match vk {
                    VK_UP | VK_DOWN | VK_PRIOR | VK_NEXT | VK_HOME | VK_END | VK_TAB
                    | VK_RETURN => {
                        SendMessageW(owner as HWND, WM_PALETTE_KEY, wp, 0);
                        return 0;
                    }
                    VK_ESCAPE => {
                        SendMessageW(owner as HWND, WM_PALETTE_ESC, 0, 0);
                        return 0;
                    }
                    _ => {}
                }
            }
            if matches!(vk, VK_ESCAPE | VK_TAB | VK_RETURN) {
                SendMessageW(owner as HWND, msg, wp, lp);
                return 0;
            }
            if GetDlgCtrlID(hwnd) == 100 + SEARCH as i32
                && (matches!(vk, VK_UP | VK_DOWN) || (vk == VK_F && ctrl))
            {
                SendMessageW(owner as HWND, msg, wp, lp);
                return 0;
            }
            if vk == VK_A && ctrl {
                SendMessageW(hwnd, EM_SETSEL, 0, -1);
                return 0;
            }
        }
        if msg == WM_CHAR && matches!(wp, 1 | 6 | 9 | 13 | 27) {
            return 0;
        }
        DefSubclassProc(hwnd, msg, wp, lp)
    }
}

const WM_PALETTE_KEY: u32 = WM_APP + 101;
const WM_PALETTE_ESC: u32 = WM_APP + 102;

unsafe extern "system" fn wnd_proc(hwnd: HWND, msg: u32, wp: WPARAM, lp: LPARAM) -> LRESULT {
    unsafe {
        if msg == WM_NCCALCSIZE {
            return 0;
        }
        let ptr = GetWindowLongPtrW(hwnd, GWLP_USERDATA) as *const Ui;
        if ptr.is_null() {
            return DefWindowProcW(hwnd, msg, wp, lp);
        }
        let ui = &*ptr;
        match msg {
            WM_NCDESTROY => {
                SetWindowLongPtrW(hwnd, GWLP_USERDATA, 0);
                return DefWindowProcW(hwnd, msg, wp, lp);
            }
            WM_GETMINMAXINFO => {
                let info = &mut *(lp as *mut MINMAXINFO);
                info.ptMinTrackSize = POINT {
                    x: ui.px(662.),
                    y: ui.px(422.),
                };
            }
            WM_DPICHANGED => {
                ui.dpi(wp as u16 as u32);
                let next = &*(lp as *const RECT);
                SetWindowPos(
                    hwnd,
                    null_mut(),
                    next.left,
                    next.top,
                    next.right - next.left,
                    next.bottom - next.top,
                    SWP_NOZORDER | SWP_NOACTIVATE,
                );
                ui.update();
            }
            WM_SIZE if wp as u32 == SIZE_MINIMIZED => {
                ui.finish_motion();
                ui.end_test();
                (ui.callback)(Action::Stop);
            }
            WM_SIZE => {
                ui.update();
                ui.request_visible();
            }
            WM_CLOSE => ui.hide(),
            WM_DEVICECHANGE
                if matches!(
                    wp as u32,
                    DBT_DEVICEARRIVAL | DBT_DEVICEREMOVECOMPLETE | DBT_DEVNODES_CHANGED
                ) =>
            {
                if IsWindowVisible(hwnd) != 0 && SetTimer(hwnd, DEVICE_TIMER, 650, None) == 0 {
                    (ui.callback)(Action::Refresh);
                }
                return 1;
            }
            WM_ACTIVATE if wp as u16 as u32 == WA_INACTIVE => {
                ui.bind(false);
                ui.end_test();
                (ui.callback)(Action::Editing(false));
                ui.hover.set(None);
                return DefWindowProcW(hwnd, msg, wp, lp);
            }
            WM_PALETTE_KEY => {
                ui.palette_key(wp as u16);
                return 0;
            }
            WM_PALETTE_ESC => {
                ui.close_palette();
                return 0;
            }
            WM_DROPFILES => {
                let drop = wp as HDROP;
                let count = DragQueryFileW(drop, 0xffff_ffff, null_mut(), 0);
                let mut paths = Vec::new();
                for i in 0..count {
                    let len = DragQueryFileW(drop, i, null_mut(), 0);
                    if len == 0 {
                        continue;
                    }
                    let mut buf = vec![0u16; (len + 1) as usize];
                    let copied = DragQueryFileW(drop, i, buf.as_mut_ptr(), len + 1);
                    if copied > 0 {
                        paths.push(PathBuf::from(String::from_utf16_lossy(
                            &buf[..copied as usize],
                        )));
                    }
                }
                DragFinish(drop);
                let (ok, bad) = crate::settings::actions_v2::filter_audio_paths(paths);
                if !bad.is_empty() {
                    ui.notice(
                        "仅支持 WAV / M4A / MP3 / OGG 音频，已忽略其它格式文件。",
                        true,
                    );
                }
                if !ok.is_empty() {
                    (ui.callback)(Action::ImportAudioFiles(ok));
                }
                return 0;
            }
            WM_SETTINGCHANGE | WM_THEMECHANGED => {
                ui.apply_theme_to_window();
                ui.update();
                ui.invalidate();
                return 0;
            }
            WM_COMMAND if ui.editors.contains(&(lp as HWND)) => {
                let code = (wp >> 16) as u32;
                let edit = lp as HWND;
                if let Some(slot) = ui.editors.iter().position(|&e| e == edit) {
                    if code == EN_CHANGE {
                        ui.handle_editor_change(slot);
                    }
                    if code == EN_SETFOCUS || code == EN_KILLFOCUS {
                        let focused = code == EN_SETFOCUS;
                        ui.handle_editor_focus(slot, focused);
                        if !focused
                            && edit == ui.editors[SEARCH]
                            && ui.form.borrow().list.query.is_empty()
                            && !ui.is_palette_open()
                        {
                            ShowWindow(edit, SW_HIDE);
                        }
                        (ui.callback)(Action::Editing(focused));
                        ui.invalidate();
                    }
                }
            }
            WM_CTLCOLOREDIT | WM_CTLCOLORSTATIC => {
                let pal = {
                    let f = ui.form.borrow();
                    ThemePalette::resolve(f.settings.theme, f.settings.accent)
                };
                let dc = wp as HDC;
                SetTextColor(dc, to_colorref(pal.ink));
                SetBkColor(dc, to_colorref(pal.input_bg));
                SetDCBrushColor(dc, to_colorref(pal.input_bg));
                return GetStockObject(DC_BRUSH) as isize;
            }
            WM_NCHITTEST => return ui.non_client(lp),
            WM_KEYDOWN | WM_SYSKEYDOWN => {
                let key = wp as u16;
                if key == VK_K && GetKeyState(VK_CONTROL as i32) < 0 {
                    if lp & (1 << 30) == 0 {
                        ui.toggle_palette();
                    }
                    return 0;
                }
                if lp & (1 << 30) == 0
                    || !matches!(
                        key,
                        VK_ESCAPE | VK_RETURN | VK_SPACE | VK_C | VK_S | VK_F2 | VK_I | VK_O
                    )
                {
                    ui.key(key);
                }
            }
            WM_LBUTTONDOWN | WM_LBUTTONUP | WM_MOUSEMOVE => ui.mouse(msg, lp),
            WM_CAPTURECHANGED => {
                ui.pressed.set(None);
                ui.end_slider_drag();
                let mut f = ui.form.borrow_mut();
                f.seeking = None;
                if let Some(s) = &mut f.studio {
                    s.end_drag();
                }
                drop(f);
                ui.invalidate();
            }
            WM_MOUSELEAVE => {
                ui.hover.set(None);
                ui.invalidate();
            }
            WM_MOUSEWHEEL => {
                let mut p = POINT {
                    x: lp as i16 as i32,
                    y: (lp >> 16) as i16 as i32,
                };
                ScreenToClient(hwnd, &mut p);
                let delta = (wp >> 16) as i16 as f32 / 120.;
                if ui.is_palette_open() {
                    ui.palette_key(if delta > 0. { VK_UP } else { VK_DOWN });
                    return 0;
                }
                if ui.form.borrow().onboarding.is_some() {
                    return 0;
                }
                let scale = ui.scale.get();
                if ui.pressed.get().is_none()
                    && !ui.wheel_wave(
                        p.x as f32 / scale,
                        p.y as f32 / scale,
                        delta,
                        true,
                        GetKeyState(VK_SHIFT as i32) < 0,
                    )
                {
                    ui.scroll(ui.layout().offset - delta * 74.);
                }
            }
            WM_TIMER if wp == BIND_TIMER && ui.form.borrow().binding => {
                ui.bind(false);
                ui.notice("未检测到按键，请试试菜单键或鼠标侧键。", true);
            }
            WM_TIMER if wp == DEVICE_TIMER => {
                KillTimer(hwnd, DEVICE_TIMER);
                if IsWindowVisible(hwnd) != 0 {
                    (ui.callback)(Action::Refresh);
                }
            }
            FRAME if ui.frames.take() => {
                if ui
                    .form
                    .borrow()
                    .motion
                    .as_ref()
                    .is_none_or(|m| m.start.elapsed().as_millis() >= 160)
                {
                    ui.finish_motion();
                }
                if let Some((_, bounds, _)) = ui.motion_bounds(ui.layout()) {
                    InvalidateRect(hwnd, &bounds, 0);
                } else {
                    ui.invalidate();
                }
            }
            WM_ERASEBKGND => return 1,
            WM_PAINT => {
                let mut ps = PAINTSTRUCT::default();
                let dc = BeginPaint(hwnd, &mut ps);
                let mut r = RECT::default();
                GetClientRect(hwnd, &mut r);
                if let Err(e) = ui.paint(dc, r.right, r.bottom, ps.rcPaint) {
                    ui.canvas.borrow_mut().take();
                    if e.code().0 == D2DERR_RECREATE_TARGET {
                        ui.invalidate();
                    } else {
                        FillRect(dc, &r, GetStockObject(BLACK_BRUSH));
                        SetTextColor(dc, 0xffffff);
                        SetBkMode(dc, TRANSPARENT as i32);
                        let msg = wide(&format!("设置界面绘制失败。{e}"));
                        DrawTextW(
                            dc,
                            msg.as_ptr().cast_mut(),
                            -1,
                            &mut r,
                            DT_CENTER | DT_VCENTER | DT_SINGLELINE,
                        );
                    }
                }
                EndPaint(hwnd, &ps);
            }
            _ => return DefWindowProcW(hwnd, msg, wp, lp),
        }
        0
    }
}
