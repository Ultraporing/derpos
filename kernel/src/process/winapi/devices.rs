//! version.dll, imm32, setupapi and hid (#34): what a program that looks for files' versions, input methods or
//! HID devices asks. DerpOS has none of them for programs, so every call fails the way Windows fails it for nothing
//! found (no version data, no input context, no device set); the callers fall back or do without.

use super::*;

const ERROR_INVALID_HANDLE: u32 = 6;
const ERROR_NOT_FOUND: u32 = 1168;
const ERROR_RESOURCE_DATA_NOT_FOUND: u32 = 1812;
const INVALID_HANDLE_VALUE: u64 = u64::MAX;
/// HIDP_STATUS_INVALID_PREPARSED_DATA
const HIDP_INVALID_PREPARSED_DATA: u64 = 0xC011_0001;
/// The GUID of HID device interfaces, GUID_DEVINTERFACE_HID: 4D1E55B2-F16F-11CF-88CB-001111000030.
const HID_GUID: [u8; 16] =
    [0xB2, 0x55, 0x1E, 0x4D, 0x6F, 0xF1, 0xCF, 0x11, 0x88, 0xCB, 0x00, 0x11, 0x11, 0x00, 0x00, 0x30];

pub(super) fn call(p: &mut Process, _rsp: u64, name: &str, a: [u64; 4]) -> Done {
    let fail = |p: &mut Process, error: u32, value: u64| {
        p.win_error = error;
        Done::Return(value)
    };
    match name {
        // version.dll: no file has version data here; VerQueryValue on a block nobody got finds nothing
        "GetFileVersionInfoSizeW" | "GetFileVersionInfoSizeA" | "GetFileVersionInfoSizeExW" => {
            fail(p, ERROR_RESOURCE_DATA_NOT_FOUND, 0)
        }
        "GetFileVersionInfoW"
        | "GetFileVersionInfoA"
        | "GetFileVersionInfoExW"
        | "VerQueryValueW"
        | "VerQueryValueA" => fail(p, ERROR_RESOURCE_DATA_NOT_FOUND, 0),
        "VerLanguageNameW" => Done::Return(0),
        // imm32: no input method, so no context and nothing to compose
        "ImmGetContext"
        | "ImmAssociateContext"
        | "ImmCreateContext"
        | "ImmGetDefaultIMEWnd"
        | "ImmReleaseContext"
        | "ImmAssociateContextEx"
        | "ImmGetCompositionStringW"
        | "ImmSetCompositionStringW"
        | "ImmSetCandidateWindow"
        | "ImmSetCompositionWindow"
        | "ImmNotifyIME"
        | "ImmGetIMEFileNameW"
        | "ImmIsIME"
        | "ImmDestroyContext"
        | "ImmGetCandidateListW"
        | "ImmGetOpenStatus"
        | "ImmSetOpenStatus"
        | "ImmGetConversionStatus"
        | "ImmSetConversionStatus"
        | "ImmGetCompositionWindow"
        | "ImmGetProperty"
        | "ImmGetCandidateWindow" => Done::Return(0),
        // setupapi: no device information set can be made
        "SetupDiGetClassDevsW" | "SetupDiGetClassDevsA" | "SetupDiGetClassDevsExW" => {
            fail(p, ERROR_NOT_FOUND, INVALID_HANDLE_VALUE)
        }
        "SetupDiEnumDeviceInterfaces"
        | "SetupDiEnumDeviceInfo"
        | "SetupDiGetDeviceInterfaceDetailW"
        | "SetupDiGetDeviceRegistryPropertyW"
        | "SetupDiGetDeviceInstanceIdW"
        | "SetupDiDestroyDeviceInfoList" => fail(p, ERROR_INVALID_HANDLE, 0),
        "SetupDiOpenDevRegKey" => fail(p, ERROR_INVALID_HANDLE, INVALID_HANDLE_VALUE),
        // hid
        "HidD_GetHidGuid" => {
            if p.accessible(a[0], 16, true) {
                let _ = p.copy_in(a[0], &HID_GUID, true, false);
            }
            Done::Return(0)
        }
        "HidP_GetCaps" | "HidP_GetButtonCaps" | "HidP_GetValueCaps" => Done::Return(HIDP_INVALID_PREPARSED_DATA),
        "HidD_GetAttributes"
        | "HidD_GetPreparsedData"
        | "HidD_FreePreparsedData"
        | "HidD_GetProductString"
        | "HidD_GetManufacturerString"
        | "HidD_GetSerialNumberString"
        | "HidD_SetNumInputBuffers"
        | "HidD_GetFeature"
        | "HidD_SetFeature"
        | "HidD_GetInputReport" => fail(p, ERROR_INVALID_HANDLE, 0),
        "DwmIsCompositionEnabled" => {
            // S_OK and "not enabled"
            p.store_dword(a[0], 0);
            Done::Return(0)
        }
        "DwmFlush" => Done::Return(0),
        _ => Done::Next,
    }
}
