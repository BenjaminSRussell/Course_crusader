"""Drive Scrapy's real AutoThrottle._adjust_delay over latency/status sequences -> parity/golden/autothrottle.json.

Requires: scrapy.  Run from the repo root:  python parity/generators/gen_autothrottle.py
"""
import json
import random
from pathlib import Path
from types import SimpleNamespace

from scrapy.extensions.throttle import AutoThrottle

rng = random.Random(20261205)
runs = []
for mindelay in [0.0, 0.25, 0.5, 1.0, 1.5, 3.0, 12.0]:
    at = object.__new__(AutoThrottle)
    at.target_concurrency = 2.0
    at.mindelay = mindelay
    at.maxdelay = 10.0
    slot = SimpleNamespace(delay=max(mindelay, 1.0))
    steps = []
    for i in range(400):
        mode = rng.random()
        latency = rng.uniform(0, 0.3) if mode < 0.4 else rng.uniform(0.3, 4) if mode < 0.8 else rng.uniform(4, 40)
        status = rng.choice([200] * 7 + [404, 301, 503, 500, 403])
        at._adjust_delay(slot, latency, SimpleNamespace(status=status))
        steps.append([latency, status, slot.delay])
    runs.append({"mindelay": mindelay, "start": max(mindelay, 1.0), "steps": steps})
Path("parity/golden/autothrottle.json").write_text(json.dumps(runs), encoding="utf-8")
print(len(runs), "runs")
