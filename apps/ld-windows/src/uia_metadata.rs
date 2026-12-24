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
use windows::Win32::UI::WindowsAndMessaging::GA_ROOT;

/// gate43: the verifiable element identity saved when the edit target was
/// first confirmed (target focused). `RuntimeId` plus window attribution is
/// what binds every later read, selection and write to the same element;
/// a matching document text alone does not.
#[derive(Debug, Clone)]
pub struct ElementIdentity {
    pub runtime_id: Vec<i32>,
    pub window: isize,
    /// gate45: the control type and actual pattern availability captured with
    /// the identity, so the apply diagnostics can distinguish Value-only,
    /// Document and Edit candidates without another W3 round.
    pub control_type: i32,
    pub text_pattern: bool,
    pub value_pattern: bool,
}

/// gate45: the control types a candidate text target may carry. Notepad's
/// RichEdit child reports `Document` (50030), not `Edit` (50004); searching
/// for Edit alone never found it (gate44: edit=none).
fn candidate_control_types() -> [i32; 3] {
    [
        windows::Win32::UI::Accessibility::UIA_EditControlTypeId.0,
        windows::Win32::UI::Accessibility::UIA_DocumentControlTypeId.0,
        windows::Win32::UI::Accessibility::UIA_TextControlTypeId.0,
    ]
}

fn describe_element(element: &IUIAutomationElement) -> Option<ElementIdentity> {
    Some(ElementIdentity {
        runtime_id: runtime_id_of(element)?,
        window: 0,
        control_type: unsafe { element.CurrentControlType().ok() }
            .map(|id| id.0)
            .unwrap_or(-1),
        text_pattern: pattern_of(element).is_some(),
        value_pattern: unsafe {
            element
                .GetCurrentPatternAs::<IUIAutomationValuePattern>(UIA_ValuePatternId)
                .ok()
        }
        .is_some(),
    })
}

/// gate43: read a UIA element's RuntimeId (one-dimensional VT_I4 array).
fn runtime_id_of(element: &IUIAutomationElement) -> Option<Vec<i32>> {
    let array = unsafe { element.GetRuntimeId().ok()? };
    if array.is_null() {
        return None;
    }
    unsafe {
        if (*array).cDims != 1 {
            return None;
        }
        let count = (*array).rgsabound[0].cElements as usize;
        let data = (*array).pvData as *const i32;
        if data.is_null() || count == 0 {
            return None;
        }
        Some(std::slice::from_raw_parts(data, count).to_vec())
    }
}

fn element_identity_of(element: &IUIAutomationElement, window: isize) -> Option<ElementIdentity> {
    Some(ElementIdentity {
        window,
        ..describe_element(element)?
    })
}

/// gate46: COM initialization for whichever thread runs a UIA query. The
/// arm-time capture failed on a thread whose apartment was never initialized
/// (gate45: `saved=false` while the apply-time thread, which initializes COM
/// inside the staged probe, saw the Document fine). Balance every successful
/// initialization on its own thread. Existing host apartments stay untouched.
struct Apartment(i32);
impl Drop for Apartment {
    fn drop(&mut self) {
        if self.0 >= 0 {
            unsafe {
                windows::Win32::System::Com::CoUninitialize();
            }
        }
    }
}
thread_local! {
    static APARTMENT:Apartment=Apartment(unsafe{
        windows::Win32::System::Com::CoInitializeEx(None,windows::Win32::System::Com::COINIT_MULTITHREADED).0
    });
}
fn ensure_com() -> i32 {
    APARTMENT.with(|apt| apt.0)
}
fn automation() -> windows::core::Result<IUIAutomation> {
    ensure_com();
    unsafe { CoCreateInstance(&CUIAutomation, None, CLSCTX_INPROC_SERVER) }
}

// A truncated prefix must never be used as an entire document for anchors.
fn bounded_text(range: &IUIAutomationTextRange) -> Option<windows::core::BSTR> {
    let text = unsafe { range.GetText(4097).ok()? };
    (text.len() <= 4096).then_some(text)
}

/// gate46: capture the element identity at arm time, bound through the
/// focused control's own HWND (`ElementFromHandle`), proving it is the same
/// element that held focus: its native handle equals the focus HWND and its
/// root ancestor equals the target window. Falls back to the pinned focused
/// element. Records every stage as numbers/booleans in one diagnostic line.
pub fn capture_element_identity(window: isize, focus_hwnd: isize) -> ElementCapture {
    let init_hr = ensure_com();
    let automation: IUIAutomation = match automation().ok() {
        Some(automation) => automation,
        None => {
            return ElementCapture {
                identity: None,
                stage: "create_failed",
                init_hr,
                element_hr: 0,
                native_match: false,
                root_match: false,
                control_type: -1,
                runtime: false,
            }
        }
    };
    let element: Result<IUIAutomationElement, _> = unsafe {
        automation.ElementFromHandle(windows::Win32::Foundation::HWND(focus_hwnd as *mut _))
    };
    let element = match element {
        Ok(element) => element,
        Err(_) => {
            // Fallback: the pinned focused element.
            return match focused_element_pinned(window) {
                Some(element) => ElementCapture {
                    identity: element_identity_of(&element, window),
                    stage: "focus_fallback",
                    init_hr,
                    element_hr: 0,
                    native_match: false,
                    root_match: true,
                    control_type: unsafe { element.CurrentControlType().ok() }
                        .map(|id| id.0)
                        .unwrap_or(-1),
                    runtime: runtime_id_of(&element).is_some(),
                },
                None => ElementCapture {
                    identity: None,
                    stage: "focus_missing",
                    init_hr,
                    element_hr: -1,
                    native_match: false,
                    root_match: false,
                    control_type: -1,
                    runtime: false,
                },
            };
        }
    };
    let native_match = unsafe { element.CurrentNativeWindowHandle().ok() }
        .map(|handle| handle.0 as isize == focus_hwnd)
        .unwrap_or(false);
    let root_match = unsafe { element.CurrentNativeWindowHandle().ok() }.map_or(false, |handle| {
        unsafe { windows::Win32::UI::WindowsAndMessaging::GetAncestor(handle, GA_ROOT) }.0 as isize
            == window
    });
    let control_type = unsafe { element.CurrentControlType().ok() }
        .map(|id| id.0)
        .unwrap_or(-1);
    let runtime = runtime_id_of(&element).is_some();
    let identity = if native_match && root_match && runtime {
        element_identity_of(&element, window)
    } else {
        None
    };
    let stage = if identity.is_some() {
        "bound"
    } else {
        "unproven"
    };
    ElementCapture {
        identity,
        stage,
        init_hr,
        element_hr: 0,
        native_match,
        root_match,
        control_type,
        runtime,
    }
}

