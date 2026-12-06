"""Extracts the 8x16 CP437 font from QEMU's VGA BIOS (LGPL, SeaVGABIOS).

    python tools/mkfont.py <vgabios.bin> kernel/src/font8x16.bin
"""
import sys

rom = open(sys.argv[1], "rb").read()
glyph_a = bytes.fromhex("000010386cc6c6fec6c6c6c600000000")
pos = rom.find(glyph_a)
if pos < 0:
    sys.exit("font not found in ROM")
start = pos - ord("A") * 16
open(sys.argv[2], "wb").write(rom[start:start + 4096])
print(f"font at offset {start:#x}")
