#!/usr/bin/env python3
"""Generate the Windows installer artwork (needs Pillow).

    python packaging/windows/make-installer-art.py

Writes packaging/windows/installer-dialog.bmp (493x312, WixUIDialogBmp: welcome and finish
pages) and packaging/windows/installer-banner.bmp (493x58, WixUIBannerBmp: inner pages), both
24-bit. Inputs are the repository's own: assets/app-icon/transit-1024.png and the IBM Plex Sans
SemiBold font under apps/transit/assets/fonts. Colors are tokens from
docs/design/language/README.md. Everything is drawn at 2x and downscaled (Lanczos).

WixUI draws page text in black over the right part of the dialog image (title at x=180 px) and
over the whole banner, so the graphite panel stays in the left 164 px and the rest is light.
"""
from pathlib import Path

from PIL import Image, ImageDraw, ImageFont

ROOT = Path(__file__).resolve().parents[2]
OUT = Path(__file__).resolve().parent
ICON = ROOT / "assets/app-icon/transit-1024.png"
FONT = ROOT / "apps/transit/assets/fonts/ibm-plex-sans/IBMPlexSans-SemiBold.ttf"

GRAPHITE = (0x1A, 0x1D, 0x21)  # surface.panel
GROUND = (0x13, 0x15, 0x18)  # bg.window
TEXT = (0xE7, 0xE9, 0xEC)  # text
FAINT = (0x8C, 0x93, 0x9D)  # text.faint
SIGNAL = (0x4C, 0x9E, 0xFF)  # signal
LIGHT = (0xF7, 0xF8, 0xF9)  # surface.panel, light theme
LIGHT_LINE = (0xD3, 0xD7, 0xDD)  # line, light theme

S = 2  # supersample


def icon(px):
    return Image.open(ICON).convert("RGBA").resize((px, px), Image.LANCZOS)


def paste(img, tile, xy):
    img.paste(tile, xy, tile)


def dialog():
    w, h = 493 * S, 312 * S
    img = Image.new("RGB", (w, h), LIGHT)
    d = ImageDraw.Draw(img)
    panel_w = 164 * S
    d.rectangle([0, 0, panel_w, h], fill=GRAPHITE)
    # one accent line on the panel's inner edge
    d.rectangle([panel_w - 2 * S, 0, panel_w, h], fill=SIGNAL)
    size = 96 * S
    paste(img, icon(size), ((panel_w - 2 * S - size) // 2, 70 * S))
    f = ImageFont.truetype(str(FONT), 30 * S)
    word = "transit"
    tw = d.textlength(word, font=f)
    d.text(((panel_w - 2 * S - tw) / 2, 184 * S), word, font=f, fill=TEXT)
    f2 = ImageFont.truetype(str(FONT), 10 * S)
    tag = "DAW"
    tw = d.textlength(tag, font=f2)
    d.text(((panel_w - 2 * S - tw) / 2, 224 * S), tag, font=f2, fill=FAINT)
    return img.resize((493, 312), Image.LANCZOS)


def banner():
    w, h = 493 * S, 58 * S
    img = Image.new("RGB", (w, h), LIGHT)
    d = ImageDraw.Draw(img)
    f = ImageFont.truetype(str(FONT), 17 * S)
    word = "transit"
    tw = d.textlength(word, font=f)
    size = 34 * S
    gap = 8 * S
    right = w - 14 * S
    x_word = right - tw
    d.text((x_word, 29 * S), word, font=f, fill=GROUND, anchor="lm")
    paste(img, icon(size), (int(x_word - gap - size), (h - size) // 2))
    d.rectangle([0, h - 2 * S, w, h], fill=SIGNAL)
    return img.resize((493, 58), Image.LANCZOS)


if __name__ == "__main__":
    dialog().save(OUT / "installer-dialog.bmp", "BMP")
    banner().save(OUT / "installer-banner.bmp", "BMP")
    print("wrote installer-dialog.bmp and installer-banner.bmp")
