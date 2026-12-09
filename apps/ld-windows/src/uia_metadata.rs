//! UIA capability-metadata layer (gate28). Narrow, stable COM APIs only
//! (`IUIAutomation::GetFocusedElement`, control type, IsPassword, ValuePattern
//! read-only/readable). UIA is an *additional* layer: every call is best
//! effort and a `None` answer is normal - the tier decision in
//! `ld_core::text_target` routes missing metadata to the focused-keyboard-only
//! tier instead of refusing the target.

use ld_core::text_target::UiaObservation;
use windows::Win32::System::Com::{CoCreateInstance, CLSCTX_INPROC_SERVER};
use windows::Win32::UI::Accessibility::{
    CUIAutomation, IUIAutomation, IUIAutomationElement, IUIAutomationValuePattern,
    UIA_ValuePatternId,
};

/// Best-effort observation of the focused element. Any failure yields `None`.
pub fn observe_focused() -> Option<UiaObservation> {
    let automation: IUIAutomation =
        unsafe { CoCreateInstance(&CUIAutomation, None, CLSCTX_INPROC_SERVER).ok()? };
    let element: IUIAutomationElement = unsafe { automation.GetFocusedElement().ok()? };
    let control_type = unsafe { element.CurrentControlType().ok()?.0 };
    let is_password = unsafe { element.CurrentIsPassword().ok()?.as_bool() };
    let value = unsafe {
        element
            .GetCurrentPatternAs::<IUIAutomationValuePattern>(UIA_ValuePatternId)
            .ok()
    };
    let (has_value_pattern, value_read_only, value_readable) = match value {
        None => (false, None, false),
        Some(pattern) => {
            let has = true;
            let read_only = unsafe { pattern.CurrentIsReadOnly().ok() }.map(|flag| flag.as_bool());
            let readable = unsafe { pattern.CurrentValue().ok() }.is_some();
            (has, read_only, readable)
        }
    };
    Some(UiaObservation {
        control_type,
        has_value_pattern,
        value_read_only,
        is_password,
        value_readable,
    })
}
