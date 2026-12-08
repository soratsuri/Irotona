#[cfg(any(windows, test))]
mod placement {
    use std::time::{Duration, Instant};

    pub type Point = (i32, i32);

    #[derive(Clone, Copy, Debug, PartialEq, Eq)]
    pub struct Rect {
        pub left: i32,
        pub top: i32,
        pub right: i32,
        pub bottom: i32,
    }

    impl Rect {
        fn contains(self, (x, y): Point) -> bool {
            (self.left..self.right).contains(&x) && (self.top..self.bottom).contains(&y)
        }

        fn approach_contains(self, anchor: Point, cursor: Point, margin: i32) -> bool {
            let near_x = anchor.0.clamp(self.left, self.right);
            let near_y = anchor.1.clamp(self.top, self.bottom);
            self.contains(cursor)
                || Rect {
                    left: anchor.0.min(near_x) - margin,
                    top: anchor.1.min(near_y) - margin,
                    right: anchor.0.max(near_x) + margin + 1,
                    bottom: anchor.1.max(near_y) + margin + 1,
                }
                .contains(cursor)
        }
    }

    pub fn scale_dpi(value: i32, from: u32, to: u32) -> i32 {
        (f64::from(value) * f64::from(to) / f64::from(from)).round() as i32
    }

    pub fn position(cursor: Point, size: Point, bounds: Rect, gap: i32, offset: &str) -> Point {
        fn axis(cursor: i32, size: i32, min: i32, max: i32, gap: i32, after: bool) -> i32 {
            let before_pos = cursor - size - gap;
            let after_pos = cursor + gap;
            let (first, second) = if after {
                (after_pos, before_pos)
            } else {
                (before_pos, after_pos)
            };
            for pos in [first, second] {
                if pos >= min && pos + size <= max {
                    return pos;
                }
            }
            // Prefer space on the roomier side when neither side fits in full.
            let roomier = if max - cursor >= cursor - min {
                after_pos
            } else {
                before_pos
            };
            roomier.clamp(min, min.max(max - size))
        }

        (
            axis(
                cursor.0,
                size.0,
                bounds.left,
                bounds.right,
                gap,
                !offset.ends_with("-left"),
            ),
            axis(
                cursor.1,
                size.1,
                bounds.top,
                bounds.bottom,
                gap,
                !offset.starts_with("top-"),
            ),
        )
    }

    pub const DWELL: Duration = Duration::from_millis(160);

    #[derive(Debug, PartialEq, Eq)]
    pub enum Motion {
        Track(Point),
        PassThrough,
        Interact,
    }

    pub struct Follow {
        anchor: Point,
        still_since: Instant,
        parked: bool,
        interactive: bool,
    }

    impl Follow {
        pub fn new(cursor: Point, now: Instant) -> Self {
            Self {
                anchor: cursor,
                still_since: now,
                parked: false,
                interactive: false,
            }
        }

        pub fn update(
            &mut self,
            cursor: Point,
            panel: Rect,
            now: Instant,
            dpi: u32,
            buttons: bool,
            editing: bool,
        ) -> Motion {
            if editing || (buttons && self.interactive) {
                return Motion::Interact;
            }
            if buttons {
                // A stroke begun on the canvas keeps its input even if it
                // crosses the panel. Re-anchor after the contact clears.
                *self = Self::new(cursor, now);
                return Motion::PassThrough;
            }
            let moved = cursor
                .0
                .abs_diff(self.anchor.0)
                .max(cursor.1.abs_diff(self.anchor.1));
            let jitter = (3 * dpi / 96).max(3);
            if self.parked && panel.approach_contains(self.anchor, cursor, (12 * dpi / 96) as i32) {
                self.interactive = panel.contains(cursor) && (moved >= jitter || self.interactive);
                return if self.interactive {
                    Motion::Interact
                } else {
                    Motion::PassThrough
                };
            }
            if self.parked || moved >= jitter {
                *self = Self::new(cursor, now);
            }
            if now.duration_since(self.still_since) >= DWELL {
                self.parked = true;
                return Motion::PassThrough;
            }
            Motion::Track(self.anchor)
        }
    }
}

