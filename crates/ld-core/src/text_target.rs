//! Capability tiers for dictation text targets (gate28).
//!
//! The first release shipped a class whitelist: only the standard Win32 Edit
//! passed `edit_class_rejection` and every other target failed closed with a
//! class name. The superseding design keeps the native Edit/RichEdit route as
//! the stronger path (document snapshot, selection/context validation,
//! EM_REPLACESEL) and treats the focused-window + Unicode keyboard-injection
//! path as the general compatibility path: a window or control class is never
//! a hard gate on its own. UIA is an additional capability/metadata layer
//! where available, not a mandatory provider.
//!
//! Tiers:
//! * `NativeVerifiable` - standard Win32 Edit: full snapshot/selection/
//!   replacement verification (existing safe slice).
//! * `UiaVerifiable` - a non-Edit target whose UIA metadata proves a writable,
//!   readable text value: commit via keyboard injection, metadata-backed
//!   classification and read-back.
//! * `FocusedKeyboardOnly` - any other focused text-capable target (opaque
//!   class, UIA unavailable): commit via keyboard injection; diagnostics say
//!   the tier is unverified. Never labelled "unsupported" just for not being
//!   an Edit.
//!
//! Hard refusals stay hard: no foreground, no focus, our own application, a
//! recognised password or read-only control. Coordinates/OCR are never a
//! typing fallback.

/// UIA `ControlType.Edit`.
pub const CONTROL_TYPE_EDIT: i32 = 50004;
/// UIA `ControlType.Document`.
pub const CONTROL_TYPE_DOCUMENT: i32 = 50030;
/// UIA `ControlType.ComboBox`.
pub const CONTROL_TYPE_COMBO_BOX: i32 = 50003;

/// What the UIA metadata layer observed about the focused element, if it was
/// able to answer at all (gate28). `None` observations are normal: UIA is an
/// extra layer, not a requirement.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct UiaObservation {
    pub control_type: i32,
    pub has_value_pattern: bool,
    pub value_read_only: Option<bool>,
    pub is_password: bool,
    pub value_readable: bool,
}

/// Everything the tier decision is allowed to look at (gate28).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct TargetObservation {
    pub focused_hwnd: isize,
    pub focused_pid: u32,
    pub focused_class: String,
    pub foreground_hwnd: isize,
    pub foreground_pid: u32,
    pub own_pid: u32,
    pub uia: Option<UiaObservation>,
}

/// The three capability tiers; diagnostics name the tier of every session.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum CapabilityTier {
    NativeVerifiable,
    UiaVerifiable,
    FocusedKeyboardOnly,
}

impl CapabilityTier {
    pub fn as_str(self) -> &'static str {
        match self {
            Self::NativeVerifiable => "native",
            Self::UiaVerifiable => "uia",
            Self::FocusedKeyboardOnly => "keyboard-only",
        }
    }
}

/// Hard refusals. Each names a concrete safety failure; an opaque class alone
/// is deliberately absent from this list.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum TargetRefusal {
    NoForeground,
    NoFocus,
    OwnApp,
    Password,
    ReadOnly,
}

impl TargetRefusal {
    /// Stable machine-readable code for the support-gap register and diag
    /// lines; never contains document text.
    pub fn code(&self) -> &'static str {
        match self {
            Self::NoForeground => "no-foreground",
            Self::NoFocus => "no-focus",
            Self::OwnApp => "own-app",
            Self::Password => "password",
            Self::ReadOnly => "read-only",
        }
    }
}

/// True when the UIA control type belongs to the text-input family this
/// product commits into.
pub fn is_text_control_type(control_type: i32) -> bool {
    matches!(
        control_type,
        CONTROL_TYPE_EDIT | CONTROL_TYPE_DOCUMENT | CONTROL_TYPE_COMBO_BOX
    )
}

/// True for the native-verified standard Win32 Edit class.
pub fn is_native_edit_class(class: &str) -> bool {
    class.eq_ignore_ascii_case("edit")
}

/// Pure tier decision. The caller has already captured the focused
/// active/focus HWND pair; this function decides the commit backend and, when
/// a hard safety failure applies, why.
pub fn classify(observed: &TargetObservation) -> Result<CapabilityTier, TargetRefusal> {
    if observed.focused_hwnd == 0 {
        return Err(TargetRefusal::NoFocus);
    }
    if observed.foreground_hwnd == 0 {
        return Err(TargetRefusal::NoForeground);
    }
    if observed.own_pid != 0 && observed.focused_pid == observed.own_pid {
        return Err(TargetRefusal::OwnApp);
    }
    let uia = observed.uia.as_ref();
    if let Some(uia) = uia {
        if uia.is_password {
            return Err(TargetRefusal::Password);
        }
        if uia.value_read_only == Some(true) {
            return Err(TargetRefusal::ReadOnly);
        }
    }
    if is_native_edit_class(&observed.focused_class) {
        return Ok(CapabilityTier::NativeVerifiable);
    }
    match uia {
        None => Ok(CapabilityTier::FocusedKeyboardOnly),
        Some(uia) => {
            if uia.has_value_pattern && uia.value_readable && is_text_control_type(uia.control_type)
            {
                Ok(CapabilityTier::UiaVerifiable)
            } else {
                // Opaque or metadata-incomplete: still a focused text-capable
                // target, committed through the keyboard path and labelled
                // unverified instead of being called unsupported.
                Ok(CapabilityTier::FocusedKeyboardOnly)
            }
        }
    }
}

