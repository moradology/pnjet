# /// script
# dependencies = ["matplotlib", "numpy"]
# ///
"""Plot compression vs encode time as a Pareto frontier.

    cargo run --release -- tiles > results.json
    uv run --no-project --python 3.12 plot.py results.json ../pareto.png
"""
import json
import sys

import matplotlib
import numpy as np

matplotlib.use("Agg")
import matplotlib.pyplot as plt
from matplotlib.colors import LinearSegmentedColormap
from matplotlib.patches import Polygon
from matplotlib.ticker import FuncFormatter

BG, INK, MUTED, PURPLE = "#faf8f2", "#1f1f2e", "#6b6b78", "#b07cc6"
data = json.load(open(sys.argv[1]))
n, raw = data["tiles"], data["raw_bytes"]
# name -> (encode µs per tile, % of raw bytes saved); lower x and higher y are better
pts = {r["name"]: (r["us_total"] / n, 100 * (1 - r["bytes"] / raw)) for r in data["results"]}


def frontier(p):
    keep = [k for k, (x, y) in p.items()
            if not any(x2 <= x and y2 >= y and (x2, y2) != (x, y) for m, (x2, y2) in p.items() if m != k)]
    return sorted(keep, key=lambda k: p[k][0])


fig, ax = plt.subplots(figsize=(9, 6.2), facecolor=BG)
ax.set_facecolor(BG)
baseline = {k: v for k, v in pts.items() if k != "pnjet"}
fb, fe = frontier(baseline), frontier(pts)
xs = [v[0] for v in pts.values()]
ys = [v[1] for v in pts.values()]
x0, x1 = min(xs) / 2, max(xs) * 3
span = max(ys) - min(ys)
ylo, yhi = min(ys) - 0.25 * span - 1, max(ys) + 0.12 * span + 0.5
ax.set_xscale("log")
ax.set_xlim(x0, x1)
ax.set_ylim(ylo, yhi)

fx, fy = [pts[k][0] for k in fe], [pts[k][1] for k in fe]
line_x, line_y = [fx[0]] + fx + [x1], [ylo] + fy + [fy[-1]]
cmap = LinearSegmentedColormap.from_list("g", [(0.69, 0.49, 0.78, 0.0), (0.69, 0.49, 0.78, 0.55)])
im = ax.imshow(np.linspace(0, 1, 256).reshape(-1, 1), extent=[x0, x1, ylo, yhi],
               origin="lower", aspect="auto", cmap=cmap, zorder=1)
clip = Polygon(np.column_stack([line_x + [x1], line_y + [ylo]]), transform=ax.transData,
               closed=True, fc="none", ec="none")
ax.add_patch(clip)
im.set_clip_path(clip)
ax.plot(line_x[1:-1], line_y[1:-1], color=PURPLE, lw=2.4, zorder=3)
ax.plot([fx[-1], x1], [fy[-1], fy[-1]], color=PURPLE, lw=2.4, alpha=0.5, ls=(0, (1, 3)), zorder=3)
ax.plot([fx[0], fx[0]], [ylo, fy[0]], color=PURPLE, lw=2.4, alpha=0.5, ls=(0, (1, 3)), zorder=3)
ax.plot([baseline[k][0] for k in fb], [baseline[k][1] for k in fb], color="#222", lw=1.2,
        ls=(0, (1.5, 3)), zorder=2)

for k, (x, y) in pts.items():
    mark, color = ("o", "#7b4b94") if k == "pnjet" else ("s", "#5f8f73")
    ax.scatter(x, y, s=190 if k == "pnjet" else 120, marker=mark, color=color, alpha=0.95, zorder=4)
    ax.annotate(k, (x, y), xytext=(10, 9), textcoords="offset points",
                fontsize=11 if k == "pnjet" else 10, fontweight="bold" if k == "pnjet" else "normal",
                color=INK if k == "pnjet" else MUTED, zorder=5)

for s in ("top", "right"):
    ax.spines[s].set_visible(False)
ax.grid(axis="y", color="#d9d6cc", lw=0.8)
ax.set_axisbelow(True)
ax.xaxis.set_major_formatter(FuncFormatter(lambda v, _: f"{v:g}"))
ax.set_xlabel("Encode time per tile, µs (log scale)", fontsize=12, fontweight="bold", color=INK)
ax.set_ylabel("Space saved vs raw indices (%)", fontsize=12, fontweight="bold", color=INK)
ax.legend([plt.Line2D([], [], color="#222", ls=(0, (1.5, 3))), plt.Line2D([], [], color=PURPLE, lw=2.6)],
          ["Baseline frontier (png crate only)", "Frontier including pnjet"],
          loc="lower right", frameon=False, labelcolor=MUTED)
fig.suptitle("Pareto frontier: PNG size vs encode time", fontsize=17, color=INK)
ax.set_title(f"{n} OpenStreetMap tiles (8-bit palette); upper-left is better", fontsize=11, color=INK)
fig.tight_layout()
fig.savefig(sys.argv[2], dpi=150, facecolor=BG)