#[cfg(windows)]
mod native {
    use super::placement::{position, scale_dpi, Follow, Motion, Point, Rect};
    use std::cell::{Cell, RefCell};
    use std::time::Instant;
    use tauri::WebviewWindow;
    use windows::Win32::Foundation::{COLORREF, HWND, POINT, RECT};
    use windows::Win32::Graphics::Gdi::{
        GetMonitorInfoW, MonitorFromPoint, HMONITOR, MONITORINFO, MONITOR_DEFAULTTONEAREST,
    };
    use windows::Win32::UI::HiDpi::{GetDpiForMonitor, GetDpiForWindow, MDT_EFFECTIVE_DPI};
    use windows::Win32::UI::Input::KeyboardAndMouse::{
        GetAsyncKeyState, VK_LBUTTON, VK_MBUTTON, VK_RBUTTON, VK_XBUTTON1, VK_XBUTTON2,
    };
    use windows::Win32::UI::WindowsAndMessaging::{
        GetCursorPos, GetForegroundWindow, GetWindowLongW, GetWindowRect, IsWindowVisible,
        KillTimer, SetLayeredWindowAttributes, SetTimer, SetWindowLongW, SetWindowPos, GWL_EXSTYLE,
        LWA_ALPHA, SWP_NOACTIVATE, SWP_NOSIZE, SWP_NOZORDER, WS_EX_LAYERED, WS_EX_NOACTIVATE,
        WS_EX_TRANSPARENT,
    };

    const TIMER_ID: usize = 0x4952;
    const INPUT_STYLES: i32 = (WS_EX_LAYERED.0 | WS_EX_NOACTIVATE.0 | WS_EX_TRANSPARENT.0) as i32;

    struct Session {
        window: WebviewWindow,
        foreground: HWND,
        offset: String,
        follow: Follow,
        original_input_styles: i32,
        last_layout: Option<(Point, Point, u32)>,
        monitor_dpi: Option<(HMONITOR, u32, u32, u32)>,
    }

    thread_local! {
        static SESSION: RefCell<Option<Session>> = const { RefCell::new(None) };
        static ACTIVE: Cell<bool> = const { Cell::new(false) };
        static EDITING: Cell<bool> = const { Cell::new(false) };
    }

    pub fn is_active() -> bool {
        ACTIVE.get()
    }

    pub fn set_editing(editing: bool) {
        EDITING.set(editing && is_active());
    }

    pub fn start(window: &WebviewWindow, offset: String, from_csp: bool) -> Result<(), String> {
        let hwnd = HWND(window.hwnd().map_err(|error| error.to_string())?.0);
        stop(window);
        let foreground = unsafe { GetForegroundWindow() };
        if from_csp && foreground != hwnd && !crate::input_hook::is_csp_foreground() {
            return crate::palette_drag::hide(window).map_err(|error| error.to_string());
        }
        let cursor = cursor().ok_or("Could not read the pointer position")?;
        let original_input_styles = unsafe { GetWindowLongW(hwnd, GWL_EXSTYLE) } & INPUT_STYLES;
        if !set_input_styles(hwnd, original_input_styles, Some(true)) {
            crate::palette_drag::hide(window).ok();
            return Err("Could not enable input pass-through".into());
        }
        if unsafe { SetTimer(hwnd, TIMER_ID, 16, Some(tick)) } == 0 {
            set_input_styles(hwnd, original_input_styles, None);
            crate::palette_drag::hide(window).ok();
            return Err("Could not start palette follow timer".into());
        }
        ACTIVE.set(true);
        SESSION.replace(Some(Session {
            window: window.clone(),
            foreground,
            offset,
            follow: Follow::new(cursor, Instant::now()),
            original_input_styles,
            last_layout: None,
            monitor_dpi: None,
        }));
        Ok(())
    }

    pub fn stop(window: &WebviewWindow) {
        if let (Some(session), Ok(hwnd)) = (SESSION.take(), window.hwnd()) {
            end(HWND(hwnd.0), &session);
        }
    }

    fn end(hwnd: HWND, session: &Session) {
        ACTIVE.set(false);
        EDITING.set(false);
        let _ = unsafe { KillTimer(hwnd, TIMER_ID) };
        set_input_styles(hwnd, session.original_input_styles, None);
    }

    fn cursor() -> Option<Point> {
        let mut point = POINT::default();
        unsafe { GetCursorPos(&mut point) }.ok()?;
        Some((point.x, point.y))
    }