/// gate46: the arm-time capture outcome, with every stage as a number or
/// boolean. No document text.
#[derive(Debug, Clone)]
pub struct ElementCapture {
    pub identity: Option<ElementIdentity>,
    pub stage: &'static str,
    pub init_hr: i32,
    pub element_hr: i32,
    pub native_match: bool,
    pub root_match: bool,
    pub control_type: i32,
    pub runtime: bool,
}

impl ElementCapture {
    pub fn diagnostic(&self) -> String {
        format!(
            "diag element identity capture stage: stage={} init_hr={} element_hr={} native_match={} root_match={} control_type={} runtime={}",
            self.stage,
            self.init_hr,
            self.element_hr,
            self.native_match,
            self.root_match,
            self.control_type,
            self.runtime
        )
    }
}

/// gate43: every UIA route that can answer for the target window, each with
/// its RuntimeId. The apply layer requires exactly one match of the saved
/// identity; several matches (two identical controls) or none refuse.
pub fn candidate_identities(window: isize) -> Vec<ElementIdentity> {
    let raw = candidate_identities_raw(window);
    let mut seen: Vec<Vec<i32>> = Vec::new();
    raw.into_iter()
        .filter(|identity| {
            if seen.contains(&identity.runtime_id) {
                false
            } else {
                seen.push(identity.runtime_id.clone());
                true
            }
        })
        .collect()
}

/// gate47: the raw candidate enumeration before RuntimeId deduplication, so
/// the duplication diagnostic reports actual element identities instead of
/// comparing (control type, TP, VP) strings that several distinct Text
/// elements would share.
pub fn candidate_identities_raw(window: isize) -> Vec<ElementIdentity> {
    candidate_identities_inner(window)
}

fn candidate_identities_inner(window: isize) -> Vec<ElementIdentity> {
    let mut identities = Vec::new();
    let automation: IUIAutomation = match automation().ok() {
        Some(automation) => automation,
        None => return identities,
    };
    let top = match unsafe {
        automation
            .ElementFromHandle(windows::Win32::Foundation::HWND(window as *mut _))
            .ok()
    } {
        Some(top) => top,
        None => return identities,
    };
    if let Some(element) = focused_element_pinned(window) {
        if let Some(identity) = element_identity_of(&element, window) {
            identities.push(identity);
        }
    }
    if let Some(identity) = element_identity_of(&top, window) {
        identities.push(identity);
    }
    let condition = match unsafe { automation.CreateTrueCondition().ok() } {
        Some(condition) => condition,
        None => return identities,
    };
    collect_edit_identities(&top, &condition, 3, window, &mut identities, 0);
    identities
}

fn collect_edit_identities(
    element: &IUIAutomationElement,
    condition: &windows::Win32::UI::Accessibility::IUIAutomationCondition,
    depth: i32,
    window: isize,
    identities: &mut Vec<ElementIdentity>,
    level: i32,
) {
    let control = unsafe { element.CurrentControlType().ok() }.map(|id| id.0);
    if control.is_some_and(|control| candidate_control_types().contains(&control)) {
        if let Some(identity) = element_identity_of(element, window) {
            identities.push(identity);
        }
    }
    if depth <= 0 {
        return;
    }
    let children = match unsafe { element.FindAll(TreeScope_Children, condition).ok() } {
        Some(children) => children,
        None => return,
    };
    let count = match unsafe { children.Length().ok() } {
        Some(count) => count,
        None => return,
    };
    for index in 0..count {
        let child = match unsafe { children.GetElement(index).ok() } {
            Some(child) => child,
            None => continue,
        };
        collect_edit_identities(&child, condition, depth - 1, window, identities, level + 1);
    }
}

/// gate43: the value of an element through ValuePattern, `None` when the
/// element exposes no readable value pattern.
pub fn element_value(element: &IUIAutomationElement) -> Option<String> {
    let pattern: IUIAutomationValuePattern = unsafe {
        element
            .GetCurrentPatternAs::<IUIAutomationValuePattern>(UIA_ValuePatternId)
            .ok()?
    };
    let value = unsafe { pattern.CurrentValue().ok()? };
    Some(value.to_string())
}

