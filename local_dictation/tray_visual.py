"""Small, self-contained Windows tray microphone icons and status mapping."""

from __future__ import annotations

import struct


_SIZE = 32
_SCALE = 4


def tray_is_listening(text: str) -> bool:
    """Whether the current user-facing state means the microphone is capturing audio."""
    return text.startswith((
        "正在听写",
        "正在重说",
        "正在听取模板口令",
        "上一句正在定稿 · 已开始收音",
        "松手太快，正在补录尾音",
    ))


def _icon_pixels(listening: bool) -> bytes:
    """Render an antialiased 32x32 BGRA mic icon as an icon-resource DIB."""
    scale = _SCALE
    side = _SIZE * scale
    pixels = [(0, 0, 0, 0)] * (side * side)
    mic = (42, 174, 197, 255) if not listening else (255, 139, 55, 255)
    detail = (220, 246, 250, 255)
    accent = (55, 209, 226, 255) if listening else mic

    def paint(x: int, y: int, color: tuple[int, int, int, int]) -> None:
        if 0 <= x < side and 0 <= y < side:
            pixels[y * side + x] = color

    def inside_round_rect(x: float, y: float, x0: float, y0: float, x1: float, y1: float,
                          radius: float) -> bool:
        cx = min(max(x, x0 + radius), x1 - radius)
        cy = min(max(y, y0 + radius), y1 - radius)
        return (x - cx) ** 2 + (y - cy) ** 2 <= radius ** 2

    for y in range(side):
        for x in range(side):
            px, py = (x + 0.5) / scale, (y + 0.5) / scale
            if inside_round_rect(px, py, 11, 3, 21, 20, 4):
                paint(x, y, mic)
            # The open U-shaped cradle, stem and base.
            outer = ((px - 16) / 9) ** 2 + ((py - 13) / 11) ** 2
            inner = ((px - 16) / 7) ** 2 + ((py - 13) / 9) ** 2
            if py >= 13 and outer <= 1 and inner >= 1:
                paint(x, y, mic)
            if 15.2 <= px <= 16.8 and 21 <= py <= 26:
                paint(x, y, mic)
            if 11 <= px <= 21 and 25 <= py <= 27:
                paint(x, y, mic)
            if 12 <= px <= 20 and any(abs(py - line) <= 0.55 for line in (7, 10, 13, 16)):
                if 12.2 <= px <= 19.8 and py <= 19:
                    paint(x, y, detail)
            if listening:
                # Short sound bars make capture obvious even at the small tray size.
                if ((4 <= px <= 6 and 12 <= py <= 20) or
                        (7 <= px <= 8.5 and 9 <= py <= 23) or
                        (26 <= px <= 28 and 12 <= py <= 20) or
                        (23.5 <= px <= 25 and 9 <= py <= 23)):
                    paint(x, y, accent)

    # Box-filter the supersampled image for smoother edges without Pillow or other assets.
    bgra = bytearray()
    for y in range(_SIZE - 1, -1, -1):
        for x in range(_SIZE):
            samples = [pixels[(y * scale + sy) * side + x * scale + sx]
                       for sy in range(scale) for sx in range(scale)]
            rgba = tuple(sum(sample[channel] for sample in samples) // (scale * scale)
                         for channel in range(4))
            red, green, blue, alpha = rgba
            bgra.extend((blue, green, red, alpha))
    return bytes(bgra)


def icon_resource(listening: bool) -> bytes:
    """Return a 32x32 32-bit DIB payload accepted by CreateIconFromResourceEx."""
    xor_bitmap = _icon_pixels(listening)
    # A 1-bit AND mask is four-byte aligned per row; alpha in the XOR bitmap carries transparency.
    and_mask = bytes(4 * _SIZE)
    header = struct.pack("<IIIHHIIIIII", 40, _SIZE, _SIZE * 2, 1, 32, 0,
                         len(xor_bitmap), 0, 0, 0, 0)
    return header + xor_bitmap + and_mask
