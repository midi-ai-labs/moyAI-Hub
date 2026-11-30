//! The Hub host's icon in the Windows notification area, so a person can see
//! that Hub is running, open its management page and end it. The icon belongs
//! to the hidden window that also receives Windows' end-of-session messages.
use std::path::PathBuf;

/// What the menu needs to open this Hub's management page.
#[derive(Clone)]
pub(super) struct Context {
    pub executable: PathBuf,
    pub data_directory: PathBuf,
}

/// Choose the PNG or DIB image in an .ico file whose width best fits `size`:
/// the smallest one at least as wide, otherwise the widest.
fn icon_image(ico: &[u8], size: u32) -> Option<&[u8]> {
    let count = u16::from_le_bytes(ico.get(4..6)?.try_into().ok()?) as usize;
    let mut best: Option<(u32, &[u8])> = None;
    for index in 0..count {
        let entry = ico.get(6 + 16 * index..6 + 16 * (index + 1))?;
        let width = match entry[0] {
            0 => 256,
            width => width as u32,
        };
        let length = u32::from_le_bytes(entry[8..12].try_into().ok()?) as usize;
        let offset = u32::from_le_bytes(entry[12..16].try_into().ok()?) as usize;
        let image = ico.get(offset..offset.checked_add(length)?)?;
        let better = match best {
            None => true,
            Some((current, _)) if current >= size => width >= size && width < current,
            Some((current, _)) => width > current,
        };
        if better {
            best = Some((width, image));
        }
    }
    best.map(|(_, image)| image)
}

#[cfg(windows)]
pub(super) mod win {
    use super::*;
    use std::sync::Mutex;
    use windows_sys::Win32::Foundation::{HWND, LPARAM, LRESULT, POINT, WPARAM};
    use windows_sys::Win32::UI::Shell::{
        NIF_ICON, NIF_MESSAGE, NIF_SHOWTIP, NIF_TIP, NIM_ADD, NIM_DELETE, NIM_SETVERSION,
        NIN_SELECT, NOTIFYICON_VERSION_4, NOTIFYICONDATAW, Shell_NotifyIconW,
    };
    use windows_sys::Win32::UI::WindowsAndMessaging::{
        AppendMenuW, CreateIconFromResourceEx, CreatePopupMenu, DestroyMenu, GetCursorPos,
        GetSystemMetrics, HICON, IDYES, LR_DEFAULTCOLOR, MB_DEFBUTTON2, MB_ICONQUESTION,
        MB_SETFOREGROUND, MB_YESNO, MF_SEPARATOR, MF_STRING, MessageBoxW, PostMessageW,
        RegisterWindowMessageW, SM_CXSMICON, SetForegroundWindow, TPM_NONOTIFY, TPM_RETURNCMD,
        TPM_RIGHTBUTTON, TrackPopupMenu, WM_APP, WM_CONTEXTMENU, WM_NULL,
    };

    const ICON: &[u8] = include_bytes!("../../icons/icon.ico");
    /// NIN_SELECT | NINF_KEY: the icon chosen with the keyboard.
    const NIN_KEYSELECT: u32 = NIN_SELECT | 0x1;
    pub(in super::super) const CALLBACK: u32 = WM_APP + 1;
    const OPEN: usize = 1;
    const EXIT: usize = 2;

    struct Installed {
        window: usize,
        context: Context,
    }
    static INSTALLED: Mutex<Option<Installed>> = Mutex::new(None);
    static TASKBAR_CREATED: Mutex<u32> = Mutex::new(0);

    fn wide(text: &str) -> Vec<u16> {
        text.encode_utf16().chain(Some(0)).collect()
    }

    fn data(window: HWND) -> NOTIFYICONDATAW {
        let mut data: NOTIFYICONDATAW = unsafe { std::mem::zeroed() };
        data.cbSize = std::mem::size_of::<NOTIFYICONDATAW>() as u32;
        data.hWnd = window;
        data.uID = 1;
        data
    }

    fn icon() -> HICON {
        let size = unsafe { GetSystemMetrics(SM_CXSMICON) }.max(16);
        let Some(image) = icon_image(ICON, size as u32) else {
            return std::ptr::null_mut();
        };
        unsafe {
            CreateIconFromResourceEx(
                image.as_ptr(),
                image.len() as u32,
                1,
                0x0003_0000,
                size,
                size,
                LR_DEFAULTCOLOR,
            )
        }
    }

    fn add(window: HWND) -> bool {
        let mut data = data(window);
        data.uFlags = NIF_ICON | NIF_MESSAGE | NIF_TIP | NIF_SHOWTIP;
        data.uCallbackMessage = CALLBACK;
        data.hIcon = icon();
        let tip = wide("moyAI Hub（実行中）");
        data.szTip[..tip.len()].copy_from_slice(&tip);
        if unsafe { Shell_NotifyIconW(NIM_ADD, &data) } == 0 {
            return false;
        }
        data.Anonymous.uVersion = NOTIFYICON_VERSION_4;
        unsafe { Shell_NotifyIconW(NIM_SETVERSION, &data) };
        true
    }

    /// Show the icon for `window`. Called on the window's own thread.
    pub(in super::super) fn install(window: HWND, context: Context) -> Result<(), String> {
        // Explorer sends this after it restarts; the icon must then be added again.
        *TASKBAR_CREATED.lock().unwrap_or_else(|p| p.into_inner()) =
            unsafe { RegisterWindowMessageW(wide("TaskbarCreated").as_ptr()) };
        *INSTALLED.lock().unwrap_or_else(|p| p.into_inner()) = Some(Installed {
            window: window as usize,
            context,
        });
        if add(window) {
            Ok(())
        } else {
            Err("通知領域にアイコンを表示できません。".into())
        }
    }