    fn set_input_styles(hwnd: HWND, original: i32, passthrough: Option<bool>) -> bool {
        let previous = unsafe { GetWindowLongW(hwnd, GWL_EXSTYLE) };
        let input = match passthrough {
            Some(true) => INPUT_STYLES,
            Some(false) => INPUT_STYLES & !(WS_EX_TRANSPARENT.0 as i32),
            None => original,
        };
        let style = (previous & !INPUT_STYLES) | input;
        if previous == style {
            return true;
        }
        if unsafe { SetWindowLongW(hwnd, GWL_EXSTYLE, style) } == 0 {
            return false;
        }
        if passthrough.is_some() && previous & WS_EX_LAYERED.0 as i32 == 0 {
            if unsafe { SetLayeredWindowAttributes(hwnd, COLORREF(0), 255, LWA_ALPHA) }.is_err() {
                let _ = unsafe { SetWindowLongW(hwnd, GWL_EXSTYLE, previous) };
                return false;
            }
        }
        true
    }

    unsafe extern "system" fn tick(hwnd: HWND, _: u32, _: usize, _: u32) {
        let Some(mut session) = SESSION.take() else {
            return;
        };
        let foreground = unsafe { GetForegroundWindow() };
        let visible = unsafe { IsWindowVisible(hwnd) }.as_bool();
        if visible
            && (foreground == session.foreground || foreground == hwnd)
            && update(hwnd, &mut session)
        {
            SESSION.replace(Some(session));
            return;
        }
        if visible {
            let _ = crate::palette_drag::hide(&session.window);
        }
        end(hwnd, &session);
    }

    fn update(hwnd: HWND, session: &mut Session) -> bool {
        let Some(cursor) = cursor() else {
            return true;
        };
        let mut frame = RECT::default();
        if unsafe { GetWindowRect(hwnd, &mut frame) }.is_err() {
            return true;
        }
        let panel: Rect = frame.into();
        let dpi = unsafe { GetDpiForWindow(hwnd) };
        let dpi = if dpi == 0 { 96 } else { dpi };
        let buttons = [VK_LBUTTON, VK_RBUTTON, VK_MBUTTON, VK_XBUTTON1, VK_XBUTTON2]
            .into_iter()
            .any(|key| unsafe { GetAsyncKeyState(key.0 as i32) } < 0);
        let action = session.follow.update(
            cursor,
            panel,
            Instant::now(),
            dpi,
            buttons,
            EDITING.get() || crate::palette_drag::protects_focus(),
        );
        if !set_input_styles(
            hwnd,
            session.original_input_styles,
            Some(action != Motion::Interact),
        ) {
            return false;
        }
        if let Motion::Track(anchor) = action {
            let size = (panel.right - panel.left, panel.bottom - panel.top);
            let layout = (anchor, size, dpi);
            if session.last_layout != Some(layout) {
                session.last_layout = Some(layout);
                move_to_pointer(hwnd, anchor, panel, size, dpi, session);
            }
        } else {
            session.last_layout = None;
        }
        true
    }

    fn move_to_pointer(
        hwnd: HWND,
        pointer: Point,
        panel: Rect,
        size: Point,
        dpi: u32,
        session: &mut Session,
    ) {
        let monitor = unsafe {
            MonitorFromPoint(
                POINT {
                    x: pointer.0,
                    y: pointer.1,
                },
                MONITOR_DEFAULTTONEAREST,
            )
        };
        let mut info = MONITORINFO {
            cbSize: std::mem::size_of::<MONITORINFO>() as u32,
            ..Default::default()
        };
        if !unsafe { GetMonitorInfoW(monitor, &mut info) }.as_bool() {
            return;
        }
        // Match the OS monitor selected by the cursor. The current HWND DPI
        // supplies the source scale until WM_DPICHANGED applies the new one.
        let (dpi_x, dpi_y) = match session.monitor_dpi {
            Some((cached, source_dpi, x, y)) if cached == monitor && source_dpi == dpi => (x, y),
            _ => {
                let (mut x, mut y) = (dpi, dpi);
                if unsafe { GetDpiForMonitor(monitor, MDT_EFFECTIVE_DPI, &mut x, &mut y) }.is_err()
                {
                    (x, y) = (dpi, dpi);
                }
                session.monitor_dpi = Some((monitor, dpi, x, y));
                (x, y)
            }
        };
        let scaled_size = (scale_dpi(size.0, dpi, dpi_x), scale_dpi(size.1, dpi, dpi_y));
        let (x, y) = position(
            pointer,
            scaled_size,
            info.rcWork.into(),
            scale_dpi(30, 96, dpi_x),
            &session.offset,
        );
        if (x, y) != (panel.left, panel.top) {
            let _ = unsafe {
                SetWindowPos(
                    hwnd,
                    None,
                    x,
                    y,
                    0,
                    0,
                    SWP_NOSIZE | SWP_NOACTIVATE | SWP_NOZORDER,
                )
            };
        }
    }

