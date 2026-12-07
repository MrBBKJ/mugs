#!/usr/bin/env bash
# Renders the DMG background from its SVG: dmg-background.png (660x400) and dmg-background@2x.png
# (1320x800, for Retina; dmgbuild joins the two into one image). Needs rsvg-convert
# (brew install librsvg). Run from the project root; the PNGs are committed, CI does not render them.
set -euo pipefail
dir=packaging/macos
rsvg-convert "$dir/dmg-background.svg" -o "$dir/dmg-background.png"
rsvg-convert --zoom 2 "$dir/dmg-background.svg" -o "$dir/dmg-background@2x.png"
file "$dir/dmg-background.png" "$dir/dmg-background@2x.png"
