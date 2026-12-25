"""Join letters that the model spelled one by one.

In Chinese speech the model emits ``H T M L`` and ``A P I``: its CJK vocabulary
is made of single characters, so Latin letters arrive as separate tokens with
spaces between them. The same letters can also be given to the decoder as
hotwords, which usually stops the splitting in the first place; this module is
the net for the cases the decoder still splits.
"""

import re

# Common words people say letter by letter. The written form is the canonical one.
GLOSSARY = frozenset({
    "AI", "API", "APP", "ASCII", "BIOS", "CDN", "CLI", "CPU", "CSV", "CSS",
    "DB", "DNS", "DVD", "ERP", "FAQ", "FTP", "GB", "GIF", "GPU", "GUI",
    "HDD", "HDMI", "HTML", "HTTP", "HTTPS", "IDE", "ID", "IO", "IP", "IT",
    "JSON", "JPG", "KB", "KVM", "LAN", "LLM", "MAC", "MB", "MP3", "MP4",
    "NAT", "NDA", "OCR", "OK", "OS", "PC", "PDF", "PHP", "PNG", "PPT",
    "QA", "RAM", "REST", "ROM", "RSS", "SDK", "SEO", "SIM", "SQL", "SSD",
    "SSH", "SSL", "TB", "TCP", "TLS", "TV", "UI", "UML", "URI", "URL",
    "USB", "UTF", "UUID", "UX", "VR", "VPS", "VPN", "WAN", "WIFI", "XLS",
    "XML", "YAML", "ZIP",
})
# Written forms that are not all capitals.
MIXED = {"wifi": "WiFi", "macos": "macOS", "github": "GitHub",
         "iphone": "iPhone", "ipad": "iPad", "ios": "iOS", "npm": "npm", "markdown": "Markdown"}
CANONICAL = {word.casefold(): word for word in GLOSSARY} | MIXED

SPELLED = re.compile(
    r"(?<![A-Za-z0-9_])[A-Za-z](?:[ \t]+[A-Za-z])+(?![A-Za-z0-9_]|[ \t]+[A-Za-z][0-9_])"
)
SPACED_UPPERCASE = re.compile(r"(?<![A-Za-z0-9_])[A-Z](?:[ \t]+[A-Z])+(?![A-Za-z0-9_]|[ \t]+[A-Za-z])")


def join_spaced_uppercase(text):
    """Join only runs of standalone uppercase letters separated by spaces."""
    return SPACED_UPPERCASE.sub(lambda match: "".join(match[0].split()), text)


def abbreviation_pair(original, replacement):
    """Return whether a correction represents spelling out the same letters."""
    return bool(SPELLED.fullmatch(original) and
                "".join(original.split()).casefold() == replacement.casefold())


def join(text, mode="known", extra=(), *, registered=None, final=True, on_join=None):
    """Join spaced single letters. ``mode`` is off, known or always."""
    if not text or (mode == "off" and not registered):
        return text
    table = dict(CANONICAL)
    table.update({word.casefold(): word for word in extra})
    def replace(match):
        joined = "".join(match[0].split())
        key = joined.casefold()
        if registered and key in registered:
            # The next preview can extend an unfinished group, e.g. M A → M A S.
            if not final and not text[match.end():].strip():
                return match[0]
            result = registered[key]
        elif mode == "always":
            result = joined
        elif mode == "known":
            result = table.get(key, match[0])
        else:
            result = match[0]
        if on_join is not None and result != match[0]:
            on_join(match[0], result)
        return result

    return SPELLED.sub(replace, text)


def hotwords(extra=()):
    """The glossary in the form the decoder accepts as hotwords."""
    return tuple(sorted(set(GLOSSARY) | {word for word in extra if len(word) > 2}))
