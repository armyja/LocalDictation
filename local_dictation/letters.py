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

SPELLED = re.compile(r"(?<![A-Za-z])[A-Za-z](?:[ \t]+[A-Za-z])+(?![A-Za-z])")


def join(text, mode="known", extra=()):
    """Join spaced single letters. ``mode`` is off, known or always."""
    if mode == "off" or not text:
        return text
    table = dict(CANONICAL)
    table.update({word.casefold(): word for word in extra})
    return SPELLED.sub(
        lambda match: (lambda joined: joined if mode == "always"
                       else table.get(joined.casefold(), match[0]))("".join(match[0].split())),
        text)


def hotwords(extra=()):
    """The glossary in the form the decoder accepts as hotwords."""
    return tuple(sorted(set(GLOSSARY) | {word for word in extra if len(word) > 2}))