    impl From<RECT> for Rect {
        fn from(frame: RECT) -> Self {
            Self {
                left: frame.left,
                top: frame.top,
                right: frame.right,
                bottom: frame.bottom,
            }
        }
    }
}

#[cfg(windows)]
pub use native::{is_active, set_editing, start, stop};

#[cfg(not(windows))]
pub fn start(_: &tauri::WebviewWindow, _: String, _: bool) -> Result<(), String> {
    Ok(())
}

#[cfg(not(windows))]
pub fn stop(_: &tauri::WebviewWindow) {}

#[cfg(not(windows))]
pub fn set_editing(_: bool) {}

#[cfg(not(windows))]
pub fn is_active() -> bool {
    false
}

#[cfg(test)]
mod tests {
    use super::placement::{position, scale_dpi, Follow, Motion, Rect, DWELL};
    use std::time::{Duration, Instant};

    const PANEL: Rect = Rect {
        left: 130,
        top: 130,
        right: 300,
        bottom: 290,
    };

    #[test]
    fn monitor_dpi_rescales_the_gap_and_window_dimensions() {
        assert_eq!(scale_dpi(30, 96, 144), 45);
        assert_eq!(scale_dpi(420, 144, 96), 280);
        assert_eq!(scale_dpi(421, 144, 192), 561);
    }

    #[test]
    fn follow_flips_and_clamps_in_each_monitor_work_area() {
        let left_monitor = Rect {
            left: -1920,
            top: -180,
            right: 0,
            bottom: 860,
        };
        assert_eq!(
            position((-1900, -170), (500, 500), left_monitor, 45, "top-left"),
            (-1855, -125)
        );
        assert_eq!(
            position((-20, 850), (500, 500), left_monitor, 45, "bottom-right"),
            (-565, 305)
        );
        let right_monitor = Rect {
            left: 0,
            top: 0,
            right: 2560,
            bottom: 1392,
        };
        assert_eq!(
            position((100, 50), (420, 380), right_monitor, 60, "center"),
            (160, 110)
        );
        assert_eq!(
            position((-100, 500), (2200, 1300), left_monitor, 60, "bottom-right"),
            (-1920, -180)
        );
    }

    #[test]
    fn hover_approach_and_contact_pause_motion_until_the_pointer_leaves() {
        let now = Instant::now();
        let mut follow = Follow::new((100, 100), now);
        assert_eq!(
            follow.update((101, 101), PANEL, now, 96, false, false),
            Motion::Track((100, 100))
        );
        let parked = now + DWELL;
        assert_eq!(
            follow.update((101, 101), PANEL, parked, 96, false, false),
            Motion::PassThrough
        );
        assert_eq!(
            follow.update((116, 118), PANEL, parked, 96, false, false),
            Motion::PassThrough
        );
        assert_eq!(
            follow.update((150, 200), PANEL, parked, 96, false, false),
            Motion::Interact
        );
        assert_eq!(
            follow.update((800, 900), PANEL, parked, 96, true, false),
            Motion::Interact
        );
        assert_eq!(
            follow.update((800, 901), PANEL, parked, 96, false, true),
            Motion::Interact
        );
        assert_eq!(
            follow.update((800, 902), PANEL, parked, 96, false, false),
            Motion::Track((800, 902))
        );
    }

    #[test]
    fn canvas_contact_and_oversized_panels_do_not_capture_the_stationary_pointer() {
        let now = Instant::now();
        let mut follow = Follow::new((150, 150), now);
        let parked = now + DWELL;
        assert_eq!(
            follow.update((150, 150), PANEL, parked, 144, false, false),
            Motion::PassThrough
        );
        assert_eq!(
            follow.update((270, 270), PANEL, parked, 144, true, false),
            Motion::PassThrough
        );
        assert_eq!(
            follow.update(
                (270, 270),
                PANEL,
                parked + Duration::from_millis(10),
                144,
                false,
                false
            ),
            Motion::Track((270, 270))
        );
    }
}