/// gate43: replace the whole value through ValuePattern on the same element.
pub fn element_set_value(element: &IUIAutomationElement, value: &str) -> Option<()> {
    let pattern: IUIAutomationValuePattern = unsafe {
        element
            .GetCurrentPatternAs::<IUIAutomationValuePattern>(UIA_ValuePatternId)
            .ok()?
    };
    let read_only = unsafe { pattern.CurrentIsReadOnly().ok() }.map(|flag| flag.as_bool());
    if read_only == Some(true) {
        return None;
    }
    unsafe { pattern.SetValue(&windows::core::BSTR::from(value)).ok() }
}

/// gate43: the focused element's RuntimeId pinned to the target window, for
/// the pre-write focus-attribution check.
pub fn focused_runtime_id(window: isize) -> Option<Vec<i32>> {
    runtime_id_of(&focused_element_pinned(window)?)
}

/// gate51: text-free focus probe distinguishing every stage that can make
/// the child-focus check refuse: COM client creation, focused-element
/// return, native handle zero, window attribution (root-ancestor match OR
/// subtree equality proof for cross-process providers such as Chromium),
/// and the AutomationId property itself. Numbers and booleans only.
#[derive(Debug, Clone, Copy)]
pub struct FocusProbe {
    pub com_ok: bool,
    pub focused_present: bool,
    pub handle_is_zero: bool,
    pub handle_root_match: bool,
    pub subtree_match: bool,
    pub automation_id_present: bool,
    pub control_type: i32,
}

/// gate52: one shared sample for the verdict and the log: the focused
/// element is read once and both the probe and the accepted AutomationId
/// come from that single element instance.
pub struct FocusedIdentity {
    pub probe: FocusProbe,
    pub automation_id: Option<String>,
}

pub fn focused_identity(window: isize) -> FocusedIdentity {
    let mut identity = FocusedIdentity {
        probe: FocusProbe {
            com_ok: false,
            focused_present: false,
            handle_is_zero: false,
            handle_root_match: false,
            subtree_match: false,
            automation_id_present: false,
            control_type: -1,
        },
        automation_id: None,
    };
    ensure_com();
    let automation: IUIAutomation = match automation().ok() {
        Some(automation) => automation,
        None => return identity,
    };
    identity.probe.com_ok = true;
    let focused: IUIAutomationElement = match unsafe { automation.GetFocusedElement().ok() } {
        Some(focused) => focused,
        None => return identity,
    };
    identity.probe.focused_present = true;
    identity.probe.control_type = unsafe { focused.CurrentControlType().ok() }
        .map(|id| id.0)
        .unwrap_or(-1);
    identity.probe.automation_id_present = unsafe { focused.CurrentAutomationId().ok() }.is_some();
    let handle = unsafe { focused.CurrentNativeWindowHandle().ok() };
    let handle_zero = match handle {
        Some(handle) => handle.0.is_null(),
        None => true,
    };
    identity.probe.handle_is_zero = handle_zero;
    if !handle_zero {
        let handle = handle.unwrap();
        identity.probe.handle_root_match =
            unsafe { windows::Win32::UI::WindowsAndMessaging::GetAncestor(handle, GA_ROOT) }.0
                as isize
                == window;
    }
    if !identity.probe.handle_root_match {
        // gate53: walk UP from the real focused element through the raw view
        // walker. Downward subtree walks failed on Chromium for view/direction
        // reasons; the upward walk proves attribution as soon as any ancestor
        // whose native handle roots at the target window appears. API errors,
        // budget exhaustion and true mismatch stay distinguishable.
        identity.probe.subtree_match = upward_attribution(&automation, window, &focused);
    }
    if identity.probe.handle_root_match || identity.probe.subtree_match {
        identity.automation_id =
            unsafe { focused.CurrentAutomationId().ok() }.map(|id| id.to_string());
    }
    identity
}

pub fn focus_probe(window: isize) -> FocusProbe {
    focused_identity(window).probe
}
const UPWARD_MAX_STEPS: i32 = 40;

/// gate53: upward raw-view attribution. Returns true when some ancestor of
/// the focused element has a native handle whose root is the target window.
fn upward_attribution(
    automation: &IUIAutomation,
    window: isize,
    focused: &IUIAutomationElement,
) -> bool {
    let walker = match unsafe { automation.RawViewWalker().ok() } {
        Some(walker) => walker,
        None => return false,
    };
    let mut current = focused.clone();
    for _ in 0..UPWARD_MAX_STEPS {
        let handle = match unsafe { current.CurrentNativeWindowHandle().ok() } {
            Some(handle) => handle,
            None => return false,
        };
        if !handle.0.is_null() {
            let root =
                unsafe { windows::Win32::UI::WindowsAndMessaging::GetAncestor(handle, GA_ROOT) };
            if root.0 as isize == window {
                return true;
            }
        }
        current = match unsafe { walker.GetParentElement(&current).ok() } {
            Some(parent) => parent,
            None => return false,
        };
    }
    false
}

#[allow(dead_code)]
fn find_runtime_in_subtree(
    element: &IUIAutomationElement,
    condition: &windows::Win32::UI::Accessibility::IUIAutomationCondition,
    depth: i32,
    budget: &mut i32,
    runtime: Option<&[i32]>,
) -> bool {
    let Some(runtime) = runtime else {
        return false;
    };
    *budget -= 1;
    if *budget <= 0 || depth <= 0 {
        return false;
    }
    if runtime_id_of(element).as_deref() == Some(runtime) {
        return true;
    }
    let children = match unsafe { element.FindAll(TreeScope_Children, condition).ok() } {
        Some(children) => children,
        None => return false,
    };
    let count = match unsafe { children.Length().ok() } {
        Some(count) => count,
        None => return false,
    };
    for index in 0..count {
        let child = match unsafe { children.GetElement(index).ok() } {
            Some(child) => child,
            None => continue,
        };
        if find_runtime_in_subtree(&child, condition, depth - 1, budget, Some(runtime)) {
            return true;
        }
        if *budget <= 0 {
            return false;
        }
    }
    false
}

