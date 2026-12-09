//! UIA capability-metadata layer (gate28). Narrow, stable COM APIs only
//! (`IUIAutomation::GetFocusedElement`, control type, IsPassword, ValuePattern
//! read-only/readable). UIA is an *additional* layer: every call is best
//! effort and a `None` answer is normal - the tier decision in
//! `ld_core::text_target` routes missing metadata to the focused-keyboard-only
//! tier instead of refusing the target.

use ld_core::text_target::UiaObservation;
use windows::Win32::System::Com::{CoCreateInstance, CLSCTX_INPROC_SERVER};
use windows::Win32::UI::Accessibility::{
    CUIAutomation, IUIAutomation, IUIAutomationCondition, IUIAutomationElement,
    IUIAutomationTextPattern, IUIAutomationTextPattern2, IUIAutomationTextRange,
    IUIAutomationValuePattern, TextPatternRangeEndpoint_End, TextPatternRangeEndpoint_Start,
    TextUnit_Character, TreeScope_Children, UIA_TextPattern2Id, UIA_TextPatternId,
    UIA_ValuePatternId,
};

/// gate41: focused-element TextPattern handle, best effort.
fn focused_text_pattern() -> Option<IUIAutomationTextPattern> {
    let automation: IUIAutomation =
        unsafe { CoCreateInstance(&CUIAutomation, None, CLSCTX_INPROC_SERVER).ok()? };
    let element: IUIAutomationElement = unsafe { automation.GetFocusedElement().ok()? };
    unsafe {
        element
            .GetCurrentPatternAs::<IUIAutomationTextPattern>(UIA_TextPatternId)
            .ok()
    }
}

/// gate41: whole-document read through TextPattern (`None` when the target
/// exposes no TextPattern or any call fails - the apply layer then refuses
/// before any destructive key).
pub fn observe_document_text() -> Option<String> {
    let pattern = focused_text_pattern()?;
    let document = unsafe { pattern.DocumentRange().ok()? };
    let text = unsafe { document.GetText(-1).ok()? };
    Some(text.to_string())
}

/// gate42: read the document through the *window* element instead of the
/// focused element. The correction bar holds the global focus while open, so
/// `GetFocusedElement` can answer for the bar (no TextPattern) even though the
/// target's edit control exposes one; external UIA tools reach the Document by
/// walking the element tree from a handle, which is why they see a value the
/// product's focus-based read missed. Returns the top-level element's
/// TextPattern document, or the first descendant Edit control's document.
pub fn document_text_via_window(window: isize) -> Option<String> {
    let automation: IUIAutomation =
        unsafe { CoCreateInstance(&CUIAutomation, None, CLSCTX_INPROC_SERVER).ok()? };
    let element: IUIAutomationElement = unsafe {
        automation
            .ElementFromHandle(windows::Win32::Foundation::HWND(window as *mut _))
            .ok()?
    };
    if let Some(text) = pattern_document(&element) {
        return Some(text);
    }
    let condition = unsafe { automation.CreateTrueCondition().ok()? };
    find_edit_descendant(&element, &condition, 3).and_then(|child| pattern_document(&child))
}

/// gate42: bounded depth-first walk for the first Edit control descendant
/// (control type 50004). Avoids a VARIANT-based property condition so the
/// probe works on the pinned windows 0.62.2 bindings.
fn find_edit_descendant(
    element: &IUIAutomationElement,
    condition: &windows::Win32::UI::Accessibility::IUIAutomationCondition,
    depth: i32,
) -> Option<IUIAutomationElement> {
    if unsafe { element.CurrentControlType().ok() }.map(|id| id.0) == Some(50004) {
        return Some(element.clone());
    }
    if depth <= 0 {
        return None;
    }
    let children = unsafe { element.FindAll(TreeScope_Children, condition).ok() }?;
    let count = unsafe { children.Length().ok()? };
    for index in 0..count {
        let child = unsafe { children.GetElement(index).ok()? };
        if let Some(found) = find_edit_descendant(&child, condition, depth - 1) {
            return Some(found);
        }
    }
    None
}

fn pattern_document(element: &IUIAutomationElement) -> Option<String> {
    let pattern: IUIAutomationTextPattern = unsafe {
        element
            .GetCurrentPatternAs::<IUIAutomationTextPattern>(UIA_TextPatternId)
            .ok()?
    };
    let document = unsafe { pattern.DocumentRange().ok()? };
    let text = unsafe { document.GetText(-1).ok()? };
    Some(text.to_string())
}

/// gate42: read-only capability probe for the apply layer: which of the two
/// UIA routes answer for the target window. Bounded booleans only.
pub fn capability_probe(window: isize) -> (bool, bool) {
    let automation = match unsafe {
        CoCreateInstance::<_, IUIAutomation>(&CUIAutomation, None, CLSCTX_INPROC_SERVER).ok()
    } {
        Some(a) => a,
        None => return (false, false),
    };
    let focused_has_text_pattern = unsafe { automation.GetFocusedElement().ok() }
        .and_then(|element| unsafe {
            element
                .GetCurrentPatternAs::<IUIAutomationTextPattern>(UIA_TextPatternId)
                .ok()
        })
        .is_some();
    let handle_has_text_pattern = unsafe {
        automation
            .ElementFromHandle(windows::Win32::Foundation::HWND(window as *mut _))
            .ok()
    }
    .and_then(|element| unsafe {
        element
            .GetCurrentPatternAs::<IUIAutomationTextPattern>(UIA_TextPatternId)
            .ok()
    })
    .is_some();
    (focused_has_text_pattern, handle_has_text_pattern)
}

/// gate41: select the character span `[start, end)` of the document by moving
/// the endpoints of a cloned document range - no offset compensation, the
/// selection is read back through TextPattern and returned for verification.
pub fn select_document_span(start: usize, end: usize) -> Option<String> {
    let pattern = focused_text_pattern()?;
    let document = unsafe { pattern.DocumentRange().ok()? };
    let document_text = unsafe { document.GetText(-1).ok()? };
    let len = document_text.len();
    let mut range: IUIAutomationTextRange = unsafe { document.Clone().ok()? };
    unsafe {
        range
            .MoveEndpointByUnit(
                TextPatternRangeEndpoint_Start,
                TextUnit_Character,
                start as i32,
            )
            .ok()?
    };
    unsafe {
        range
            .MoveEndpointByUnit(
                TextPatternRangeEndpoint_End,
                TextUnit_Character,
                (len as i32) - (end as i32),
            )
            .ok()?
    };
    unsafe { range.Select().ok()? };
    let selection = unsafe { pattern.GetSelection().ok()? };
    let length = unsafe { selection.Length().ok()? };
    if length < 1 {
        return None;
    }
    let range = unsafe { selection.GetElement(0).ok()? };
    let text = unsafe { range.GetText(-1).ok()? };
    Some(text.to_string())
}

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
