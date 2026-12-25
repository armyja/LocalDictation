"""Shared text-finalization path used by clients and offline evaluation."""

from .smart_correct import disambiguate_context


def disambiguate_formatted_text(
    profile,
    text: str,
    *,
    disambiguator=None,
    rolling_context=(),
    scene_hint: str = "",
):
    """Apply the production contextual-correction stage to already formatted text."""
    return disambiguate_context(
        text,
        getattr(profile, "contextual_aliases", {}),
        disambiguator,
        rolling_context=tuple(rolling_context),
        scene_hint=scene_hint,
        context_evidence=getattr(profile, "context_evidence", {}),
        suppressed_terms=getattr(profile, "suppressed_terms", {}),
    )


def finalize_text(
    profile,
    raw_text: str,
    *,
    final: bool = True,
    disambiguator=None,
    rolling_context=(),
    scene_hint: str = "",
):
    """Run deterministic formatting and, for final text, the shared L3 correction stage."""
    formatted = profile.format(raw_text, final=final)
    if not final:
        return formatted, []
    return disambiguate_formatted_text(
        profile,
        formatted,
        disambiguator=disambiguator,
        rolling_context=rolling_context,
        scene_hint=scene_hint,
    )
