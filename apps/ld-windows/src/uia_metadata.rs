//! UIA capability-metadata layer (gate28). Narrow, stable COM APIs only
//! (`IUIAutomation::GetFocusedElement`, control type, IsPassword, ValuePattern
//! read-only/readable). UIA is an *additional* layer: every call is best
//! effort and a `None` answer is normal - the tier decision in
//! `ld_core::text_target` routes missing metadata to the focused-keyboard-only
//! tier instead of refusing the target.

use ld_core::text_target::UiaObservation;
use windows::Win32::System::Com::{CoCreateInstance, CLSCTX_INPROC_SERVER};
use windows::Win32::UI::Accessibility::{
    CUIAutomation, IUIAutomation, IUIAutomationElement, IUIAutomationTextPattern,
    IUIAutomationTextPattern2, IUIAutomationValuePattern, UIA_TextPattern2Id, UIA_TextPatternId,
    UIA_ValuePatternId,
};

/// Read-only TextPattern observation for the span-verification step of the
/// `text-pattern-span` commit plan. TextPattern has no `SetText`: selection
/// and caret are read here and re-applied with `TextRange::Select` by the
/// caller before the focused-keyboard injection runs.
pub struct TextPatternObservation {
    pub supported_selection: bool,
    pub selection_text: Option<String>,
    pub caret_active: Option<bool>,
}

/// Bounded selection/caret read; `None` when TextPattern is absent or any
/// call fails (the plan layer treats that as "no span mechanism").
pub fn observe_text_pattern() -> Option<TextPatternObservation> {
    let automation: IUIAutomation =
        unsafe { CoCreateInstance(&CUIAutomation, None, CLSCTX_INPROC_SERVER).ok()? };
    let element: IUIAutomationElement = unsafe { automation.GetFocusedElement().ok()? };
    let pattern: IUIAutomationTextPattern = unsafe {
        element
            .GetCurrentPatternAs::<IUIAutomationTextPattern>(UIA_TextPatternId)
            .ok()?
    };
    let supported = unsafe { pattern.SupportedTextSelection().ok() }.is_some();
    let selection_text = unsafe { pattern.GetSelection().ok() }.and_then(|ranges| {
        let length = unsafe { ranges.Length().ok()? };
        if length < 1 {
            return None;
        }
        let range = unsafe { ranges.GetElement(0).ok()? };
        let text = unsafe { range.GetText(-1).ok()? };
        Some(text.to_string())
    });
    let caret_active = unsafe {
        element
            .GetCurrentPatternAs::<IUIAutomationTextPattern2>(UIA_TextPattern2Id)
            .ok()
            .and_then(|pattern2| {
                let mut active = windows::core::BOOL(0);
                unsafe { pattern2.GetCaretRange(&mut active).ok() }?;
                Some(active.as_bool())
            })
    };
    Some(TextPatternObservation {
        supported_selection: supported,
        selection_text,
        caret_active,
    })
}

/// Apply the first UIA selection range to the target (`TextRange::Select`).
/// Returns false when no range can be selected; the caller then refuses the
/// span replacement loudly instead of writing blind.
pub fn select_first_range() -> bool {
    let automation: IUIAutomation =
        match unsafe { CoCreateInstance(&CUIAutomation, None, CLSCTX_INPROC_SERVER).ok() } {
            Some(value) => value,
            None => return false,
        };
    let element: IUIAutomationElement = match unsafe { automation.GetFocusedElement().ok() } {
        Some(value) => value,
        None => return false,
    };
    let pattern: IUIAutomationTextPattern = match unsafe {
        element
            .GetCurrentPatternAs::<IUIAutomationTextPattern>(UIA_TextPatternId)
            .ok()
    } {
        Some(value) => value,
        None => return false,
    };
    let ranges = match unsafe { pattern.GetSelection().ok() } {
        Some(value) => value,
        None => return false,
    };
    let length = match unsafe { ranges.Length().ok() } {
        Some(value) if value > 0 => value,
        _ => return false,
    };
    let _ = length;
    let range = match unsafe { ranges.GetElement(0).ok() } {
        Some(value) => value,
        None => return false,
    };
    unsafe { range.Select().is_ok() }
}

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