pub fn format_focus_probe(probe: &FocusProbe) -> String {
    format!(
        "diag uia focus probe: com={} focused_present={} handle_is_zero={} handle_root_match={} subtree_match={} automation_id_present={} control_type={}",
        probe.com_ok,
        probe.focused_present,
        probe.handle_is_zero,
        probe.handle_root_match,
        probe.subtree_match,
        probe.automation_id_present,
        probe.control_type
    )
}

/// gate51/gate52: the focused element's UIA AutomationId, accepted when its
/// attribution is proven by the shared sample's root-ancestor or subtree
/// equality proof. `None` when unproven or unreadable.
pub fn focused_automation_id(window: isize) -> Option<String> {
    focused_identity(window).automation_id
}

/// gate48: the document of one resolved element through its own patterns
/// (TextPattern document first, ValuePattern value second), so the anchor and
/// the post-read are same-element evidence.
pub fn element_document_text(element: &IUIAutomationElement) -> Option<String> {
    if let Some(pattern) = pattern_of(element) {
        let document = unsafe { pattern.DocumentRange().ok()? };
        let text = bounded_text(&document)?;
        return Some(text.to_string());
    }
    element_value(element).filter(|s| s.encode_utf16().count() <= 4096)
}

/// gate43: pattern availability on one resolved element, for the route
/// decision. Booleans only.
pub fn element_has_text_pattern(element: &IUIAutomationElement) -> bool {
    pattern_of(element).is_some()
}

pub fn element_has_value(element: &IUIAutomationElement) -> bool {
    unsafe {
        element
            .GetCurrentPatternAs::<IUIAutomationValuePattern>(UIA_ValuePatternId)
            .ok()
    }
    .is_some()
}

/// gate43: resolve the saved identity to exactly one live element across the
/// same candidate routes; several matches or none give `None` so the caller
/// refuses instead of guessing.
/// gate47: the re-resolution outcome, with the duplicate-reference counts so
/// a multi-route repeat of the same element is not mistaken for ambiguity.
#[derive(Debug, Clone)]
pub struct ResolveOutcome {
    pub element: Option<IUIAutomationElement>,
    pub raw_matches: usize,
    pub distinct: usize,
    pub compare_conflicts: usize,
}

pub fn resolve_saved_element(window: isize, runtime: &[i32]) -> ResolveOutcome {
    let empty = ResolveOutcome {
        element: None,
        raw_matches: 0,
        distinct: 0,
        compare_conflicts: 0,
    };
    let automation: IUIAutomation = match automation().ok() {
        Some(automation) => automation,
        None => return empty,
    };
    let top: IUIAutomationElement = match unsafe {
        automation
            .ElementFromHandle(windows::Win32::Foundation::HWND(window as *mut _))
            .ok()
    } {
        Some(top) => top,
        None => return empty,
    };
    let mut matches: Vec<IUIAutomationElement> = Vec::new();
    let mut visit = |element: &IUIAutomationElement| {
        if runtime_id_of(element).as_deref() == Some(runtime) {
            matches.push(element.clone());
        }
    };
    if let Some(element) = focused_element_pinned(window) {
        visit(&element);
    }
    visit(&top);
    let condition = match unsafe { automation.CreateTrueCondition().ok() } {
        Some(condition) => condition,
        None => return empty,
    };
    collect_matches(&top, &condition, 3, runtime, &mut matches);
    // gate47: the same element can be reached through several routes (pinned
    // focus and the descendant walk). The saved RuntimeId is the element
    // identity: duplicate references that carry it and still attribute to
    // the target window are collapsed; a reference whose root attribution
    // no longer matches counts as a conflict and is dropped.
    let raw_matches = matches.len();
    let mut distinct: Vec<IUIAutomationElement> = Vec::new();
    let mut compare_conflicts = 0usize;
    for element in matches {
        let attributed =
            unsafe { element.CurrentNativeWindowHandle().ok() }.map_or(false, |handle| {
                unsafe { windows::Win32::UI::WindowsAndMessaging::GetAncestor(handle, GA_ROOT) }.0
                    as isize
                    == window
            });
        if !attributed {
            compare_conflicts += 1;
            continue;
        }
        match distinct.first() {
            None => distinct.push(element),
            Some(_) => {
                // Duplicate reference to the element already held.
            }
        }
    }
    let distinct_count = distinct.len();
    let element = if distinct_count == 1 {
        Some(distinct.pop().unwrap())
    } else {
        None
    };
    ResolveOutcome {
        element,
        raw_matches,
        distinct: distinct_count,
        compare_conflicts,
    }
}

fn collect_matches(
    element: &IUIAutomationElement,
    condition: &windows::Win32::UI::Accessibility::IUIAutomationCondition,
    depth: i32,
    runtime: &[i32],
    matches: &mut Vec<IUIAutomationElement>,
) {
    if runtime_id_of(element).as_deref() == Some(runtime) {
        matches.push(element.clone());
    }
    if depth <= 0 || matches.len() > 1 {
        return;
    }
    let children = match unsafe { element.FindAll(TreeScope_Children, condition).ok() } {
        Some(children) => children,
        None => return,
    };
    let count = match unsafe { children.Length().ok() } {
        Some(count) => count,
        None => return,
    };
    for index in 0..count {
        let child = match unsafe { children.GetElement(index).ok() } {
            Some(child) => child,
            None => continue,
        };
        collect_matches(&child, condition, depth - 1, runtime, matches);
    }
}

