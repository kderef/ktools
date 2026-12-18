//! Module for window handling (resizing, title bar etc.)

use iced::{
    Background, Border, Color, Element, Length, Task, Theme,
    border::Radius,
    mouse::Interaction,
    widget::{
        self, Button, Container, Text, button, container, mouse_area, row, space, stack, text,
    },
};

#[cfg(windows)]
use crate::debug;
use crate::{base::*, tool::Tool};
pub use iced::window::Direction;

use crate::base::{BACKGROUND_TRANSPARENT, BOLD_DEFAULT};

/// The space taken up by the top decorations (buttons, title bar text)
pub const DECORATIONS_HEIGHT: f32 = 40.0;

/// Radius of the window corners, when rounded corners are supported
pub const CORNER_RADIUS: f32 = 8.0;

/// Radius for elements touching a window corner. On linux the corners are not clipped by the
/// compositor (like DWM does on windows), so they need to be rounded themselves.
pub const fn corner_radius_inner() -> f32 {
    if cfg!(target_os = "linux") { CORNER_RADIUS } else { 0.0 }
}

/// Minimum thickness of the invisible areas at the window edges used for resizing
const MIN_RESIZE_MARGIN: f32 = 5.0;

/// Will return `Some(icon)` ONLY in release builds, else `None`
pub fn icon() -> Option<iced::window::Icon> {
    #[cfg(not(debug_assertions))]
    return Some({
        static RAW_DATA: &[u8] = include_bytes!("../icon_raw_rgba");

        let width = env!("ICON_RGBA_WIDTH").parse().unwrap();
        let height = env!("ICON_RGBA_HEIGHT").parse().unwrap();

        iced::window::icon::from_rgba(RAW_DATA.to_vec(), width, height).unwrap()
    });

    #[cfg(debug_assertions)]
    None
}

#[derive(Debug, Clone)]
pub enum Message {
    Opened {
        id: iced::window::Id,
        size: iced::Size,
    },
    GotRawID(u64),
    Close,
    Minimize,
    Drag,
    ResizeDrag(iced::window::Direction),
    CursorMoved(iced::Point),
}

impl Into<crate::Message> for Message {
    fn into(self) -> crate::Message {
        crate::Message::Window(self)
    }
}

/// Wrapper around window specifics, handles window decorations and such.
pub struct WindowHandler {
    /// Option because we have to wait for iced to provide the window id.
    window_id: Option<iced::window::Id>,
    window_size: iced::Size,
    pub window_border_radius: f32,
    cursor_position: iced::Point,
}

impl WindowHandler {
    pub fn new() -> Self {
        Self {
            window_id: None,
            window_size: iced::Size::default(),
            window_border_radius: 0.,
            cursor_position: iced::Point::default(),
        }
    }
    pub fn handle(&mut self, message: Message) -> Task<crate::Message> {
        match message {
            Message::Opened { id, size } => {
                self.window_id = Some(id);
                self.window_size = size;

                self.unlock_foreground();

                return iced::window::raw_id::<crate::Message>(id)
                    .map(Message::GotRawID)
                    .map(crate::Message::Window)
                    // focus
                    .chain(iced::window::gain_focus(id));
            }
            Message::GotRawID(raw_id) => {
                let use_rounded = self.set_rounded_corners(raw_id);

                self.window_border_radius = if use_rounded { CORNER_RADIUS } else { 0.0 };
            }
            Message::Close => {
                if let Some(id) = self.window_id {
                    return iced::window::close(id);
                }
            }
            Message::Minimize => {
                if let Some(id) = self.window_id {
                    return iced::window::minimize(id, true);
                }
            }
            Message::Drag => {
                if let Some(id) = self.window_id {
                    return iced::window::drag(id);
                }
            }
            Message::ResizeDrag(direction) => {
                if let Some(id) = self.window_id {
                    return iced::window::drag_resize(id, direction);
                }
            }
            Message::CursorMoved(position) => {
                self.cursor_position = position;
            }
        }
        Task::none()
    }

