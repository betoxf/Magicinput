#!/usr/bin/env python3
"""Show public GitHub app asset downloads. No app telemetry or cloud setup needed."""
import json
import subprocess
from collections import Counter

pages = json.loads(subprocess.check_output([
    'gh', 'api', 'repos/betoxf/Magicinput/releases?per_page=100', '--paginate', '--slurp',
]))
formats = ('dmg', 'zip', 'exe', 'msix')
totals = Counter()


def row(label, counts):
    print(f'{label:<17}' + ''.join(f'{counts[k]:>8}' for k in formats) + f'{sum(counts.values()):>9}')


print('GitHub downloads       DMG     ZIP     EXE    MSIX    Total')
for page in pages:
    for release in page:
        if release['draft']:
            continue
        counts = Counter()
        for asset in release['assets']:
            ext = asset['name'].rsplit('.', 1)[-1].lower()
            if ext in formats:
                counts[ext] += asset['download_count']
        row(release['tag_name'], counts)
        totals.update(counts)
row('All releases', totals)
print('Repeat downloads and updates count again. Store installs are excluded.')