/// gate60: numeric diagnostics from one span selection attempt (UTF-16
/// document length plus the signed endpoint amounts the provider actually
/// reported). Returned to the caller for `note()` logging - this layer
/// never logs or sees document text.
#[derive(Debug, Clone, Copy, Default)]
pub struct SpanSelectDiag {
    pub doc_len_utf16: usize,
    pub moved_start: i32,
    pub moved_end: i32,
}

pub fn format_span_select_diag(
    start: usize,
    end: usize,
    diag: &SpanSelectDiag,
    ok: bool,
) -> String {
    format!(
        "diag uia select span: span={}..{} doc_len_utf16={} moved_start={} moved_end={} ok={}",
        start, end, diag.doc_len_utf16, diag.moved_start, diag.moved_end, ok
    )
}

/// gate60: shared selection core for `select_span_on_element` and
/// `select_document_span`. The cloned document range's Start moves
/// forward by `start`; its End (initially at the document end) moves
/// backward by `len - end` (negative count - the gate41/43 `+(len - end)`
/// clamped at the document end and selected through the very end). Both
/// endpoints must report the full requested signed moved amount, or the
/// selection is unproven and `None` is returned: providers may move less
/// than requested, and `TextUnit_Character` is not assumed equal to UTF-16
/// units on every provider. The caller's selection-text read-back remains
/// the final arbiter.
fn select_span_on_pattern(
    pattern: &IUIAutomationTextPattern,
    start: usize,
    end: usize,
) -> (Option<String>, SpanSelectDiag) {
    let document = match unsafe { pattern.DocumentRange().ok() } {
        Some(document) => document,
        None => return (None, SpanSelectDiag::default()),
    };
    let document_text = match bounded_text(&document) {
        Some(text) => text,
        None => return (None, SpanSelectDiag::default()),
    };
    let len = document_text.len();
    let plan = ld_core::text_commit_plan::endpoint_move_plan(len, start, end);
    let mut diag = SpanSelectDiag {
        doc_len_utf16: len,
        moved_start: 0,
        moved_end: 0,
    };
    let selected = (|| {
        let plan = plan?;
        let mut range: IUIAutomationTextRange = unsafe { document.Clone().ok()? };
        diag.moved_start = unsafe {
            range
                .MoveEndpointByUnit(
                    TextPatternRangeEndpoint_Start,
                    TextUnit_Character,
                    plan.start_move,
                )
                .ok()?
        };
        diag.moved_end = unsafe {
            range
                .MoveEndpointByUnit(
                    TextPatternRangeEndpoint_End,
                    TextUnit_Character,
                    plan.end_move,
                )
                .ok()?
        };
        if !ld_core::text_commit_plan::endpoint_moves_sufficient(
            &plan,
            diag.moved_start,
            diag.moved_end,
        ) {
            return None;
        }
        unsafe { range.Select().ok()? };
        let selection = unsafe { pattern.GetSelection().ok()? };
        let length = unsafe { selection.Length().ok()? };
        if length < 1 {
            return None;
        }
        let range = unsafe { selection.GetElement(0).ok()? };
        let text = bounded_text(&range)?;
        Some(text.to_string())
    })();
    (selected, diag)
}

/// gate43: select the character span `[start, end)` on one resolved element
/// and read the selection back through its own TextPattern.
/// gate60: endpoint logic lives in `select_span_on_pattern`.
pub fn select_span_on_element(
    element: &IUIAutomationElement,
    start: usize,
    end: usize,
) -> (Option<String>, SpanSelectDiag) {
    let pattern = match pattern_of(element) {
        Some(pattern) => pattern,
        None => return (None, SpanSelectDiag::default()),
    };
    select_span_on_pattern(&pattern, start, end)
}

/// gate43: read-only tree probe distinguishing Value-only controls, Document
/// control types, hierarchy level and actual pattern availability. Numeric
/// and boolean fields only; the caller formats one diagnostic line.
#[derive(Debug, Clone, Copy)]
pub struct TreeProbe {
    /// gate45: whether a focused element exists at all, separate from whether
    /// the pin binds it to the target window.
    pub focused_present: bool,
    pub focused: Option<(i32, bool, bool)>,
    pub top: Option<(i32, bool, bool)>,
    pub edit: Option<(i32, i32, bool, bool)>,
}

pub fn tree_probe(window: isize) -> TreeProbe {
    let automation: IUIAutomation = match automation().ok() {
        Some(automation) => automation,
        None => {
            return TreeProbe {
                focused_present: false,
                focused: None,
                top: None,
                edit: None,
            }
        }
    };
    let describe = |element: &IUIAutomationElement| {
        let control = unsafe { element.CurrentControlType().ok() }
            .map(|id| id.0)
            .unwrap_or(-1);
        let text = pattern_of(element).is_some();
        let value = unsafe {
            element
                .GetCurrentPatternAs::<IUIAutomationValuePattern>(UIA_ValuePatternId)
                .ok()
        }
        .is_some();
        (control, text, value)
    };
    let focused_present = focused_element_pinned(window).is_some();
    let focused = focused_element_pinned(window).as_ref().map(describe);
    let top = unsafe {
        automation
            .ElementFromHandle(windows::Win32::Foundation::HWND(window as *mut _))
            .ok()
    }
    .map(|element| describe(&element));
    let mut edit = None;
    let condition = match unsafe { automation.CreateTrueCondition().ok() } {
        Some(condition) => condition,
        None => {
            return TreeProbe {
                focused_present: false,
                focused,
                top,
                edit,
            }
        }
    };
    if let Some(top) = unsafe {
        automation
            .ElementFromHandle(windows::Win32::Foundation::HWND(window as *mut _))
            .ok()
    } {
        edit = find_edit_probe(&top, &condition, 3, 0);
    }
    TreeProbe {
        focused_present,
        focused,
        top,
        edit,
    }
}

