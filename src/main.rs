mod cli;

fn main() {
    let action = match cli::parse(std::env::args_os().skip(1).collect()) {
        Ok(action) => action,
        Err(error) => {
            eprintln!("{error}\nUse --help for usage.");
            std::process::exit(2);
        }
    };
    if matches!(action, cli::Action::Help) {
        print!("{}", cli::HELP);
        return;
    }
    // From the Start menu, the installer's finish page or sign-in, Windows
    // gives this console program a console of its own. Hide it and show a
    // failure in a message box instead, because the console closes on exit.
    let own_console = matches!(action, cli::Action::Launch { .. }) && console::hide_if_own();
    let runtime = tokio::runtime::Runtime::new().expect("Hub runtime unavailable");
    if let Err(error) = runtime.block_on(cli::run(action)) {
        eprintln!("{error}");
        if own_console {
            console::show_error(&format!("moyAI Hubを開けませんでした。\n\n{error}"));
        }
        std::process::exit(1);
    }
}

#[cfg(windows)]
mod console {
    use std::ffi::c_void;
    #[link(name = "kernel32")]
    unsafe extern "system" {
        fn GetConsoleWindow() -> *mut c_void;
        fn GetConsoleProcessList(list: *mut u32, count: u32) -> u32;
    }
    #[link(name = "user32")]
    unsafe extern "system" {
        fn ShowWindow(window: *mut c_void, command: i32) -> i32;
        fn MessageBoxW(
            window: *mut c_void,
            text: *const u16,
            caption: *const u16,
            kind: u32,
        ) -> i32;
    }

    /// True when Windows opened a console window for this process alone, as
    /// when started from a shortcut. A console shared with cmd or PowerShell
    /// stays as it is, and a caller that started Hub without a console window
    /// (CREATE_NO_WINDOW) reads the output itself, so no message box blocks it.
    pub fn hide_if_own() -> bool {
        let mut processes = [0u32; 2];
        if unsafe { GetConsoleProcessList(processes.as_mut_ptr(), 2) } != 1 {
            return false;
        }
        let window = unsafe { GetConsoleWindow() };
        if window.is_null() {
            return false;
        }
        unsafe { ShowWindow(window, 0) }; // SW_HIDE
        true
    }

    pub fn show_error(message: &str) {
        let wide = |text: &str| text.encode_utf16().chain(Some(0)).collect::<Vec<u16>>();
        // MB_OK | MB_ICONERROR | MB_SETFOREGROUND
        unsafe {
            MessageBoxW(
                std::ptr::null_mut(),
                wide(message).as_ptr(),
                wide("moyAI Hub").as_ptr(),
                0x0001_0010,
            )
        };
    }
}

#[cfg(not(windows))]
mod console {
    pub fn hide_if_own() -> bool {
        false
    }
    pub fn show_error(_: &str) {}
}
