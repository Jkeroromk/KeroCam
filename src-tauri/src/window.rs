//! Where the game's window is on the screen, so the recording can take just
//! that area: a 3440×1440 game on a 5120×1440 desktop is recorded at
//! 3440×1440 instead of the whole (wider than H.264 hardware takes) screen.

/// The game's picture on its monitor: the window's client area, in pixels
/// relative to the monitor's top-left corner, plus that monitor's size.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct GameArea {
    pub x: u32,
    pub y: u32,
    pub w: u32,
    pub h: u32,
    pub monitor_w: u32,
    pub monitor_h: u32,
    pub primary: bool,
}

/// Smallest window taken as the game itself (not a launcher or splash).
const MIN_W: u32 = 1024;
const MIN_H: u32 = 576;

/// Clamp a client rect (screen coordinates) to its monitor and turn it into
/// an even-sized area relative to the monitor. None when it's too small to be
/// the game.
pub fn area_on_monitor(
    client: (i32, i32, i32, i32),
    monitor: (i32, i32, i32, i32),
    primary: bool,
) -> Option<GameArea> {
    let (cl, ct, cr, cb) = client;
    let (ml, mt, mr, mb) = monitor;
    let (l, t, r, b) = (cl.max(ml), ct.max(mt), cr.min(mr), cb.min(mb));
    if r <= l || b <= t || mr <= ml || mb <= mt {
        return None;
    }
    let even = |v: u32| v - (v % 2);
    let w = even((r - l) as u32);
    let h = even((b - t) as u32);
    if w < MIN_W || h < MIN_H {
        return None;
    }
    Some(GameArea {
        x: (l - ml) as u32,
        y: (t - mt) as u32,
        w,
        h,
        monitor_w: (mr - ml) as u32,
        monitor_h: (mb - mt) as u32,
        primary,
    })
}

/// The game's largest visible, not minimized window.
#[cfg(windows)]
pub fn game_area(pid: u32) -> Option<GameArea> {
    use windows_sys::Win32::Foundation::{BOOL, HWND, LPARAM, POINT, RECT};
    use windows_sys::Win32::Graphics::Gdi::{
        ClientToScreen, GetMonitorInfoW, MonitorFromWindow, MONITORINFO, MONITOR_DEFAULTTONEAREST,
    };
    use windows_sys::Win32::UI::WindowsAndMessaging::{
        EnumWindows, GetClientRect, GetWindowThreadProcessId, IsIconic, IsWindowVisible,
    };

    struct Search {
        pid: u32,
        best: Option<(u64, GameArea)>,
    }

    unsafe extern "system" fn visit(hwnd: HWND, lparam: LPARAM) -> BOOL {
        let s = &mut *(lparam as *mut Search);
        let mut owner = 0u32;
        GetWindowThreadProcessId(hwnd, &mut owner);
        if owner != s.pid || IsWindowVisible(hwnd) == 0 || IsIconic(hwnd) != 0 {
            return 1;
        }
        let mut rc: RECT = std::mem::zeroed();
        if GetClientRect(hwnd, &mut rc) == 0 {
            return 1;
        }
        let mut tl = POINT { x: rc.left, y: rc.top };
        let mut br = POINT { x: rc.right, y: rc.bottom };
        if ClientToScreen(hwnd, &mut tl) == 0 || ClientToScreen(hwnd, &mut br) == 0 {
            return 1;
        }
        let mon = MonitorFromWindow(hwnd, MONITOR_DEFAULTTONEAREST);
        let mut mi: MONITORINFO = std::mem::zeroed();
        mi.cbSize = std::mem::size_of::<MONITORINFO>() as u32;
        if GetMonitorInfoW(mon, &mut mi) == 0 {
            return 1;
        }
        let m = mi.rcMonitor;
        // MONITORINFOF_PRIMARY
        let primary = mi.dwFlags & 1 != 0;
        if let Some(a) = area_on_monitor((tl.x, tl.y, br.x, br.y), (m.left, m.top, m.right, m.bottom), primary) {
            let size = a.w as u64 * a.h as u64;
            if s.best.map(|(b, _)| size > b).unwrap_or(true) {
                s.best = Some((size, a));
            }
        }
        1
    }

    let mut s = Search { pid, best: None };
    unsafe {
        EnumWindows(Some(visit), &mut s as *mut Search as LPARAM);
    }
    s.best.map(|(_, a)| a)
}

#[cfg(not(windows))]
pub fn game_area(_pid: u32) -> Option<GameArea> {
    None
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn centred_window_on_a_super_ultrawide() {
        // borderless 3440×1440 in the middle of a 5120×1440 desktop
        let a = area_on_monitor((840, 0, 4280, 1440), (0, 0, 5120, 1440), true).unwrap();
        assert_eq!((a.x, a.y, a.w, a.h), (840, 0, 3440, 1440));
        assert_eq!((a.monitor_w, a.monitor_h), (5120, 1440));
    }

    #[test]
    fn second_monitor_and_clamping() {
        // monitor to the left of the primary one; window hangs over its edge
        let a = area_on_monitor((-2600, 100, -500, 1300), (-2560, 0, 0, 1440), false).unwrap();
        assert_eq!((a.x, a.y, a.w, a.h), (0, 100, 2060, 1200));
    }

    #[test]
    fn launcher_sized_windows_are_ignored() {
        assert!(area_on_monitor((100, 100, 900, 600), (0, 0, 5120, 1440), true).is_none());
    }
}
