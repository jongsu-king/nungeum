# nungeum guide

Workflow: `inspect` the file → `plot` or `fit` → read `diagnostics` / `warnings` → fix and repeat.
Every option not mentioned in a request has a default suited to a journal figure (85 mm wide, 7 pt Helvetica, 300 dpi).
Misspelt options are errors, never ignored.

## Smallest figure

{"data": "iv.csv", "series": [{"x": "Voltage", "y": "Current"}], "output": "iv.png"}

Axis labels default to the column name and unit. `output` can be a list: ["iv.png", "iv.pdf"].

## Typical figure

{
  "data": {"light": "light.csv", "dark": "dark.csv"},
  "x": {"label": "Voltage (V)", "min": 0, "max": 1.2},
  "y": "Current density (mA cm^{-2})",
  "series": [
    {"data": "light", "x": "V", "y": "J", "label": "Light"},
    {"data": "dark", "x": "V", "y": "J", "label": "Dark", "dash": "dash"}
  ],
  "annotations": [{"type": "hline", "y": 0}],
  "output": ["jv.png", "jv.pdf"]
}

Spreadsheet (.xlsx, .xls, .ods): "data": {"file": "book.xlsx", "sheet": "JV", "range": "A4:D29"}. `sheet` and `range` are optional; `inspect` shows what was read, and its `notes` name the other sheets and tables. One file, several sheets: "data": {"a": {"file": "book.xlsx", "sheet": "A"}, "b": {"file": "book.xlsx", "sheet": "B"}}.

Inline data: "data": {"columns": {"x": [1, 2, 3], "y": [2.1, 3.9, 6.2]}}, or arrays directly in a series: {"x": [1, 2], "y": [3, 4]}.

## Series