    /// Remove the icon when the host has finished its exit.
    pub(in super::super) fn remove() {
        if let Some(installed) = INSTALLED.lock().unwrap_or_else(|p| p.into_inner()).take() {
            let data = data(installed.window as HWND);
            unsafe { Shell_NotifyIconW(NIM_DELETE, &data) };
        }
    }

    fn context() -> Option<Context> {
        INSTALLED
            .lock()
            .unwrap_or_else(|p| p.into_inner())
            .as_ref()
            .map(|installed| installed.context.clone())
    }

    /// Open the management page the same way as the Start menu shortcut: the
    /// launch command finds this running Hub and opens the browser.
    fn open_management(context: Context) {
        std::thread::spawn(move || {
            use std::os::windows::process::CommandExt;
            let output = std::process::Command::new(&context.executable)
                .arg("--launch")
                .arg("--data-dir")
                .arg(&context.data_directory)
                .stdin(std::process::Stdio::null())
                .creation_flags(0x0800_0000) // CREATE_NO_WINDOW
                .output();
            let failure = match output {
                Ok(output) if output.status.success() => return,
                Ok(output) => String::from_utf8_lossy(&output.stderr).trim().to_owned(),
                Err(error) => error.to_string(),
            };
            let text = wide(&format!("管理画面を開けませんでした。\n\n{failure}"));
            unsafe {
                MessageBoxW(
                    std::ptr::null_mut(),
                    text.as_ptr(),
                    wide("moyAI Hub").as_ptr(),
                    0x0001_0010,
                )
            };
        });
    }

    fn confirm_exit(window: HWND) -> bool {
        let text = wide(
            "moyAI Hubを終了しますか？\n\n終了すると、このHubにつながっているPCは、Hubを再び起動するまで共有の仕事を受け渡しできません。実行中の仕事は、Hubの通常の終了処理で扱います。",
        );
        unsafe {
            MessageBoxW(
                window,
                text.as_ptr(),
                wide("moyAI Hub").as_ptr(),
                MB_YESNO | MB_ICONQUESTION | MB_DEFBUTTON2 | MB_SETFOREGROUND,
            ) == IDYES
        }
    }

    fn menu(window: HWND) -> usize {
        unsafe {
            let menu = CreatePopupMenu();
            if menu.is_null() {
                return 0;
            }
            AppendMenuW(menu, MF_STRING, OPEN, wide("管理画面を開く").as_ptr());
            AppendMenuW(menu, MF_SEPARATOR, 0, std::ptr::null());
            AppendMenuW(menu, MF_STRING, EXIT, wide("Hubを終了").as_ptr());
            let mut point = POINT { x: 0, y: 0 };
            GetCursorPos(&mut point);
            // Without these two calls the menu does not close when the person clicks elsewhere.
            SetForegroundWindow(window);
            let chosen = TrackPopupMenu(
                menu,
                TPM_RETURNCMD | TPM_NONOTIFY | TPM_RIGHTBUTTON,
                point.x,
                point.y,
                0,
                window,
                std::ptr::null(),
            );
            PostMessageW(window, WM_NULL, 0, 0);
            DestroyMenu(menu);
            chosen as usize
        }
    }

    /// Handle the icon's messages. Returns true when the person chose to end Hub.
    pub(in super::super) fn handle(
        window: HWND,
        message: u32,
        _wparam: WPARAM,
        lparam: LPARAM,
    ) -> Option<(LRESULT, bool)> {
        let taskbar_created = *TASKBAR_CREATED.lock().unwrap_or_else(|p| p.into_inner());
        if message == taskbar_created && taskbar_created != 0 {
            if context().is_some() {
                add(window);
            }
            return Some((0, false));
        }
        if message != CALLBACK {
            return None;
        }
        let context = context()?;
        // NOTIFYICON_VERSION_4: the event is in the low word of lParam.
        let exit = match (lparam as u32) & 0xffff {
            NIN_SELECT | NIN_KEYSELECT => {
                open_management(context);
                false
            }
            WM_CONTEXTMENU => match menu(window) {
                OPEN => {
                    open_management(context);
                    false
                }
                EXIT => confirm_exit(window),
                _ => false,
            },
            _ => false,
        };
        Some((0, exit))
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn ico(widths: &[u8]) -> Vec<u8> {
        let mut file = vec![0, 0, 1, 0, widths.len() as u8, 0];
        let mut offset = 6 + 16 * widths.len();
        for width in widths {
            let mut entry = vec![*width, *width, 0, 0, 1, 0, 32, 0];
            entry.extend((1u32).to_le_bytes());
            entry.extend((offset as u32).to_le_bytes());
            file.extend(entry);
            offset += 1;
        }
        file.extend(widths);
        file
    }

    #[test]
    fn icon_picks_the_smallest_image_that_fills_the_size() {
        let file = ico(&[32, 16, 24, 48, 0]);
        assert_eq!(icon_image(&file, 16), Some(&[16u8][..]));
        assert_eq!(icon_image(&file, 20), Some(&[24u8][..]));
        assert_eq!(icon_image(&file, 40), Some(&[48u8][..]));
        // 0 means 256; nothing is larger than 300, so the widest is used.
        assert_eq!(icon_image(&file, 300), Some(&[0u8][..]));
        assert_eq!(icon_image(&file[..20], 16), None);
    }

    #[test]
    fn bundled_icon_has_a_small_png_image() {
        let image = icon_image(include_bytes!("../../icons/icon.ico"), 16).unwrap();
        assert!(image.starts_with(b"\x89PNG"));
    }
}