fn find_edit_probe(
    element: &IUIAutomationElement,
    condition: &windows::Win32::UI::Accessibility::IUIAutomationCondition,
    depth: i32,
    level: i32,
) -> Option<(i32, i32, bool, bool)> {
    let control = unsafe { element.CurrentControlType().ok() }.map(|id| id.0);
    let is_edit = control.is_some_and(|control| candidate_control_types().contains(&control));
    if is_edit {
        let control = unsafe { element.CurrentControlType().ok() }
            .map(|id| id.0)
            .unwrap_or(-1);
        let text = pattern_of(element).is_some();
        let value = unsafe {
            element
                .GetCurrentPatternAs::<IUIAutomationValuePattern>(UIA_ValuePatternId)
                .ok()
        }
        .is_some();
        return Some((level, control, text, value));
    }
    if depth <= 0 {
        return None;
    }
    let children = unsafe { element.FindAll(TreeScope_Children, condition).ok() }?;
    let count = unsafe { children.Length().ok()? };
    for index in 0..count {
        let child = unsafe { children.GetElement(index).ok()? };
        if let Some(found) = find_edit_probe(&child, condition, depth - 1, level + 1) {
            return Some(found);
        }
    }
    None
}

/// gate45: one diagnostic line for the saved identity and every candidate,
/// with control types, pattern availability, match count and duplication.
/// Booleans and numbers only; no document text.
pub fn format_candidate_diag(
    saved: Option<&ElementIdentity>,
    raw: &[ElementIdentity],
    candidates: &[ElementIdentity],
    match_count: usize,
) -> String {
    let describe = |identity: &ElementIdentity| {
        format!(
            "(ct={} tp={} vp={})",
            identity.control_type, identity.text_pattern, identity.value_pattern
        )
    };
    let saved = match saved {
        Some(identity) => describe(identity),
        None => "none".to_string(),
    };
    let candidates: Vec<String> = candidates.iter().map(describe).collect();
    let mut distinct: Vec<Vec<i32>> = Vec::new();
    for identity in raw {
        if !distinct.contains(&identity.runtime_id) {
            distinct.push(identity.runtime_id.clone());
        }
    }
    format!(
        "diag corr apply candidates: match={} raw={} dup={} saved={} candidates={}",
        match_count,
        raw.len(),
        raw.len() != distinct.len(),
        saved,
        candidates.join(",")
    )
}

pub fn format_tree_probe(probe: &TreeProbe) -> String {
    let describe = |entry: Option<(i32, bool, bool)>| match entry {
        Some((control, text, value)) => format!(
            "control={} text_pattern={} value_pattern={}",
            control, text, value
        ),
        None => "control=none".to_string(),
    };
    let edit = match probe.edit {
        Some((level, control, text, value)) => format!(
            "level={} control={} text_pattern={} value_pattern={}",
            level, control, text, value
        ),
        None => "edit=none".to_string(),
    };
    format!(
        "diag uia tree probe: focused_present={} focused={} top={} {}",
        probe.focused_present,
        describe(probe.focused),
        describe(probe.top),
        edit
    )
}

/// gate42 audit: the focused element is bound to the target window through
/// `CurrentNativeWindowHandle`. The correction bar holds the global focus
/// while open, and a sibling tab or dialog can hold it with an identical
/// document; without the binding the fragment anchor could pass on the wrong
/// control and the write would land there while staying self-consistent.
/// gate58: the pinned focused element of a window, public for the
/// same-element final-context proof.
pub fn focused_element_pinned_pub(window: isize) -> Option<IUIAutomationElement> {
    focused_element_pinned(window)
}

/// gate59: one sample of the real focused element after the gate53
/// attribution proof (root-ancestor handle, or the upward raw-view walk
/// proven on HWND=0 Chromium fields). Document, selection text, selection
/// character offsets and RuntimeId all come from this single element
/// instance, so the final verdict can bind the arm-time element to the
/// final-time element instead of trusting a global focused-element read.
/// Collapsed selections yield `Some("")` text; a ValuePattern-only or
/// selection-unreadable element yields `None` selection fields (never an
/// invented selection); an unattributed or unreadable element yields
/// `None` for the whole observation.
pub struct FocusedDocumentObservation {
    pub runtime_id: Option<Vec<i32>>,
    pub document: String,
    pub selection_text: Option<String>,
    pub selection_position: Option<(usize, usize)>,
    pub text_pattern_selection: bool,
}

fn focused_element_attributed(window: isize) -> Option<IUIAutomationElement> {
    ensure_com();
    let automation: IUIAutomation = automation().ok()?;
    let focused: IUIAutomationElement = unsafe { automation.GetFocusedElement().ok()? };
    let handle_root_match = {
        let handle = unsafe { focused.CurrentNativeWindowHandle().ok() };
        match handle {
            Some(handle) if !handle.0.is_null() => {
                unsafe { windows::Win32::UI::WindowsAndMessaging::GetAncestor(handle, GA_ROOT) }.0
                    as isize
                    == window
            }
            _ => false,
        }
    };
    // gate53 proven route for HWND=0 Chromium fields: walk UP from the real
    // focused element through the raw view. The downward subtree walk
    // failed there (control view + direction) and is not retried here -
    // one attribution sample, upward only, as in `focused_identity`.
    if !handle_root_match && !upward_attribution(&automation, window, &focused) {
        return None;
    }
    Some(focused)
}

