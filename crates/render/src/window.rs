use windows::{
    Win32::{
        Foundation::{ERROR_CLASS_ALREADY_EXISTS, HWND, LPARAM, LRESULT, WPARAM},
        System::LibraryLoader::GetModuleHandleW,
        UI::WindowsAndMessaging::*,
    },
    core::{Error, Result, w},
};

pub(crate) struct VideoWindow(pub HWND);

impl VideoWindow {
    pub fn new(parent: HWND) -> Result<Self> {
        let class = w!("VcatVideo");
        unsafe {
            let instance = GetModuleHandleW(None)?.into();
            let wc = WNDCLASSW {
                hInstance: instance,
                lpfnWndProc: Some(window_proc),
                lpszClassName: class,
                ..Default::default()
            };
            if RegisterClassW(&wc) == 0 {
                let error = Error::from_thread();
                if error.code() != ERROR_CLASS_ALREADY_EXISTS.to_hresult() {
                    return Err(error);
                }
            }
            // This HWND is a display surface only. Windows routes mouse input
            // through the disabled child to GPUI and keeps focus with the parent.
            CreateWindowExW(
                WS_EX_NOACTIVATE | WS_EX_NOPARENTNOTIFY,
                class,
                w!(""),
                WS_CHILD | WS_DISABLED | WS_CLIPSIBLINGS,
                0,
                0,
                1,
                1,
                Some(parent),
                None,
                Some(instance),
                None,
            )
            .map(Self)
        }
    }

    pub fn position(&self, x: i32, y: i32, w: u32, h: u32) -> Result<()> {
        let visibility = if w == 0 || h == 0 {
            SWP_HIDEWINDOW
        } else {
            SWP_SHOWWINDOW
        };
        unsafe {
            SetWindowPos(
                self.0,
                None,
                x,
                y,
                w as i32,
                h as i32,
                SWP_NOACTIVATE | SWP_NOZORDER | visibility,
            )
        }
    }

    pub fn visible(&self) -> bool {
        unsafe {
            IsWindowVisible(self.0).as_bool() && !IsIconic(GetAncestor(self.0, GA_ROOT)).as_bool()
        }
    }

    pub fn pump(&self) {
        unsafe {
            let mut msg = MSG::default();
            // Bound work even during interactive moves and resizes.
            for _ in 0..64 {
                if !PeekMessageW(&mut msg, Some(self.0), 0, 0, PM_REMOVE).as_bool() {
                    break;
                }
                if msg.message == WM_QUIT {
                    PostQuitMessage(msg.wParam.0 as i32);
                    break;
                }
                DispatchMessageW(&msg);
            }
        }
    }
}

impl Drop for VideoWindow {
    fn drop(&mut self) {
        // The parent may already have destroyed the child.
        let _ = unsafe { DestroyWindow(self.0) };
    }
}

unsafe extern "system" fn window_proc(hwnd: HWND, msg: u32, wp: WPARAM, lp: LPARAM) -> LRESULT {
    if msg == WM_ERASEBKGND {
        return LRESULT(1);
    }
    unsafe { DefWindowProcW(hwnd, msg, wp, lp) }
}