    /// Tries to set the window's corners to be rounded.
    /// returns: `true` on success, `false` on failure.
    pub fn set_rounded_corners(&self, _window_id: u64) -> bool {
        #[cfg(windows)]
        unsafe {
            use std::ffi::c_void;

            use windows::Win32::Foundation::HWND;
            use windows::Win32::Graphics::Dwm::*;
            use windows::Win32::UI::Controls::MARGINS;

            let hwnd = HWND(_window_id as *mut _);
            let preference = DWMWCP_ROUND;

            let succeeded = DwmSetWindowAttribute(
                hwnd,
                DWMWA_WINDOW_CORNER_PREFERENCE,
                &preference as *const _ as *const c_void,
                size_of::<DWM_WINDOW_CORNER_PREFERENCE>() as u32,
            )
            .is_ok();

            let margins = MARGINS {
                cxLeftWidth: 1,
                cxRightWidth: 1,
                cyTopHeight: 0, // hides title bar
                cyBottomHeight: 1,
            };
            let _ = DwmExtendFrameIntoClientArea(hwnd, &margins);
            return succeeded;
        }

        // The window is transparent (see main.rs), `container()` draws the rounded background.
        #[cfg(target_os = "linux")]
        return true;

        #[cfg(not(any(windows, target_os = "linux")))]
        return false;
    }
    /// Creates the margins around the windows where the user can drag to resize
    /// returns 3 elements:
    /// - column for North and South
    /// - Row for West and East
    /// - Column for the corners (Northeast, Southwest, ...)
    pub fn resize_areas(&self) -> [Element<'_, crate::Message>; 3] {
        let resize_area = |dir, int| {
            let f = Length::Fill;
            // without rounded corners (e.g. on linux) the radius is 0, which would make
            // the areas impossible to grab, so always keep a minimum size.
            let m = Length::from((self.window_border_radius / 1.5).max(MIN_RESIZE_MARGIN));

            let (w, h) = match dir {
                Direction::North | Direction::South => (f, m),
                Direction::West | Direction::East => (m, f),
                _ => (m, m),
            };

            mouse_area(container(space()).width(w).height(h))
                .on_press(Message::ResizeDrag(dir).into())
                .interaction(int)
        };
        let n = resize_area(Direction::North, Interaction::ResizingVertically);
        let s = resize_area(Direction::South, Interaction::ResizingVertically);
        let w = resize_area(Direction::West, Interaction::ResizingHorizontally);
        let e = resize_area(Direction::East, Interaction::ResizingHorizontally);

        let nw = resize_area(Direction::NorthWest, Interaction::ResizingDiagonallyDown);
        let ne = resize_area(Direction::NorthEast, Interaction::ResizingDiagonallyUp);
        let sw = resize_area(Direction::SouthWest, Interaction::ResizingDiagonallyUp);
        let se = resize_area(Direction::SouthEast, Interaction::ResizingDiagonallyDown);

        [
            widget::column![n, space().height(Length::Fill), s].into(),
            widget::row![w, space().width(Length::Fill), e].into(),
            // corners on top of everything
            widget::column![
                widget::row![nw, space().width(Length::Fill), ne],
                space().height(Length::Fill),
                widget::row![sw, space().width(Length::Fill), se],
            ]
            .into(),
        ]
    }