pub fn focused_attributed_runtime_id(window: isize) -> Option<Vec<i32>> {
    runtime_id_of(&focused_element_attributed(window)?)
}

pub fn focused_element_matching_runtime_id(
    window: isize,
    expected: &[i32],
) -> Option<IUIAutomationElement> {
    let element = focused_element_attributed(window)?;
    (runtime_id_of(&element).as_deref() == Some(expected)).then_some(element)
}

pub fn focused_document_observation(window: isize) -> Option<FocusedDocumentObservation> {
    document_observation(&focused_element_attributed(window)?)
}

pub fn focused_omnibox(
    window: isize,
) -> Option<(IUIAutomationElement, FocusedDocumentObservation)> {
    let element = focused_element_attributed(window)?;
    if unsafe { element.CurrentClassName().ok()? }.to_string() != "OmniboxViewViews"
        || !unsafe { element.CurrentHasKeyboardFocus().ok()? }.as_bool()
        || unsafe { element.CurrentIsPassword().ok()? }.as_bool()
    {
        return None;
    }
    let value = unsafe {
        element
            .GetCurrentPatternAs::<IUIAutomationValuePattern>(UIA_ValuePatternId)
            .ok()?
    };
    if unsafe { value.CurrentIsReadOnly().ok()? }.as_bool() {
        return None;
    }
    let observation = document_observation(&element)?;
    Some((element, observation))
}

fn document_observation(focused: &IUIAutomationElement) -> Option<FocusedDocumentObservation> {
    let runtime_id = runtime_id_of(focused);
    let document = element_document_text(focused)?;
    // gate59: selection evidence only from this same attributed element's
    // own TextPattern. A ValuePattern-only element keeps its document but
    // carries no invented selection; a failed selection read likewise
    // degrades to `None` fields instead of discarding the document.
    let (selection_text, selection_position, text_pattern_selection) = match pattern_of(focused) {
        Some(pattern) => {
            let supported = unsafe { pattern.SupportedTextSelection().ok() }
                .map_or(false, |value| value.0 != 0);
            let mut text = None;
            let mut position = None;
            if let Ok(selection) = unsafe { pattern.GetSelection() } {
                let length = unsafe { selection.Length() }.unwrap_or(0);
                if length < 1 {
                    text = Some(String::new());
                }
                if let Ok(range) = unsafe { selection.GetElement(0) } {
                    if text.is_none() {
                        text = bounded_text(&range).map(|t| t.to_string());
                    }
                    position = selection_offsets(&pattern, &range, &document);
                }
            }
            (text, position, supported)
        }
        None => (None, None, false),
    };
    Some(FocusedDocumentObservation {
        runtime_id,
        document,
        selection_text,
        selection_position,
        text_pattern_selection,
    })
}

/// gate59: selection (start, end) character offsets measured inside this
/// same sample: clone the pattern's document range, move an endpoint to
/// the selection range's endpoint, then measure the covered text. The same
/// selected word at different offsets yields different positions; any COM
/// failure yields `None` (the verdict then refuses non-empty documents).
fn selection_offsets(
    pattern: &IUIAutomationTextPattern,
    selection_range: &IUIAutomationTextRange,
    document: &str,
) -> Option<(usize, usize)> {
    let document_range = unsafe { pattern.DocumentRange().ok()? };
    let to_end = unsafe { document_range.Clone().ok()? };
    unsafe {
        to_end
            .MoveEndpointByRange(
                TextPatternRangeEndpoint_End,
                selection_range,
                TextPatternRangeEndpoint_End,
            )
            .ok()?
    };
    let end = bounded_text(&to_end)?.to_string().chars().count();
    let to_start = unsafe { document_range.Clone().ok()? };
    unsafe {
        to_start
            .MoveEndpointByRange(
                TextPatternRangeEndpoint_Start,
                selection_range,
                TextPatternRangeEndpoint_Start,
            )
            .ok()?
    };
    let suffix = bounded_text(&to_start)?.to_string().chars().count();
    let start = document.chars().count().checked_sub(suffix)?;
    if start > end {
        return None;
    }
    Some((start, end))
}

fn focused_element_pinned(window: isize) -> Option<IUIAutomationElement> {
    let automation: IUIAutomation = automation().ok()?;
    let element: IUIAutomationElement = unsafe { automation.GetFocusedElement().ok()? };
    let handle = unsafe { element.CurrentNativeWindowHandle().ok()? };
    // gate44: a child edit control reports its own HWND, not the top-level
    // window's, so the pin compares the root ancestor of the element handle.
    let root = unsafe { windows::Win32::UI::WindowsAndMessaging::GetAncestor(handle, GA_ROOT) };
    if root.0 as isize == window || handle.0 as isize == window {
        Some(element)
    } else {
        None
    }
}

