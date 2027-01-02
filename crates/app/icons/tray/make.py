# Tray icons (mockup variant A): `python3 make.py` here; needs rsvg-convert.
# `*-light.png` is light ink for a dark panel; `*-dark.png` the opposite, also macOS's template.
import subprocess

def svg(state, ink):
    s = f'<svg xmlns="http://www.w3.org/2000/svg" viewBox="0 0 32 32" fill="none" stroke="{ink}" stroke-linecap="round" stroke-linejoin="round">'
    if state == 'active':
        for x in (10.5, 18):
            s += f'<path d="M{x} 9.5c-3-2.5 3-4.5 0-7.5" stroke-width="2.6"/>'
    s += '<path d="M3 13h21v9a7 7 0 0 1-7 7h-7a7 7 0 0 1-7-7z" stroke-width="2.8"/>'
    s += '<path d="M24 16h1.5a4.5 4.5 0 0 1 0 9H24" stroke-width="2.6"/>'
    if state != 'locked':  # locked: an empty mug
        s += '<path d="M8 18l3.6 3L8 24M14.5 24.5h5" stroke-width="2.4"/>'
    return s + '</svg>'

for tone, ink in (('light', '#e8eaed'), ('dark', '#232629')):
    for state in ('idle', 'active', 'locked'):
        subprocess.run(['rsvg-convert', '-w', '64', '-h', '64', '-o', f'{state}-{tone}.png'],
                       input=svg(state, ink).encode(), check=True)