    /// The window area, 'contains' the whole app's view.
    pub fn container<'a, M: 'a>(&'a self, content: impl Into<Element<'a, M>>) -> Container<'a, M> {
        container(content)
            .width(Length::Fill)
            .height(Length::Fill)
            .style(|theme: &Theme| container::Style {
                text_color: None,
                // on windows the background is drawn by iced itself, on linux the window is
                // transparent so we draw it here to get rounded corners.
                background: cfg!(target_os = "linux").then(|| {
                    Background::Color(theme.extended_palette().background.base.color)
                }),
                border: Border {
                    color: Color::TRANSPARENT,
                    width: 0.0,
                    radius: Radius::new(self.window_border_radius),
                },
                ..Default::default()
            })
    }

    /// Wrap the `inside` in mouse resizing areas
    pub fn wrap<'a>(
        &'a self,
        inside: impl Into<Element<'a, crate::Message>>,
    ) -> Element<'a, crate::Message> {
        stack![mouse_area(inside).on_press(crate::Message::Window(Message::Drag)),]
            .width(Length::Fill)
            .height(Length::Fill)
            .extend(self.resize_areas())
            .into()
    }

    /// The text at the top of the window containing the 'title'.
    /// Normally the Window Manager draws this, but we use custom decorations.
    pub fn titlebar_text<'a>(&self, selected: usize, tools: &'a [Box<dyn Tool>]) -> Text<'a> {
        let title_text = tools[selected].name_titlebar();

        let title = text(title_text).size(30).font(BOLD_DEFAULT).center();

        title
    }

    /// The window decorations, such as a close (X) button and a minimize (-) button
    pub fn decorations(&self) -> Element<'_, crate::Message> {
        let decorations = stack![
            // title.width(Length::Fill).center(),
            row![
                space().width(Length::Fill),
                decoration_button(icon_font::dash().size(25), Message::Minimize),
                decoration_button(icon_font::close().size(25), Message::Close)
            ]
        ];

        let bar = container(decorations)
            .height(DECORATIONS_HEIGHT)
            .style(|theme: &Theme| container::Style {
                text_color: None,
                background: Some(Background::Color(
                    theme.extended_palette().background.base.color,
                )),
                border: Border {
                    radius: Radius::default().top_right(corner_radius_inner()),
                    ..Default::default()
                },
                ..Default::default()
            });

        // enable user to move the window
        mouse_area(bar).on_press(Message::Drag.into()).into()
    }

    /// allow the newly spawned process to grab window focus
    pub fn allow_set_foreground_window(&mut self, _pid: u32) {
        #[cfg(windows)]
        {
            use windows::Win32::UI::WindowsAndMessaging::AllowSetForegroundWindow;

            unsafe {
                if let Err(e) = AllowSetForegroundWindow(_pid) {
                    debug!("[AllowSetForegroundWindow] error: {e}");
                }
            }
        }
    }

    /// Sends a harmless synthetic Alt keydown+keyup, which resets Windows'
    /// foreground-lock and makes the following SetForegroundWindow call
    /// (triggered by iced's gain_focus) succeed unconditionally.
    pub fn unlock_foreground(&mut self) {
        #[cfg(windows)]
        {
            use windows::Win32::UI::Input::KeyboardAndMouse::{
                INPUT, INPUT_0, INPUT_KEYBOARD, KEYBDINPUT, KEYEVENTF_KEYUP, SendInput, VK_MENU,
            };

            let down = INPUT {
                r#type: INPUT_KEYBOARD,
                Anonymous: INPUT_0 {
                    ki: KEYBDINPUT {
                        wVk: VK_MENU,
                        wScan: 0,
                        dwFlags: Default::default(),
                        time: 0,
                        dwExtraInfo: 0,
                    },
                },
            };

            let up = INPUT {
                r#type: INPUT_KEYBOARD,
                Anonymous: INPUT_0 {
                    ki: KEYBDINPUT {
                        wVk: VK_MENU,
                        wScan: 0,
                        dwFlags: KEYEVENTF_KEYUP,
                        time: 0,
                        dwExtraInfo: 0,
                    },
                },
            };

            unsafe {
                SendInput(&mut [down], std::mem::size_of::<INPUT>() as i32);
                SendInput(&mut [up], std::mem::size_of::<INPUT>() as i32);
            }
        }
    }
}

/// For example the 'X' button at the top of windows normally.
pub fn decoration_button<'a, M: Into<crate::Message>, E: Into<Element<'a, crate::Message>>>(
    inside: E,
    message: M,
) -> Button<'a, crate::Message> {
    use button::Status;

    let message = message.into();

    button(inside)
        .on_press(message)
        .style(|theme: &Theme, status| {
            let pal = theme.extended_palette();
            button::Style {
                background: Some(BACKGROUND_TRANSPARENT),
                text_color: match status {
                    Status::Active => pal.background.weakest.text,
                    Status::Hovered => pal.background.strongest.text,
                    Status::Pressed | _ => pal.background.base.text,
                },
                border: Border {
                    width: 0.0,
                    color: Color::TRANSPARENT,
                    radius: Radius::new(0),
                },
                ..Default::default()
            }
        })
}
