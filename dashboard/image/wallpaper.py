#!/usr/bin/env python3
"""wallpaper.py <wallpaper.svg> <portrait.svg>: the portrait wallpaper, from the landscape one.

wallpaper.svg is landscape (1170x540, the logo centred right of a 64 px sidebar, at 617,270). The portrait one
is 540x1170 with the logo the same size, centred below a 64 px top bar (at 270,617).
"""
import re
import sys

src = open(sys.argv[1]).read()
logo = src[src.index("<g"):src.rindex("</svg>")]  # everything after the background
background = re.search(r"<rect [^>]*fill=\"([^\"]+)\"", src).group(1)
open(sys.argv[2], "w").write(
    '<svg xmlns="http://www.w3.org/2000/svg" width="540" height="1170" viewBox="0 0 540 1170">\n'
    f'<rect width="540" height="1170" fill="{background}"/>\n'
    f'<g transform="translate({270 - 617} {617 - 270})">\n{logo}</g>\n'
    "</svg>\n")