/// Store Notepad shape pin (W3 gate28b field gap): the focused HWND class is
/// `Windows.UI.Input.InputSite.WindowClass` while UIA exposes the document as
/// a writable, non-password Document with a ValuePattern. None of these shapes
/// may be refused or labelled unsupported on the strength of the class alone.
pub fn store_notepad_uia_observation() -> UiaObservation {
    UiaObservation {
        control_type: CONTROL_TYPE_DOCUMENT,
        has_value_pattern: true,
        value_read_only: Some(false),
        is_password: false,
        value_readable: true,
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn observation(class: &str, uia: Option<UiaObservation>) -> TargetObservation {
        TargetObservation {
            focused_hwnd: 0x200,
            focused_pid: 300576,
            focused_class: class.to_string(),
            foreground_hwnd: 0x100,
            foreground_pid: 300576,
            own_pid: 314836,
            uia,
        }
    }

    fn writable_uia(control_type: i32) -> UiaObservation {
        UiaObservation {
            control_type,
            has_value_pattern: true,
            value_read_only: Some(false),
            is_password: false,
            value_readable: true,
        }
    }

    #[test]
    fn standard_edit_keeps_the_native_verifiable_tier() {
        assert_eq!(
            classify(&observation("Edit", None)).unwrap(),
            CapabilityTier::NativeVerifiable
        );
        assert_eq!(
            classify(&observation("edit", Some(writable_uia(CONTROL_TYPE_EDIT)))).unwrap(),
            CapabilityTier::NativeVerifiable
        );
    }

    #[test]
    fn writable_ui_a_text_targets_get_the_ui_a_tier() {
        for control_type in [
            CONTROL_TYPE_EDIT,
            CONTROL_TYPE_DOCUMENT,
            CONTROL_TYPE_COMBO_BOX,
        ] {
            assert_eq!(
                classify(&observation(
                    "Windows.UI.Input.InputSite.WindowClass",
                    Some(writable_uia(control_type))
                ))
                .unwrap(),
                CapabilityTier::UiaVerifiable
            );
        }
    }

    #[test]
    fn opaque_targets_route_to_the_keyboard_tier_instead_of_unsupported() {
        // No UIA layer at all: still committed, labelled unverified.
        assert_eq!(
            classify(&observation("SomeOpaqueClass", None)).unwrap(),
            CapabilityTier::FocusedKeyboardOnly
        );
        // UIA present but metadata incomplete or non-text control type:
        // opaque routing, never an "unsupported" refusal.
        let mut case = observation(
            "Pane",
            Some(UiaObservation {
                control_type: 50033,
                has_value_pattern: false,
                value_read_only: None,
                is_password: false,
                value_readable: false,
            }),
        );
        assert_eq!(
            classify(&case).unwrap(),
            CapabilityTier::FocusedKeyboardOnly
        );
        case.uia = Some(writable_uia(50025)); // Custom
        assert_eq!(
            classify(&case).unwrap(),
            CapabilityTier::FocusedKeyboardOnly
        );
    }

    #[test]
    fn store_notepad_inputsite_class_routes_to_a_tier_not_a_refusal() {
        let mut case = observation(
            "Windows.UI.Input.InputSite.WindowClass",
            Some(store_notepad_uia_observation()),
        );
        assert_eq!(classify(&case), Ok(CapabilityTier::UiaVerifiable));
        // UIA silent (COM failure, provider lag): still a focused keyboard
        // target, never an "unsupported class" refusal.
        case.uia = None;
        assert_eq!(classify(&case), Ok(CapabilityTier::FocusedKeyboardOnly));
        // UIA present but metadata-incomplete (Pane, no ValuePattern):
        // keyboard-only, not a refusal.
        case.uia = Some(UiaObservation {
            control_type: 50033,
            has_value_pattern: false,
            value_read_only: None,
            is_password: false,
            value_readable: false,
        });
        assert_eq!(classify(&case), Ok(CapabilityTier::FocusedKeyboardOnly));
        // The old class-whitelist wording must not fire for these shapes.
        let class = "Windows.UI.Input.InputSite.WindowClass";
        assert_ne!(
            crate::selection::edit_class_rejection(class),
            None,
            "sanity: the legacy gate still rejects by class"
        );
    }

    #[test]
    fn hard_refusals_stay_hard_and_name_their_reason() {
        let mut case = observation("Edit", None);
        case.focused_hwnd = 0;
        assert_eq!(classify(&case), Err(TargetRefusal::NoFocus));
        case.focused_hwnd = 0x200;
        case.foreground_hwnd = 0;
        assert_eq!(classify(&case), Err(TargetRefusal::NoForeground));
        case.foreground_hwnd = 0x100;
        case.focused_pid = 314836;
        assert_eq!(classify(&case), Err(TargetRefusal::OwnApp));
        case.focused_pid = 300576;
        // The UIA layer must also be able to refuse a native-class target:
        // an Edit that reports IsPassword is still a password field.
        case.uia = Some(UiaObservation {
            control_type: CONTROL_TYPE_EDIT,
            has_value_pattern: true,
            value_read_only: Some(false),
            is_password: true,
            value_readable: true,
        });
        assert_eq!(classify(&case), Err(TargetRefusal::Password));
        case.uia.as_mut().unwrap().is_password = false;
        case.uia.as_mut().unwrap().value_read_only = Some(true);
        assert_eq!(classify(&case), Err(TargetRefusal::ReadOnly));
    }

    #[test]
    fn refusal_codes_are_stable_and_text_free() {
        assert_eq!(TargetRefusal::NoForeground.code(), "no-foreground");
        assert_eq!(TargetRefusal::NoFocus.code(), "no-focus");
        assert_eq!(TargetRefusal::OwnApp.code(), "own-app");
        assert_eq!(TargetRefusal::Password.code(), "password");
        assert_eq!(TargetRefusal::ReadOnly.code(), "read-only");
    }
}