`type`: line (default), scatter, bar, step, area, band (`ymin`, `ymax`), histogram (`x`, `bins`, `density`), function (`expr`, `range`), heatmap and contour (`z`, `colormap`, `levels`).
Common fields: `label`, `color` (#rrggbb, name, C0…C9), `marker`, `marker_fill` ("none" = open), `dash`, `line_width`, `opacity`, `yerr`, `xerr`, `axis`: "y2", `offset` and `scale` (stacked spectra).
`bar` with a text x column makes a category axis; several bar series stand side by side.
`transform` runs data steps first: [{"op": "baseline"}, {"op": "normalize"}]. x and y default to the series' own columns.

Heatmap, one row per point: {"type": "heatmap", "x": "T", "y": "V", "z": "I"}. Table whose column names are positions: {"type": "heatmap", "x": "Wavelength", "z": "*"} (names go on y; give `y` instead of `x` to put them on x). Matrix: "z": [[1, 2], [3, null]], one inner array per y.
The color scale is the axis `z` beside `x` and `y`: "z": {"label": "PL (a.u.)", "min": 0, "scale": "log"}. `colormap`: viridis, plasma, inferno, grayscale, coolwarm (values on both sides of zero), `-r` reverses. On a log scale, values at or below zero are blank; "nonpositive": "lowest" in `z` gives them the lowest color. `show_values` writes numbers into the cells. A heatmap needs x and y on a grid; for scattered points add "interpolate": true.
Contour: {"type": "contour", "x": "T", "y": "t", "z": "PCE", "levels": [5, 10, 15], "level_labels": true}, from a grid or scattered points. `levels` can also be a number (about how many), and on a heatmap it draws lines over the cells. "fill": "none" leaves only lines, "line_width": 0 only bands.

Fit inside a figure:
{"type": "scatter", "x": "t", "y": "I", "fit": {"model": "exp_decay", "annotate": true}}

## Axes, legend, layout

Axis: a string is the label; as an object: `label`, `min`, `max`, `scale`: "log", `tick_step`, `ticks`, `tick_labels`, `format` (".2f", ".1e", "%"), `invert`, `grid`.
Legend: "best" (default), "top-left", …, "outside-right", or false.
Several panels:
{"preset": "double", "layout": {"cols": 2, "tags": true}, "data": "d.csv", "panels": [{"x": "…", "y": "…", "series": […]}, {…}]}
`layout.share_x` stacks panels on one x axis. `row`, `col`, `rowspan`, `colspan` place a panel by hand.
`preset`: single, double, square, slide. `style`: `font`, `font_size`, `palette`, `frame`: "open", `tick_direction`: "out", `minor_ticks`, `grid`.

## Label markup

`E_{ads}`, `cm^{-2}`, `J_sc`, `CH_3NH_3PbI_3`, `2\theta (\degree)`, `\DeltaE`, `\AA`, `\mum`, `\textit{T}`, `\textbf{a}`. In JSON write the backslash twice: "2\\theta". A literal underscore is `\_`.

## Data steps (`transform` in a series, `steps` in fit, peaks, integrate and transform)

crop {min, max} · filter {expr} · compute {expr, as, unit} · scale {factor, offset} · smooth {method: savgol|moving_average|median, window, order} · derivative {order} · integrate · normalize {method: max|minmax|area|sum|at} · baseline {method: als|polynomial|linear|constant, lambda, p, order, regions} · interpolate {n | step} · sort {by, descending} · drop_missing {columns} · group {by}
`group` makes one row per value of `by`: means under the same column names, `<column>_sd` (n − 1), `<column>_se`, and `n`. Bars with error bars: {"type": "bar", "x": "Film", "y": "PCE", "yerr": "PCE_sd", "transform": [{"op": "group", "by": "Film"}]}.
Expressions use column names; put names with spaces in backticks: "`Current (mA)` / 0.09". Conditions: "-20 < V < 20 and J > 0". A column made by a step can be named as x, y or z.

## Fitting

{"data": "xrd.csv", "x": "2theta", "y": "Intensity", "model": "2 pseudo_voigt + linear", "range": [13, 16], "output": "fit.png"}
Starting values are estimated. Set them, or limits, by parameter name: "params": {"pseudo_voigt1_center": {"init": 14.1, "min": 14, "max": 14.3}}.
In a sum, parameters are prefixed with the component and its number; for a single model they are plain (`tau`, `slope`).
Own formula: {"model": "expr", "expr": "J0*(exp(x/(n*0.02585)) - 1)", "params": {"J0": 1e-9, "n": 1.5}}.

Raw counts (photons, detector counts): add "weights": "poisson". Measured uncertainties: "yerr": "column".
Without either, `chi2` and `reduced_chi2` are in units of y² and do not tell whether the model fits.
The picture: "figure": {"x": "Time (ns)", "y": {"label": "Counts", "scale": "log"}, "title": "…", "preset": "slide"}.

Several datasets with common parameters (global fit): {"data": "d.csv", "x": "t", "model": "exp_decay", "shared": ["tau"], "datasets": [{"y": "A"}, {"y": "B"}]}. Each entry may have its own data, x, y, yerr, steps, range, label and params. A small `p` in `sharing_test` means the datasets disagree on the shared parameters.
In a sum, parameters are named after their component (`gaussian1_center`); `center` alone will do when only one component has it. A sum has one constant background: spare `y0` are held at 0, and `notes` says so.

Reading the answer: `converged` must be true. `warnings` lists reasons to distrust the numbers; pass them on with the result. A high R² alone does not show that the model is right. `stderr` is one standard error; quote value ± stderr.

## Numbers from a curve

`values`: {"data": "jv.csv", "x": "V", "y": ["J fwd", "J rev"], "at": 0, "level": 0} gives J at V = 0 (Jsc) and V where J = 0 (Voc), by straight lines between points, and the highest and lowest point of each. Maximum power: "steps": [{"op": "compute", "expr": "J * V", "as": "P"}], "y": "P" and read `highest`.
`peaks`: position, height and width. `integrate`: {"ranges": [[1.4, 1.8]]} for areas.
`std` in `inspect` is the sample standard deviation (n − 1).

## Before using a figure

`ok: false` means `diagnostics` has something to fix. `points_outside_axes` counts data hidden by the axis limits: mention it if you cropped the axis.
