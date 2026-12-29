use std::cell::OnceCell;
use windows::{
    Win32::{
        Foundation::{ERROR_CLASS_ALREADY_EXISTS, HANDLE, HWND, LPARAM, LRESULT, WPARAM},
        System::{
            LibraryLoader::GetModuleHandleW,
            Power::{HPOWERNOTIFY, POWERBROADCAST_SETTING, RegisterPowerSettingNotification},
            SystemServices::{GUID_SESSION_DISPLAY_STATUS, PowerMonitorOff},
        },
        UI::WindowsAndMessaging::*,
    },
    core::{Error, Owned, Result, w},
};

pub(crate) struct VideoWindow {
    pub(super) hwnd: HWND,
    display_events: OnceCell<Option<Owned<HPOWERNOTIFY>>>,
}

impl VideoWindow {
    pub(super) fn from_owned(hwnd: HWND) -> Self {
        Self {
            hwnd,
            display_events: OnceCell::new(),
        }
    }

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
            .map(Self::from_owned)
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
                self.hwnd,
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
            IsWindowVisible(self.hwnd).as_bool()
                && !IsIconic(GetAncestor(self.hwnd, GA_ROOT)).as_bool()
        }
    }

    // Only visible, ordered inspection needs a refresh clock. On this path
    // Present(1) can block for hundreds of milliseconds with the panel off.
    pub(super) fn display_on(&self) -> bool {
        self.display_events.get_or_init(|| unsafe {
            // Owned<HPOWERNOTIFY> unregisters the window on drop. If the
            // registration fails, keep synchronizing visible pictures.
            RegisterPowerSettingNotification(
                HANDLE(self.hwnd.0),
                &GUID_SESSION_DISPLAY_STATUS,
                DEVICE_NOTIFY_WINDOW_HANDLE,
            )
            .ok()
            .map(|handle| Owned::new(handle))
        });
        unsafe { GetWindowLongPtrW(self.hwnd, GWLP_USERDATA) == 0 }
    }

    pub fn pump(&self) {
        unsafe {
            let mut msg = MSG::default();
            // Bound work even during interactive moves and resizes.
            for _ in 0..64 {
                if !PeekMessageW(&mut msg, Some(self.hwnd), 0, 0, PM_REMOVE).as_bool() {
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
        self.display_events.take();
        // The parent may already have destroyed the child.
        let _ = unsafe { DestroyWindow(self.hwnd) };
    }
}

unsafe extern "system" fn window_proc(hwnd: HWND, msg: u32, wp: WPARAM, lp: LPARAM) -> LRESULT {
    if msg == WM_ERASEBKGND {
        return LRESULT(1);
    }
    if msg == WM_POWERBROADCAST && wp.0 == PBT_POWERSETTINGCHANGE as usize && lp.0 != 0 {
        // Windows supplies a POWERBROADCAST_SETTING with a variable-length
        // tail. Only this GUID has the display state DWORD we expect.
        let event = lp.0 as *const POWERBROADCAST_SETTING;
        unsafe {
            if (*event).PowerSetting == GUID_SESSION_DISPLAY_STATUS && (*event).DataLength == 4 {
                let state = (&raw const (*event).Data).cast::<i32>().read_unaligned();
                SetWindowLongPtrW(hwnd, GWLP_USERDATA, (state == PowerMonitorOff.0) as isize);
                return LRESULT(1);
            }
        }
    }
    unsafe { DefWindowProcW(hwnd, msg, wp, lp) }
}
