# dmgbuild settings for the macOS disk image (packaging/macos/build-dmg.sh runs it).
# dmgbuild writes the Finder window layout (.DS_Store) itself, without scripting Finder, so the
# background and icon positions come out the same locally and in CI. Tauri's own DMG step scripts
# Finder, which on macOS 26 often does not save the background, and skips it entirely in CI.
import os.path

app = defines["app"]  # noqa: F821 (dmgbuild provides `defines`)
app_name = os.path.basename(app)

format = "UDZO"
filesystem = "HFS+"
files = [app]
symlinks = {"Applications": "/Applications"}
hide_extensions = [app_name]
icon = os.path.join(app, "Contents", "Resources", "icon.icns")

# Content 660x400 pt like packaging/macos/dmg-background.svg; dmg-background@2x.png is used on Retina.
background = "packaging/macos/dmg-background.png"
window_rect = ((200, 140), (660, 428))  # frame: 400 pt of content + the title bar
default_view = "icon-view"
show_status_bar = False
show_tab_view = False
show_toolbar = False
show_pathbar = False
show_sidebar = False
arrange_by = None
icon_size = 128
text_size = 13
icon_locations = {app_name: (180, 170), "Applications": (480, 170)}
