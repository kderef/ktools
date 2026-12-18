pub fn messagebox_err(title: &str, message: &str) {
    #[cfg(windows)]
    unsafe {
        use windows::{
            Win32::UI::WindowsAndMessaging::{MB_ICONERROR, MB_OK, MessageBoxW},
            core::HSTRING,
        };

        let style = MB_ICONERROR | MB_OK;

        let title = HSTRING::from(title);
        let message = HSTRING::from(message);

        let _result = MessageBoxW(None, &message, &title, style);
    }

    #[cfg(not(windows))]
    {
        let shown = run_dialog(&["zenity", "--error", "--no-markup", "--title", title, "--text", message])
            .or_else(|| run_dialog(&["kdialog", "--title", title, "--error", message]));

        if shown.is_none() {
            eprintln!("ERROR: {title}: {message}");
        }
    }
}

pub fn messagebox_yesno(title: &str, message: &str) -> bool {
    #[cfg(windows)]
    unsafe {
        use windows::{
            Win32::UI::WindowsAndMessaging::{IDYES, MB_ICONINFORMATION, MB_YESNO, MessageBoxW},
            core::HSTRING,
        };

        let style = MB_ICONINFORMATION | MB_YESNO;

        let title = HSTRING::from(title);
        let message = HSTRING::from(message);

        let result = MessageBoxW(None, &message, &title, style);

        return result == IDYES;
    }

    #[cfg(not(windows))]
    {
        let answer = run_dialog(&["zenity", "--question", "--no-markup", "--title", title, "--text", message])
            .or_else(|| run_dialog(&["kdialog", "--title", title, "--yesno", message]));

        return match answer {
            Some(yes) => yes,
            None => {
                eprintln!("{title}: {message} (no dialog program found, assuming 'no')");
                false
            }
        };
    }
}

/// Shows a dialog using an external program (zenity on GTK desktops, kdialog on KDE).
/// returns: `None` if the program could not be started, otherwise whether the user accepted.
#[cfg(not(windows))]
fn run_dialog(cmd: &[&str]) -> Option<bool> {
    std::process::Command::new(cmd[0])
        .args(&cmd[1..])
        .status()
        .ok()
        .map(|status| status.success())
}
