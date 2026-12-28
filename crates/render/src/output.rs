//! Identify the display covering the largest part of the video child. DXGI
//! swap chains can retain a stale output after changing Windows HDR settings.
use windows::{
    Win32::{
        Foundation::HWND,
        Graphics::{
            Dxgi::{Common::*, *},
            Gdi::{HMONITOR, MONITOR_DEFAULTTONULL, MonitorFromWindow},
        },
    },
    core::{Error, Interface, Result},
};

const HDR10: DXGI_COLOR_SPACE_TYPE = DXGI_COLOR_SPACE_RGB_FULL_G2084_NONE_P2020;
const SDR: DXGI_COLOR_SPACE_TYPE = DXGI_COLOR_SPACE_RGB_FULL_G22_NONE_P709;

#[derive(Default)]
pub(crate) struct HdrMonitor {
    factory: Option<IDXGIFactory1>,
    monitor: HMONITOR,
    available: bool,
}

impl HdrMonitor {
    pub fn supports_hdr10(&mut self, hwnd: HWND) -> bool {
        let monitor = unsafe { MonitorFromWindow(hwnd, MONITOR_DEFAULTTONULL) };
        if monitor.is_invalid() {
            return false;
        }
        if monitor != self.monitor
            || self
                .factory
                .as_ref()
                .is_some_and(|f| !unsafe { f.IsCurrent() }.as_bool())
        {
            self.factory = unsafe { CreateDXGIFactory1() }.ok();
            self.monitor = monitor;
            self.available = self
                .factory
                .as_ref()
                .is_some_and(|f| hdr_enabled(f, monitor));
        }
        self.available
    }

    /// Avoid retrying an unsupported format every frame. A monitor or Windows
    /// display configuration change triggers a fresh probe.
    pub fn reject(&mut self) {
        self.available = false;
    }
}

fn hdr_enabled(factory: &IDXGIFactory1, monitor: HMONITOR) -> bool {
    unsafe {
        for i in 0.. {
            let Ok(adapter) = factory.EnumAdapters1(i) else {
                break;
            };
            for j in 0.. {
                let Ok(output) = adapter.EnumOutputs(j) else {
                    break;
                };
                if let Ok(desc) = output.cast::<IDXGIOutput6>().and_then(|o| o.GetDesc1())
                    && desc.Monitor == monitor
                {
                    return is_hdr10_output(&desc);
                }
            }
        }
    }
    false
}

fn is_hdr10_output(desc: &DXGI_OUTPUT_DESC1) -> bool {
    desc.AttachedToDesktop.as_bool() && desc.BitsPerColor >= 10 && desc.ColorSpace == HDR10
}

/// Check *after* resizing to RGB10. Support depends on the current back buffer.
pub(crate) fn set_color_space(swap: &IDXGISwapChain1, hdr: bool) -> Result<()> {
    let swap = swap.cast::<IDXGISwapChain3>()?;
    unsafe {
        if hdr
            && swap.CheckColorSpaceSupport(HDR10)?
                & DXGI_SWAP_CHAIN_COLOR_SPACE_SUPPORT_FLAG_PRESENT.0 as u32
                == 0
        {
            return Err(Error::from_hresult(DXGI_ERROR_UNSUPPORTED));
        }
        swap.SetColorSpace1(if hdr { HDR10 } else { SDR })
    }
}

#[test]
fn ten_bit_precision_alone_does_not_enable_hdr() {
    let mut desc = DXGI_OUTPUT_DESC1 {
        AttachedToDesktop: true.into(),
        BitsPerColor: 10,
        ColorSpace: SDR,
        ..Default::default()
    };
    assert!(!is_hdr10_output(&desc));
    desc.ColorSpace = HDR10;
    assert!(is_hdr10_output(&desc));
    desc.BitsPerColor = 8;
    assert!(!is_hdr10_output(&desc));
    desc.BitsPerColor = 12;
    desc.AttachedToDesktop = false.into();
    assert!(!is_hdr10_output(&desc));
}
