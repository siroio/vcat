use windows::{
    Win32::{
        Devices::FunctionDiscovery::{PKEY_Device_DeviceDesc, PKEY_Device_FriendlyName},
        Foundation::{E_INVALIDARG, ERROR_DEVICE_NOT_CONNECTED, ERROR_NOT_FOUND},
        Media::Audio::*,
        System::{Com::*, Variant::VT_LPWSTR},
    },
    core::{Error, HSTRING, Interface, Result},
};

fn enumerator() -> Result<IMMDeviceEnumerator> {
    unsafe { CoCreateInstance(&MMDeviceEnumerator, None, CLSCTX_ALL) }
}

/// Resolve an opaque ID directly, without scanning devices or opening property
/// stores during playback. GetDevice also accepts capture and disabled endpoints.
pub(super) fn select(id: Option<&str>) -> Result<IMMDevice> {
    let devices = enumerator()?;
    let Some(id) = id else {
        return unsafe { devices.GetDefaultAudioEndpoint(eRender, eMultimedia) };
    };
    if id.is_empty() || id.contains('\0') {
        return Err(Error::new(E_INVALIDARG, "音声出力デバイスのIDが無効です"));
    }
    unsafe {
        let device = devices.GetDevice(&HSTRING::from(id))?;
        if device.cast::<IMMEndpoint>()?.GetDataFlow()? != eRender {
            return Err(Error::new(
                E_INVALIDARG,
                "音声出力用のデバイスを選んでください",
            ));
        }
        if device.GetState()? != DEVICE_STATE_ACTIVE {
            return Err(Error::from_hresult(AUDCLNT_E_DEVICE_INVALIDATED));
        }
        Ok(device)
    }
}

pub(super) fn list() -> Result<Vec<(String, String)>> {
    let devices = unsafe { enumerator()?.EnumAudioEndpoints(eRender, DEVICE_STATE_ACTIVE)? };
    let count = unsafe { devices.GetCount()? };
    let mut outputs = Vec::with_capacity(count as usize);
    for index in 0..count {
        // A USB or Bluetooth device can disappear during enumeration.
        let Ok(device) = (unsafe { devices.Item(index) }) else {
            continue;
        };
        if !matches!(unsafe { device.GetState() }, Ok(DEVICE_STATE_ACTIVE)) {
            continue;
        }
        let Some(id) = device_id(&device) else {
            continue;
        };
        let name =
            friendly_name(&device).unwrap_or_else(|| format!("オーディオ出力 {}", index + 1));
        outputs.push((id, name));
    }
    Ok(outputs)
}

pub(super) fn device_id(device: &IMMDevice) -> Option<String> {
    // GetId allocates a NUL-terminated UTF-16 string with the COM task allocator.
    unsafe {
        let raw = device.GetId().ok()?;
        if raw.is_null() {
            return None;
        }
        let id = raw.to_string();
        CoTaskMemFree(Some(raw.0.cast()));
        id.ok().filter(|id| !id.is_empty())
    }
}

fn friendly_name(device: &IMMDevice) -> Option<String> {
    let store = unsafe { device.OpenPropertyStore(STGM_READ) }.ok()?;
    for key in [PKEY_Device_FriendlyName, PKEY_Device_DeviceDesc] {
        let Ok(value) = (unsafe { store.GetValue(&key) }) else {
            continue;
        };
        if value.vt() != VT_LPWSTR {
            continue;
        }
        // VT_LPWSTR owns a wide string until the PROPVARIANT drops. Copy it
        // before then, keeping Unicode names on a single line for the CLI.
        let raw = unsafe { value.Anonymous.Anonymous.Anonymous.pwszVal };
        if !raw.is_null()
            && let Some(name) = display_name(unsafe { raw.as_wide() })
        {
            return Some(name);
        }
    }
    None
}

fn display_name(wide: &[u16]) -> Option<String> {
    let text = String::from_utf16_lossy(wide);
    let name = text.trim();
    (!name.is_empty()).then(|| name.replace(['\t', '\r', '\n'], " "))
}

pub(super) fn output_error(error: Error) -> String {
    let code = error.code();
    if matches!(
        code,
        AUDCLNT_E_DEVICE_INVALIDATED | AUDCLNT_E_RESOURCES_INVALIDATED
    ) || code == ERROR_DEVICE_NOT_CONNECTED.to_hresult()
        || code == ERROR_NOT_FOUND.to_hresult()
    {
        format!(
            "音声出力先が利用できません。再接続するか、音声設定で出力先を選び直してください。({error})"
        )
    } else if code == AUDCLNT_E_SERVICE_NOT_RUNNING {
        format!("Windows Audio サービスが停止しています。({error})")
    } else {
        error.to_string()
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::audio::{ComApartment, output_devices};

    #[test]
    fn unicode_device_names_are_kept_on_one_line() {
        let wide: Vec<_> = "  スピーカー\t(音声🎧)\n".encode_utf16().collect();
        assert_eq!(display_name(&wide).as_deref(), Some("スピーカー (音声🎧)"));
        assert_eq!(display_name(&[32, 10]), None);
    }

    #[test]
    fn listing_preserves_an_existing_ui_apartment() {
        unsafe { CoInitializeEx(None, COINIT_APARTMENTTHREADED) }
            .ok()
            .unwrap();
        let _sta = ComApartment;
        output_devices().unwrap();
        assert!(enumerator().is_ok());
    }

    #[test]
    fn active_output_ids_round_trip_without_activating_audio_clients() {
        let outputs = output_devices().unwrap();
        eprintln!("Active render endpoints: {}", outputs.len());
        let _com = ComApartment::open().unwrap();
        let mut seen = std::collections::HashSet::new();
        for (id, name) in &outputs {
            assert!(seen.insert(id));
            assert!(!name.trim().is_empty());
            assert!(!name.contains(['\t', '\r', '\n']));
            let device = select(Some(id)).unwrap();
            assert_eq!(device_id(&device).as_ref(), Some(id));
            assert_eq!(unsafe { device.GetState() }.unwrap(), DEVICE_STATE_ACTIVE);
            assert_eq!(
                unsafe { device.cast::<IMMEndpoint>().unwrap().GetDataFlow() }.unwrap(),
                eRender
            );
        }
        if let Ok(default) = select(None) {
            assert!(seen.contains(&device_id(&default).unwrap()));
        }
        for invalid in ["", "bad\0id", "vcat-unknown-device"] {
            assert!(select(Some(invalid)).is_err());
        }
    }

    #[test]
    fn disconnect_errors_explain_how_to_recover() {
        for code in [
            AUDCLNT_E_DEVICE_INVALIDATED,
            AUDCLNT_E_RESOURCES_INVALIDATED,
            ERROR_DEVICE_NOT_CONNECTED.to_hresult(),
            ERROR_NOT_FOUND.to_hresult(),
        ] {
            let message = output_error(Error::from_hresult(code));
            assert!(message.contains("再接続"));
            assert!(message.contains("選び直"));
        }
        assert!(
            output_error(Error::from_hresult(AUDCLNT_E_SERVICE_NOT_RUNNING))
                .contains("Windows Audio")
        );
    }
}