/// gate44: staged read-only diagnostics for the UIA route: COM apartment
/// initialization, client creation, handle-to-element and focused-element
/// lookups, each with its HRESULT as a number, plus thread identity. No
/// document text is recorded.
pub fn staged_probe(window: isize) -> String {
    let thread = unsafe { windows::Win32::System::Threading::GetCurrentThreadId() };
    let init = ensure_com();
    let create = automation();
    let create_code: i32 = match &create {
        Ok(_) => 0,
        Err(error) => error.code().0,
    };
    let element_code;
    let element_control;
    match &create {
        Ok(automation) => {
            let element: Result<IUIAutomationElement, _> = unsafe {
                automation.ElementFromHandle(windows::Win32::Foundation::HWND(window as *mut _))
            };
            element_code = match &element {
                Ok(_) => 0,
                Err(error) => error.code().0,
            };
            element_control = match element {
                Ok(element) => unsafe { element.CurrentControlType().ok() }
                    .map(|id| id.0)
                    .unwrap_or(-1),
                Err(_) => -1,
            };
        }
        Err(_) => {
            element_code = 0;
            element_control = -1;
        }
    }
    let focused_code;
    let focused_root_match;
    match &create {
        Ok(automation) => {
            let focused: Result<IUIAutomationElement, _> =
                unsafe { automation.GetFocusedElement() };
            focused_code = match &focused {
                Ok(_) => 0,
                Err(error) => error.code().0,
            };
            focused_root_match = match focused {
                Ok(element) => {
                    let handle = unsafe { element.CurrentNativeWindowHandle().ok() };
                    match handle {
                        Some(handle) => {
                            let root = unsafe {
                                windows::Win32::UI::WindowsAndMessaging::GetAncestor(
                                    handle, GA_ROOT,
                                )
                            };
                            root.0 as isize == window
                        }
                        None => false,
                    }
                }
                Err(_) => false,
            };
        }
        Err(_) => {
            focused_code = 0;
            focused_root_match = false;
        }
    }
    format!(
        "diag uia staged probe: thread={} init_hr={} create_hr={} element_hr={} element_control={} focused_hr={} focused_root_match={}",
        thread,
        init,
        create_code,
        element_code,
        element_control,
        focused_code,
        focused_root_match
    )
}

fn pattern_of(element: &IUIAutomationElement) -> Option<IUIAutomationTextPattern> {
    unsafe {
        element
            .GetCurrentPatternAs::<IUIAutomationTextPattern>(UIA_TextPatternId)
            .ok()
    }
}

/// gate42 audit: the window route - the top-level element's TextPattern, or
/// the first Edit control descendant within depth 3.
fn window_route_pattern(window: isize) -> Option<IUIAutomationTextPattern> {
    let automation: IUIAutomation = automation().ok()?;
    let element: IUIAutomationElement = unsafe {
        automation
            .ElementFromHandle(windows::Win32::Foundation::HWND(window as *mut _))
            .ok()?
    };
    if let Some(pattern) = pattern_of(&element) {
        return Some(pattern);
    }
    let condition = unsafe { automation.CreateTrueCondition().ok()? };
    find_edit_descendant(&element, &condition, 3).and_then(|child| pattern_of(&child))
}

/// gate42: read the document through the *window* element instead of the
/// focused element. The correction bar holds the global focus while open, so
/// `GetFocusedElement` can answer for the bar (no TextPattern) even though the
/// target's edit control exposes one; external UIA tools reach the Document by
/// walking the element tree from a handle, which is why they see a value the
/// product's focus-based read missed. Returns the top-level element's
/// TextPattern document, or the first descendant Edit control's document.
pub fn document_text_via_window(window: isize) -> Option<String> {
    let pattern = window_route_pattern(window)?;
    let document = unsafe { pattern.DocumentRange().ok()? };
    let text = bounded_text(&document)?;
    Some(text.to_string())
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
    let text = bounded_text(&document)?;
    Some(text.to_string())
}

/// gate42: read-only capability probe for the apply layer: which of the two
/// UIA routes answer for the target window. Bounded booleans only.
pub fn capability_probe(window: isize) -> (bool, bool) {
    let focused = focused_element_pinned(window)
        .as_ref()
        .and_then(pattern_of)
        .is_some();
    let handle = window_route_pattern(window).is_some();
    (focused, handle)
}

/// gate41: select the character span `[start, end)` of the document by moving
/// the endpoints of a cloned document range - no offset compensation, the
/// selection is read back through TextPattern and returned for verification.
/// gate60: endpoint logic lives in `select_span_on_pattern` (shared with
/// `select_span_on_element`).
pub fn select_document_span(
    window: isize,
    start: usize,
    end: usize,
) -> (Option<String>, SpanSelectDiag) {
    let pattern = match focused_element_pinned(window).as_ref().and_then(pattern_of) {
        Some(pattern) => pattern,
        None => match window_route_pattern(window) {
            Some(pattern) => pattern,
            None => return (None, SpanSelectDiag::default()),
        },
    };
    select_span_on_pattern(&pattern, start, end)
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
    let automation: IUIAutomation = automation().ok()?;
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
        let text = bounded_text(&range)?;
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
    let automation: IUIAutomation = match automation().ok() {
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
    let automation: IUIAutomation = automation().ok()?;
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

/// Read a single explicit selection, never the clipboard or the document.
pub fn selected_short_word(pid: u32) -> Option<String> {
    let automation = automation().ok()?;
    unsafe {
        let focused = automation.GetFocusedElement().ok()?;
        if focused.CurrentProcessId().ok()? as u32 != pid
            || focused.CurrentIsPassword().ok()?.as_bool()
        {
            return None;
        }
        let pattern = focused
            .GetCurrentPatternAs::<IUIAutomationTextPattern>(UIA_TextPatternId)
            .ok()?;
        let ranges = pattern.GetSelection().ok()?;
        if ranges.Length().ok()? != 1 {
            return None;
        }
        let word = ranges.GetElement(0).ok()?.GetText(65).ok()?;
        if word.len() > 64
            || !automation
                .CompareElements(&focused, &automation.GetFocusedElement().ok()?)
                .ok()?
                .as_bool()
        {
            return None;
        }
        String::from_utf16(&word).ok()
    }
}
